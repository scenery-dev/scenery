use crate::state::AppState;
use anyhow::{Context, Result};
use camino::{Utf8Path, Utf8PathBuf};
use rusqlite::{params, Connection, OptionalExtension};
use scenery_manifest::SkillPackage;
use std::fs;

// ── `~/.claude/skills/` ownership ─────────────────────────────────────────────
//
// As of v1.0.51 the installer NO LONGER creates symlinks under
// `~/.claude/skills/<skill_id>`.  That path is owned by the F2 pusher
// (`managed_paths::pusher::push_skill`) which writes a real directory plus a
// `.scenery-managed.json` marker.  Having two writers caused state to
// resurrect itself after F2-driven cleanup — see the v1.0.50→1.0.51 fix.
//
// The legacy `register_in_claude_skills` / `unregister_from_claude_skills`
// helpers were removed.  Since the `~/.agents/skills` pivot the canonical
// managed-skill directory lives there, and `~/.claude/skills/<slug>` holds
// only a symlink to it.  Any pre-existing symlink or stale directory at the
// Claude path is healed by the daemon at startup via
// `managed_paths::pusher::push_missing_active_skills`, whose `push_skill`
// call re-writes the canonical dir (with its `.scenery-managed.json`
// marker) and re-points the Claude link at it.

/// Controls how a skill source directory is placed into the versioned install layout.
#[derive(Clone, Copy, Debug)]
pub enum InstallMode {
    /// Copy the source directory into `versions/{ver}/` (default, used by registry installs).
    Copy,
    /// Make `versions/{ver}/` itself a symlink pointing at the source directory.
    /// Changes to the source directory are immediately visible through `active/`.
    /// Windows: a junction, so the source must be a folder on a local drive.
    Symlink,
}

pub fn install_unpacked_skill(
    state: &AppState,
    skill: &SkillPackage,
    mode: InstallMode,
) -> Result<()> {
    // F21: refuse reference-bearing or oversized schemas before anything is
    // written, so a crafted skill fails to install instead of crashing the
    // daemon when it runs. The executor repeats the check at run time.
    crate::schema_guard::check_package_schemas(skill)
        .with_context(|| format!("skill '{}' has an unacceptable schema", skill.manifest.id))?;

    let install_root = state.root_dir.join("skills").join(&skill.manifest.id);
    let versions_dir = install_root.join("versions");
    fs::create_dir_all(&versions_dir)?;

    let version_dir = versions_dir.join(skill.manifest.version.to_string());

    let source_type = install_with_mode(&skill.root, &version_dir, mode)?;

    let active_dir = install_root.join("active");
    // Replaces an existing `active` link, a dangling one included (e.g. from a
    // previous --link install whose source was moved), never a real folder.
    crate::links::set_active(version_dir.as_std_path(), active_dir.as_std_path())
        .with_context(|| format!("failed to point {active_dir} at {version_dir}"))?;

    let conn = Connection::open(&state.db_path)?;
    conn.execute(
        "INSERT OR REPLACE INTO installed_skills(skill_id, active_version, install_root, channel, current_status) VALUES (?, ?, ?, ?, 'active')",
        params![
            skill.manifest.id,
            skill.manifest.version.to_string(),
            install_root.as_str(),
            skill.manifest.update.as_ref().and_then(|u| u.channel.clone()).unwrap_or_else(|| "stable".to_string())
        ],
    )?;
    conn.execute(
        "INSERT OR REPLACE INTO skill_versions(skill_id, version, install_path, source_type) VALUES (?, ?, ?, ?)",
        params![
            skill.manifest.id,
            skill.manifest.version.to_string(),
            version_dir.as_str(),
            source_type,
        ],
    )?;

    // NOTE: ~/.claude/skills/<id> is owned by the F2 pusher; the installer no
    // longer writes a symlink there. F2's push_skill creates a real directory
    // + .scenery-managed.json marker, so there's a single writer per path.
    let _ = active_dir;

    Ok(())
}

/// Perform the file-system placement for one version slot, returning the
/// `source_type` string to record in `skill_versions`.
fn install_with_mode(
    source: &Utf8Path,
    version_dir: &Utf8Path,
    mode: InstallMode,
) -> Result<&'static str> {
    match mode {
        InstallMode::Copy => {
            // Before anything is removed: a refused bundle leaves the current
            // version exactly as it was.
            crate::name_collision::check_tree(source.as_std_path())?;
            if version_dir.exists() {
                crate::fs_retry::remove_dir_all(version_dir.as_std_path())
                    .with_context(|| format!("failed to remove existing {version_dir}"))?;
            }
            copy_dir_all(source, version_dir)
                .with_context(|| format!("failed to copy skill into {version_dir}"))?;
            Ok("local_dir")
        }
        InstallMode::Symlink => {
            symlink_version_dir(source, version_dir)?;
            Ok("local_symlink")
        }
    }
}

/// Create `version_dir` as a link (Unix: a symlink; Windows: a junction)
/// pointing at the canonical (absolute) path of `source`. A real folder
/// already there is Scenery's own copy of that version and is removed first.
fn symlink_version_dir(source: &Utf8Path, version_dir: &Utf8Path) -> Result<()> {
    let abs_source = crate::path_key::canonical(source.as_std_path())
        .with_context(|| format!("failed to canonicalize source path {source}"))?;
    if crate::reparse::classify(version_dir.as_std_path())? == crate::reparse::Entry::Dir {
        crate::fs_retry::remove_dir_all(version_dir.as_std_path())
            .with_context(|| format!("failed to remove existing {version_dir}"))?;
    }
    crate::links::set_active(&abs_source, version_dir.as_std_path()).with_context(|| {
        format!(
            "failed to create link {} -> {}",
            version_dir,
            abs_source.display()
        )
    })?;
    Ok(())
}

/// Uninstall a skill completely.
///
/// Returns `Ok(Some(version))` with the previously active version string, or
/// `Ok(None)` if the skill was not installed.
///
/// Plain teardown (the registry-sync "deleted upstream" path uses this): the
/// native projection is removed by the registered projection remover, which
/// backs up unuploaded edits of an own skill and otherwise deletes. A
/// user-initiated uninstall calls [`uninstall_skill_by_user`] instead.
pub fn uninstall_skill(state: &AppState, skill_id: &str) -> Result<Option<String>> {
    Ok(uninstall_skill_inner(state, skill_id, false)?.map(|(v, _)| v))
}

/// What a user uninstall removed when the skill was the user's OWN
/// auto-managed skill (the backend is told so it can archive the private copy).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnSkillUninstall {
    /// Registry id of the private skill (`adam~pdf`, or its UUID).
    pub skill_id: String,
    /// The tree held edits that were never uploaded, so a `removed-own` backup
    /// was kept.
    pub local_edits: bool,
    /// Folder name on this device.
    pub local_slug: String,
    /// The backend install row this device held, when known.
    pub installation_id: Option<String>,
}

/// Result of [`uninstall_skill_by_user`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserUninstall {
    pub version: String,
    /// `Some` when an auto-managed own skill was torn down.
    pub own: Option<OwnSkillUninstall>,
}

/// [`uninstall_skill`] for a USER-initiated uninstall (`scenery skill
/// uninstall`, the MCP `scenery_uninstall` tool). An auto-managed own skill is
/// REMOVED from the device and every AI client with no restore of the original
/// (the registry holds the uploaded bytes and the backend archives the private
/// copy, reinstallable from the portal); only unuploaded edits are kept, in a
/// `removed-own` backup. The result says which case it was so the caller can
/// tell the backend.
pub fn uninstall_skill_by_user(state: &AppState, skill_id: &str) -> Result<Option<UserUninstall>> {
    Ok(uninstall_skill_inner(state, skill_id, true)?
        .map(|(version, own)| UserUninstall { version, own }))
}

fn uninstall_skill_inner(
    state: &AppState,
    skill_id: &str,
    by_user: bool,
) -> Result<Option<(String, Option<OwnSkillUninstall>)>> {
    let conn = Connection::open(&state.db_path)?;

    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT install_root, active_version FROM installed_skills WHERE skill_id = ?1",
            [skill_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;

    let (install_root, active_version) = match row {
        Some(r) => r,
        None => return Ok(None),
    };

    let active_path = std::path::Path::new(&install_root).join("active");
    if let Err(e) = clear_active_entry(&active_path) {
        tracing::warn!(
            skill_id,
            path = %active_path.display(),
            error = %e,
            "installer: could not clear the active entry; it is left as it is and the skill is deactivated anyway"
        );
    }

    let skill_dir = std::path::Path::new(&install_root);
    if skill_dir.exists() {
        crate::fs_retry::remove_dir_all(skill_dir)?;
    }

    conn.execute("DELETE FROM skill_versions WHERE skill_id = ?1", [skill_id])?;
    conn.execute(
        "DELETE FROM installed_skills WHERE skill_id = ?1",
        [skill_id],
    )?;

    // `~/.agents/skills/<id>` (+ its `.scenery-managed.json` marker, the
    // `managed_path_markers` row) and the `~/.claude/skills/<id>` link are the
    // F2 pusher's projection of this install. The pusher lives in the daemon
    // crate (which depends on this one), so it registers its removers via
    // [`register_skill_projection_remover`] / [`register_skill_user_remover`].
    // Leaving the projection behind keeps the skill visible to Claude Code and
    // lets the reconciler's phantom check resurrect it as an "adopted from
    // local path" install.
    //
    // Non-fatal: the pusher refuses to touch anything lacking our marker
    // (user content at the same slug), and that must not fail the uninstall.
    let mut own = None;
    match (by_user, SKILL_USER_REMOVER.get()) {
        (true, Some(user_remover)) => match user_remover(state, skill_id) {
            Ok(o) => own = o,
            Err(e) => tracing::warn!(
                skill_id,
                error = %e,
                "uninstall: could not remove the native skill projection (non-fatal)"
            ),
        },
        _ => {
            if let Some(remover) = SKILL_PROJECTION_REMOVER.get() {
                if let Err(e) = remover(state, skill_id) {
                    tracing::warn!(
                        skill_id,
                        error = %e,
                        "uninstall: could not remove the native skill projection (non-fatal)"
                    );
                }
            }
        }
    }

    Ok(Some((active_version, own)))
}

/// Signature of the callback that removes a skill's native-directory
/// projection (`~/.agents/skills/<slug>` + `~/.claude/skills/<slug>`).
pub type SkillProjectionRemover = fn(&AppState, &str) -> Result<()>;

/// [`SkillProjectionRemover`] for a user-initiated uninstall: also reports the
/// own auto-managed skill it tore down, if any.
pub type SkillUserRemover = fn(&AppState, &str) -> Result<Option<OwnSkillUninstall>>;

static SKILL_PROJECTION_REMOVER: std::sync::OnceLock<SkillProjectionRemover> =
    std::sync::OnceLock::new();

static SKILL_USER_REMOVER: std::sync::OnceLock<SkillUserRemover> = std::sync::OnceLock::new();

/// Register the remover used by [`uninstall_skill_by_user`]. First
/// registration wins.
pub fn register_skill_user_remover(remover: SkillUserRemover) {
    let _ = SKILL_USER_REMOVER.set(remover);
}

/// Register the projection remover invoked by [`uninstall_skill`]. First
/// registration wins; repeated calls are no-ops.
pub fn register_skill_projection_remover(remover: SkillProjectionRemover) {
    let _ = SKILL_PROJECTION_REMOVER.set(remover);
}

/// Deactivate an installed skill because the registry reports it unpublished
/// (set status = 'deactivated', remove active symlink).
///
/// Deliberately leaves the `deactivated` integer column untouched: this
/// lifecycle path is meant to auto-reverse itself via [`reactivate_skill`]
/// when the skill is republished. Do not confuse this with the reconciler's
/// per-device kill switch (`deactivate_skill_blocking` in
/// `scenery-daemon/src/sync/reconciler.rs`), which sets `deactivated = 1`
/// precisely so that a later republish-reactivate cycle here does *not* apply
/// to it.
///
/// Returns `true` if the skill was active and has been deactivated,
/// `false` if the skill was not found or was already deactivated.
/// Clears a deactivated skill's `active` entry without ever deleting what a
/// link points at or anything the user put there: nothing there is fine, a
/// link is removed as a link, a real folder or file is moved aside beside it
/// ([`crate::links::move_aside`]), and anything else (an online-only file, a
/// mounted volume) is an error with nothing touched. The caller goes on with
/// the deactivation either way: what keeps a deactivated skill from running
/// is its `installed_skills` row, not the absence of `active`.
pub fn clear_active_entry(active: &std::path::Path) -> std::io::Result<()> {
    use crate::reparse::Entry;
    match crate::reparse::classify(active)? {
        Entry::Missing => Ok(()),
        Entry::Link(_) => crate::links::remove_link(active),
        _ => crate::links::move_aside(active).map(|_| ()),
    }
}

pub fn deactivate_skill(state: &AppState, skill_id: &str) -> Result<bool> {
    let conn = Connection::open(&state.db_path)?;

    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT install_root, current_status FROM installed_skills WHERE skill_id = ?1",
            [skill_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;

    let (install_root, current_status) = match row {
        Some(r) => r,
        None => return Ok(false),
    };

    if current_status != "active" {
        return Ok(false);
    }

    let active_path = std::path::Path::new(&install_root).join("active");
    if let Err(e) = clear_active_entry(&active_path) {
        tracing::warn!(
            skill_id,
            path = %active_path.display(),
            error = %e,
            "installer: could not clear the active entry; it is left as it is and the skill is deactivated anyway"
        );
    }

    conn.execute(
        "UPDATE installed_skills SET current_status = 'deactivated' WHERE skill_id = ?1",
        [skill_id],
    )?;

    // F2 pusher owns ~/.claude/skills/<id>; reconciler invokes
    // `ManagedPathsPusher::remove_skill` separately for that side.

    Ok(true)
}

/// Reactivate a deactivated skill (restore active symlink, set status = 'active').
///
/// Returns `true` if the skill was deactivated and has been reactivated,
/// `false` if the skill was not found, was not deactivated, or is currently
/// held deactivated by a per-device kill switch (see below).
///
/// `deactivated` (the integer column, distinct from `current_status`) is the
/// authoritative flag for a per-device kill switch set by the reconciler's
/// SSE-driven Deactivate handler (`deactivate_skill_blocking` in
/// `scenery-daemon/src/sync/reconciler.rs`), which writes it together
/// with `current_status = 'deactivated'` in one statement. This function must
/// never clear that kill switch — a skill being republished in the registry
/// is not consent to resurrect an installation an admin explicitly killed on
/// this device. The *only* legitimate caller of this reactivation path is the
/// registry unpublish/republish auto-cycle (`check_skill_updates` in
/// `updater.rs`), whose deactivation (`deactivate_skill`, below) intentionally
/// never touches `deactivated`, leaving it `0`.
pub fn reactivate_skill(state: &AppState, skill_id: &str) -> Result<bool> {
    let conn = Connection::open(&state.db_path)?;

    let row: Option<(String, String, String, i64)> = conn
        .query_row(
            "SELECT install_root, active_version, current_status, deactivated \
             FROM installed_skills WHERE skill_id = ?1",
            [skill_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;

    let (install_root, active_version, current_status, deactivated) = match row {
        Some(r) => r,
        None => return Ok(false),
    };

    if current_status != "deactivated" {
        return Ok(false);
    }

    if deactivated != 0 {
        return Ok(false);
    }

    let versions_dir = std::path::Path::new(&install_root).join("versions");
    let target_version_dir = versions_dir.join(&active_version);

    let version_dir = if target_version_dir.exists() {
        target_version_dir
    } else {
        let mut entries: Vec<std::path::PathBuf> = fs::read_dir(&versions_dir)?
            .filter_map(|e| e.ok())
            // A name `links::set_active` keeps beside a link is no version.
            .filter(|e| !crate::links::is_side_name(&e.file_name()))
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        entries.sort();
        match entries.into_iter().last() {
            Some(p) => p,
            None => anyhow::bail!("no version directories found for skill '{skill_id}'"),
        }
    };

    let active_path = std::path::Path::new(&install_root).join("active");
    link_active(&version_dir, &active_path)?;

    // Reset `deactivated`/`deactivated_at` alongside `current_status` even
    // though `deactivated` is already 0 here (checked above) — this keeps the
    // write self-contained and matches the sibling write in
    // `sync/reconciler.rs::flip_active_symlink`, so the two fields can never
    // be observed to disagree by another reader.
    conn.execute(
        "UPDATE installed_skills \
         SET current_status = 'active', deactivated = 0, deactivated_at = NULL \
         WHERE skill_id = ?1",
        [skill_id],
    )?;

    // F2 push happens in the reconciler when the desired-state row flips back
    // to installed. The installer no longer creates ~/.claude/skills/<id>.
    let _ = (active_path, Utf8PathBuf::new);

    Ok(true)
}

/// Point `active` at `version_dir` (see [`crate::links::set_active`]).
fn link_active(version_dir: &std::path::Path, active_path: &std::path::Path) -> Result<()> {
    crate::links::set_active(version_dir, active_path)?;
    Ok(())
}

/// Where an installed skill lives: in the global user store, or local to a project.
#[derive(Clone, Debug, PartialEq)]
pub enum InstallScope {
    /// Global user install: `~/Library/Application Support/Scenery/skills/...`
    User,
    /// Project-local install: `{project_root}/.scenery/skills/{id}/`
    Project(Utf8PathBuf),
}

fn copy_dir_all(
    src: impl AsRef<std::path::Path>,
    dst: impl AsRef<std::path::Path>,
) -> std::io::Result<()> {
    fs::create_dir_all(&dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_dir_all(entry.path(), dst.as_ref().join(entry.file_name()))?;
        } else {
            fs::copy(entry.path(), dst.as_ref().join(entry.file_name()))?;
        }
    }
    Ok(())
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AppState;
    use camino::Utf8PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(test_name: &str) -> Utf8PathBuf {
        // The installer no longer touches ~/.claude/skills/ — that's owned by
        // the F2 pusher. The legacy SCENERY_DISABLE_CLAUDE_SKILLS_LINK
        // escape hatch is therefore no longer needed.
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock before unix epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!("vh-installer-tests-{test_name}-{nanos}"));
        Utf8PathBuf::from_path_buf(path).expect("temporary test path should be utf-8")
    }

    fn example_skill_path() -> Utf8PathBuf {
        // Relative to the crate root — works from `cargo test` invocation
        Utf8PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/skills/contract-compare")
    }

    #[test]
    fn install_refuses_skill_with_reference_in_schema() {
        let root = temp_root("f21-install");
        let src = temp_root("f21-install-src");
        copy_dir_recursive(&example_skill_path(), &src);
        // The example's llm step names schemas/output.schema.json.
        fs::write(src.join("schemas/output.schema.json"), r##"{"$ref":"#"}"##)
            .expect("write crafted schema");
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");
        let skill = SkillPackage::load_from_dir(&src).expect("crafted skill still parses");

        let err = install_unpacked_skill(&state, &skill, InstallMode::Copy)
            .expect_err("install must refuse a $ref schema");
        assert!(format!("{err:#}").contains("$ref"), "got: {err:#}");
        assert!(
            !state
                .root_dir
                .join("skills")
                .join(&skill.manifest.id)
                .exists(),
            "nothing may be written for a refused install"
        );

        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
        let _ = crate::fs_retry::remove_dir_all(src.as_std_path());
    }

    fn copy_dir_recursive(from: &Utf8Path, to: &Utf8Path) {
        fs::create_dir_all(to).expect("mkdir");
        for entry in fs::read_dir(from).expect("read_dir") {
            let entry = entry.expect("entry");
            let name = entry.file_name();
            let name = name.to_str().expect("utf-8 name");
            let (src, dst) = (from.join(name), to.join(name));
            if entry.file_type().expect("type").is_dir() {
                copy_dir_recursive(&src, &dst);
            } else {
                fs::copy(&src, &dst).expect("copy");
            }
        }
    }

    #[test]
    fn install_unpacked_skill_copies_files_and_records_metadata() {
        let root = temp_root("install");
        let state = AppState::bootstrap_in(root.clone()).expect("state bootstrap should succeed");
        let skill =
            SkillPackage::load_from_dir(example_skill_path()).expect("example skill should load");

        let version = skill.manifest.version.to_string();
        install_unpacked_skill(&state, &skill, InstallMode::Copy).expect("install should succeed");

        let install_root = state.root_dir.join("skills").join("contract-compare");
        let version_dir = install_root.join("versions").join(&version);
        assert!(
            version_dir.join("SKILL.md").exists() || version_dir.join("workflow.yaml").exists()
        );

        #[cfg(target_family = "unix")]
        {
            let active_dir = install_root.join("active");
            assert!(active_dir.exists());
            let symlink_target = fs::read_link(&active_dir).expect("active symlink should exist");
            assert_eq!(symlink_target, version_dir.as_std_path());
        }

        let conn = Connection::open(&state.db_path).expect("state db should open");
        let installed_row: (String, String, String) = conn
            .query_row(
                "SELECT skill_id, active_version, current_status FROM installed_skills WHERE skill_id = ?1",
                ["contract-compare"],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("installed skill row should exist");

        assert_eq!(
            installed_row,
            (
                "contract-compare".to_string(),
                version.clone(),
                "active".to_string()
            )
        );

        let _ = crate::fs_retry::remove_dir_all(state.root_dir.as_std_path());
    }

    #[test]
    fn install_points_active_at_the_version() {
        let root = temp_root("install-active");
        let state = AppState::bootstrap_in(root.clone()).expect("state bootstrap should succeed");
        let skill =
            SkillPackage::load_from_dir(example_skill_path()).expect("example skill should load");
        let version = skill.manifest.version.to_string();

        install_unpacked_skill(&state, &skill, InstallMode::Copy).expect("install should succeed");
        // A second install replaces the link, never fails on it.
        install_unpacked_skill(&state, &skill, InstallMode::Copy)
            .expect("reinstall should succeed");

        let install_root = state.root_dir.join("skills").join("contract-compare");
        let active = install_root.join("active");
        assert!(crate::links::points_at(
            active.as_std_path(),
            install_root.join("versions").join(&version).as_std_path()
        ));
        assert!(active.join("SKILL.md").exists() || active.join("workflow.yaml").exists());

        let _ = crate::fs_retry::remove_dir_all(state.root_dir.as_std_path());
    }

    /// A source tree with `Twin.md` and `twin.md` side by side. Only a
    /// case-sensitive disk can hold it: returns false where it cannot be made.
    fn add_case_twin(src: &Utf8Path) -> bool {
        let (a, b) = (src.join("Twin.md"), src.join("twin.md"));
        fs::write(&a, "one").expect("write");
        fs::write(&b, "two").expect("write");
        fs::read_to_string(&a).map(|t| t == "one").unwrap_or(false)
    }

    #[test]
    fn a_bundle_with_case_twins_is_refused_and_the_current_version_stays() {
        let root = temp_root("case-twins");
        let src = temp_root("case-twins-src");
        copy_dir_recursive(&example_skill_path(), &src);
        let state = AppState::bootstrap_in(root.clone()).expect("bootstrap");
        let good = SkillPackage::load_from_dir(&src).expect("load");
        install_unpacked_skill(&state, &good, InstallMode::Copy).expect("first install");
        let version_dir = state
            .root_dir
            .join("skills")
            .join(&good.manifest.id)
            .join("versions")
            .join(good.manifest.version.to_string());
        let before = fs::read(version_dir.join("SKILL.md")).expect("installed file");

        if !add_case_twin(&src) {
            // a case-insensitive disk cannot hold the twin; name_collision's
            // own tests cover the rule
            let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
            let _ = crate::fs_retry::remove_dir_all(src.as_std_path());
            return;
        }
        fs::write(src.join("prompts-extra.md"), "changed").expect("write");
        let again = SkillPackage::load_from_dir(&src).expect("load");
        let err = install_unpacked_skill(&state, &again, InstallMode::Copy)
            .expect_err("a colliding bundle must be refused");
        assert!(format!("{err:#}").contains("case-insensitive"), "{err:#}");
        assert_eq!(fs::read(version_dir.join("SKILL.md")).unwrap(), before);
        assert!(!version_dir.join("prompts-extra.md").exists());

        let _ = crate::fs_retry::remove_dir_all(root.as_std_path());
        let _ = crate::fs_retry::remove_dir_all(src.as_std_path());
    }

    fn install_example_skill(state: &AppState) -> String {
        let skill =
            SkillPackage::load_from_dir(example_skill_path()).expect("example skill should load");
        let version = skill.manifest.version.to_string();
        install_unpacked_skill(state, &skill, InstallMode::Copy).expect("install should succeed");
        version
    }

    #[test]
    fn test_uninstall_removes_files_and_db_records() {
        let root = temp_root("uninstall");
        let state = AppState::bootstrap_in(root.clone()).expect("state bootstrap should succeed");
        let version = install_example_skill(&state);

        let install_root = state.root_dir.join("skills").join("contract-compare");
        assert!(
            install_root.exists(),
            "install dir should exist before uninstall"
        );

        let result = uninstall_skill(&state, "contract-compare").expect("uninstall should succeed");
        assert_eq!(result, Some(version), "should return the active version");
        assert!(!install_root.exists(), "install dir should be removed");

        let conn = Connection::open(&state.db_path).expect("db should open");
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM installed_skills WHERE skill_id = 'contract-compare'",
                [],
                |row| row.get(0),
            )
            .expect("should query");
        assert_eq!(count, 0, "installed_skills row should be deleted");

        let _ = crate::fs_retry::remove_dir_all(state.root_dir.as_std_path());
    }

    #[test]
    fn test_uninstall_nonexistent_skill_returns_none() {
        let root = temp_root("uninstall-none");
        let state = AppState::bootstrap_in(root.clone()).expect("state bootstrap should succeed");
        let result = uninstall_skill(&state, "ghost-skill").expect("uninstall should not error");
        assert_eq!(result, None, "should return None for uninstalled skill");
        let _ = crate::fs_retry::remove_dir_all(state.root_dir.as_std_path());
    }

    #[test]
    fn test_deactivate_skill_updates_status_and_removes_symlink() {
        let root = temp_root("deactivate");
        let state = AppState::bootstrap_in(root.clone()).expect("state bootstrap should succeed");
        install_example_skill(&state);

        let changed =
            deactivate_skill(&state, "contract-compare").expect("deactivate should succeed");
        assert!(
            changed,
            "should return true when deactivating an active skill"
        );

        let conn = Connection::open(&state.db_path).expect("db should open");
        let status: String = conn
            .query_row(
                "SELECT current_status FROM installed_skills WHERE skill_id = 'contract-compare'",
                [],
                |row| row.get(0),
            )
            .expect("should query");
        assert_eq!(status, "deactivated");

        let _ = crate::fs_retry::remove_dir_all(state.root_dir.as_std_path());
    }

    #[test]
    fn test_reactivate_skill_restores_symlink_and_status() {
        let root = temp_root("reactivate");
        let state = AppState::bootstrap_in(root.clone()).expect("state bootstrap should succeed");
        install_example_skill(&state);
        deactivate_skill(&state, "contract-compare").expect("deactivate should succeed");

        let changed =
            reactivate_skill(&state, "contract-compare").expect("reactivate should succeed");
        assert!(
            changed,
            "should return true when reactivating a deactivated skill"
        );

        let conn = Connection::open(&state.db_path).expect("db should open");
        let status: String = conn
            .query_row(
                "SELECT current_status FROM installed_skills WHERE skill_id = 'contract-compare'",
                [],
                |row| row.get(0),
            )
            .expect("should query");
        assert_eq!(status, "active");

        let _ = crate::fs_retry::remove_dir_all(state.root_dir.as_std_path());
    }

    #[test]
    fn reactivate_never_takes_a_side_name_for_a_version() {
        let root = temp_root("reactivate-side");
        let state = AppState::bootstrap_in(root.clone()).expect("state bootstrap should succeed");
        let version = install_example_skill(&state);
        deactivate_skill(&state, "contract-compare").expect("deactivate should succeed");
        let versions = state.root_dir.join("skills/contract-compare/versions");
        // The recorded version is gone; only what set_active leaves beside a
        // link remains.
        crate::fs_retry::remove_dir_all(versions.join(&version).as_std_path()).expect("remove");
        fs::create_dir_all(versions.join(".9.9.9.scenery-replaced-1").join("x")).expect("side");

        let err = reactivate_skill(&state, "contract-compare").expect_err("no version left");
        assert!(err.to_string().contains("no version directories"), "{err}");
        let _ = crate::fs_retry::remove_dir_all(state.root_dir.as_std_path());
    }

    #[test]
    fn reinstall_moves_a_real_folder_at_active_aside() {
        let root = temp_root("install-active-folder");
        let state = AppState::bootstrap_in(root.clone()).expect("state bootstrap should succeed");
        let version = install_example_skill(&state);
        let install_root = state.root_dir.join("skills/contract-compare");
        let active = install_root.join("active");
        // A copy that followed links left a real folder where the link was.
        crate::links::remove_link(active.as_std_path()).expect("unlink");
        fs::create_dir(&active).expect("real folder");
        fs::write(active.join("stale.txt"), "stale").expect("write");

        install_example_skill(&state);

        assert!(crate::links::points_at(
            active.as_std_path(),
            install_root.join("versions").join(&version).as_std_path()
        ));
        let aside: Vec<_> = fs::read_dir(&install_root)
            .expect("list")
            .filter_map(|e| e.ok())
            .filter(|e| crate::links::is_side_name(&e.file_name()))
            .collect();
        assert_eq!(aside.len(), 1);
        assert_eq!(
            fs::read_to_string(aside[0].path().join("stale.txt")).expect("kept"),
            "stale"
        );
        let _ = crate::fs_retry::remove_dir_all(state.root_dir.as_std_path());
    }

    #[test]
    fn test_deactivate_already_deactivated_returns_false() {
        let root = temp_root("deactivate-idempotent");
        let state = AppState::bootstrap_in(root.clone()).expect("state bootstrap should succeed");
        install_example_skill(&state);
        deactivate_skill(&state, "contract-compare").expect("first deactivate should succeed");
        let changed = deactivate_skill(&state, "contract-compare")
            .expect("second deactivate should not error");
        assert!(!changed, "should return false when already deactivated");
        let _ = crate::fs_retry::remove_dir_all(state.root_dir.as_std_path());
    }

    #[test]
    fn test_reactivate_nonexistent_skill_returns_false() {
        let root = temp_root("reactivate-none");
        let state = AppState::bootstrap_in(root.clone()).expect("state bootstrap should succeed");
        let changed = reactivate_skill(&state, "ghost-skill").expect("reactivate should not error");
        assert!(!changed, "should return false for non-existent skill");
        let _ = crate::fs_retry::remove_dir_all(state.root_dir.as_std_path());
    }

    // ── Bug #6 regression test ──────────────────────────────────────────────
    // When `--link` mode is used and the source directory is edited (or
    // temporarily removed), the `active/` symlink becomes dangling.  A
    // subsequent re-install with `--link` must succeed even though the dangling
    // symlink still exists on disk.  The previous code used `active_dir.exists()`
    // which returns `false` for dangling symlinks, so the cleanup was skipped and
    // the following `symlink()` call failed with EEXIST.
    #[cfg(target_family = "unix")]
    #[test]
    fn symlink_install_survives_dangling_active_symlink_on_reinstall() {
        let root = temp_root("link-reinstall");
        let state = AppState::bootstrap_in(root.clone()).expect("state bootstrap should succeed");

        // Use a temp source directory we control so we can make the symlink dangle.
        let source_dir = temp_root("link-reinstall-source");
        fs::create_dir_all(&source_dir).expect("create source dir");

        // Copy the example skill files into our controlled source dir so we get
        // a valid SkillPackage.
        let example = example_skill_path();
        for entry in fs::read_dir(&example).expect("read example dir") {
            let entry = entry.expect("read entry");
            let dest = source_dir.join(entry.file_name().to_string_lossy().as_ref());
            if entry.file_type().expect("file type").is_dir() {
                // shallow copy — sub-dirs are not needed for this test
                continue;
            }
            fs::copy(entry.path(), &dest).expect("copy file");
        }
        // Copy sub-directories too (prompts/, schemas/).
        for entry in fs::read_dir(&example).expect("read example dir") {
            let entry = entry.expect("read entry");
            if entry.file_type().expect("file type").is_dir() {
                let src_sub = entry.path();
                let dst_sub = source_dir.join(entry.file_name().to_string_lossy().as_ref());
                copy_dir_all(&src_sub, &dst_sub).expect("copy sub-dir");
            }
        }

        let pkg =
            SkillPackage::load_from_dir(source_dir.clone()).expect("source skill should load");
        let skill_id = pkg.manifest.id.clone();

        // First install with --link.
        install_unpacked_skill(&state, &pkg, InstallMode::Symlink)
            .expect("first symlink install should succeed");

        let install_root = state.root_dir.join("skills").join(&skill_id);
        let active_dir = install_root.join("active");

        // Confirm the active/ symlink is healthy after first install.
        assert!(
            active_dir.exists(),
            "active dir should exist after first install"
        );

        // Simulate "source edited": remove the source directory to make the
        // versions/{ver}/ → source chain dangle, then recreate it.
        crate::fs_retry::remove_dir_all(source_dir.as_std_path())
            .expect("remove source to simulate edit");

        // The active/ symlink now points through versions/{ver}/ which points at
        // the gone source — it is dangling and `active_dir.exists()` returns false.
        assert!(
            !active_dir.exists(),
            "active dir should appear absent when source is gone (dangling symlink)"
        );
        assert!(
            active_dir.is_symlink(),
            "but active dir IS a symlink (dangling) — this is the bug trigger condition"
        );

        // Recreate source and reinstall with --link — this must not error.
        fs::create_dir_all(&source_dir).expect("recreate source dir");
        for entry in fs::read_dir(&example).expect("read example dir") {
            let entry = entry.expect("read entry");
            let dest = source_dir.join(entry.file_name().to_string_lossy().as_ref());
            if entry.file_type().expect("file type").is_dir() {
                continue;
            }
            fs::copy(entry.path(), &dest).expect("copy file");
        }
        for entry in fs::read_dir(&example).expect("read example dir") {
            let entry = entry.expect("read entry");
            if entry.file_type().expect("file type").is_dir() {
                let src_sub = entry.path();
                let dst_sub = source_dir.join(entry.file_name().to_string_lossy().as_ref());
                copy_dir_all(&src_sub, &dst_sub).expect("copy sub-dir");
            }
        }

        let pkg2 =
            SkillPackage::load_from_dir(source_dir.clone()).expect("recreated source should load");

        // This is the call that previously failed with EEXIST due to the dangling symlink.
        install_unpacked_skill(&state, &pkg2, InstallMode::Symlink)
            .expect("second symlink install should succeed despite prior dangling active symlink");

        // After reinstall the active/ symlink must be healthy again.
        assert!(
            active_dir.exists(),
            "active dir should resolve after successful reinstall"
        );

        let _ = crate::fs_retry::remove_dir_all(state.root_dir.as_std_path());
        let _ = crate::fs_retry::remove_dir_all(source_dir.as_std_path());
    }

    // Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it would run against the real profile (Files plan).
    #[cfg(unix)]
    /// Architectural invariant: install_unpacked_skill must NOT write into
    /// `~/.claude/skills/`. That path is owned exclusively by the F2 pusher
    /// in scenery-daemon. Regression test for the v1.0.51 architectural
    /// fix where a second writer caused state to resurrect after F2 cleanup.
    #[test]
    fn install_does_not_touch_claude_skills_dir() {
        let root = temp_root("install-no-claude-skills");
        let state = AppState::bootstrap_in(root.clone()).expect("state bootstrap should succeed");
        // Point HOME at a temp dir so we can observe whether anything got
        // written under it. We do NOT set SCENERY_DISABLE_CLAUDE_SKILLS_LINK
        // — that's a legacy escape hatch and irrelevant now.
        let fake_home = temp_root("install-no-claude-skills-home");
        fs::create_dir_all(fake_home.as_std_path()).expect("create fake home");
        let _env = crate::home::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let home_override = crate::home::HomeOverride::set(fake_home.as_std_path());

        let skill =
            SkillPackage::load_from_dir(example_skill_path()).expect("example skill should load");
        install_unpacked_skill(&state, &skill, InstallMode::Copy).expect("install should succeed");

        let claude_skills = fake_home.as_std_path().join(".claude").join("skills");
        assert!(
            !claude_skills.exists(),
            "installer must NOT create ~/.claude/skills/ — that's F2's job"
        );

        drop(home_override);
        let _ = crate::fs_retry::remove_dir_all(state.root_dir.as_std_path());
        let _ = crate::fs_retry::remove_dir_all(fake_home.as_std_path());
    }
}
