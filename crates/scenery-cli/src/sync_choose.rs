//! `scenery sync choose --keep <inventory id> --json`: the user picks which
//! of two differing copies of a skill to keep. Teams mode only.
//!
//! When copies of one skill differ, the daemon holds all of them
//! (`auto_manage_attempts` `held`, reason `slug_collision`). The runner never
//! picks. This command sets every other copy aside, then asks the running
//! daemon for a sync (`sync/kick`); the next discoveries tick sees no
//! collision, releases the hold, and manages the kept copy by itself. The
//! kept copy is not touched.
//!
//! The copies come from the runner's own inventory (the id plus every other
//! skill item with the same name that is held for `slug_collision`), never
//! from a path the caller supplies. Order for each copy that is not kept:
//!
//! 1. `takeover::back_up_before_delete` copies it into `restore-backups/`
//!    and appends the restore-journal entry (`adopted`, `file_delete`). This
//!    is the record the full runner's `uninstall --yes` replays, so Restore
//!    original setup puts the copy back. No `local_items` row is written and
//!    the entry is not tagged `local_managed`.
//! 2. Only then is the copy removed from its client folder
//!    (`takeover::remove_backed_up_copy`: a link is unlinked, never followed).
//! 3. After every copy is done, `sync/kick` is sent. A runner that is not
//!    running does not fail the command: the files already moved.
//!
//! Between steps 1 and 2 the backup is checked: the source and the backup must
//! have the same `tree_fingerprint`, and the journal file (and its folder) is
//! flushed to disk. A copy that differs from its backup (the user edited it
//! in that moment) is not removed: it is reported `failed`, the backup stays.
//!
//! No lock against the daemon is needed: the daemon does not touch a copy it
//! has held for `slug_collision` (both copies are left alone until the hold
//! ends), so nothing but the user can change one. The fingerprint check
//! covers the user's own edit, up to the removal itself: an edit in the few
//! microseconds between the check and `remove_dir_all` is not detected (the
//! backup then has the version before that edit).
//!
//! Only copies in the known client skill folders (`~/.agents/skills`,
//! `~/.claude/skills`, `~/.pi/agent/skills`) are moved; anything else the
//! inventory lists (an extra root a developer configured) is refused and
//! nothing at all moves.
//!
//! A copy is never deleted without its backup and journal entry existing. An
//! interruption after step 1 leaves the record and the copy in place; a
//! second run backs it up again and finishes. A second run after success has
//! nothing to choose between and changes nothing (exit 2). After an
//! interrupted run, choosing the OTHER copy leaves an older entry for the
//! first path (the copy that is now kept). Restore of a skill with a
//! `sync_choose` entry (`uninstall.rs` `restore_choice_original`) uses the
//! oldest existing backup per path, which is that copy as it was before
//! Scenery touched anything, and leaves a copy that is already identical to it
//! as it is.
//!
//! ```json
//! {"schema": 1, "command": "sync_choose", "presence": "full_runner",
//!  "results": [{"id": "skill:shared:notes", "result": "kept", "message": "...", "candidates": []},
//!              {"id": "skill:claude-code:notes", "result": "set_aside", "message": "...", "candidates": []}],
//!  "set_aside": ["~/Library/Application Support/Scenery/restore-backups/.../notes"]}
//! ```
//!
//! A mixed pair is accepted too: ONE synced own copy at `~/.agents/skills/<name>`
//! (`sync.state == synced`, `own`) plus one or more held `slug_collision`
//! stray copies (a folder the user re-created by hand beside the managed
//! one). `--keep <the synced id>` sets the strays aside as above and leaves
//! the managed copy alone. `--keep <a stray id>`, in this order, under the
//! skill-removal lock: (1) the synced copy is backed up with the runner's own
//! record (`managed`, reason `replaced_by_chosen_copy`, checked by
//! fingerprint, journal flushed); (2) its content is replaced with the
//! stray's, Scenery's sidecar kept (built and checked beside it, swapped in
//! with two renames), so the daemon's drift pass reads an `EditedOwn` skill
//! and uploads it as a new private version; (3) the stray(s) are set aside as
//! above; (4) the runner is kicked. It is refused before anything changes
//! when the synced copy is not the user's own, has edits that are not synced
//! yet, carries no real marker, or either copy is or contains a link.
//!
//! Exit 0 done, 2 refused (not a full runner, not signed in, the id is not in
//! a held `slug_collision` pair, or run as root), 1 failed.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use scenery_core::restore_journal::RestoreJournal;
use scenery_core::safe_copy::tree_fingerprint;
use scenery_daemon::managed_paths::inventory::{collect_with_sync, InventoryItem};
use scenery_daemon::managed_paths::local::{LocalOutcome, LocalResult};
use scenery_daemon::managed_paths::takeover::{back_up_before_delete_as, remove_backed_up_copy};
use serde::Serialize;
use time::OffsetDateTime;

use crate::status::{self, StatusEnv};

/// Everything the command reads from the machine, injected for tests.
pub(crate) struct ChooseEnv {
    pub status: StatusEnv,
    /// Tests only: called with the copy's path after its backup and journal
    /// entry are written and before the backup is checked and the copy
    /// removed (the moment a crash or a late edit would hit). `Err` aborts
    /// that copy.
    pub after_backup: Option<fn(&Path) -> Result<()>>,
}

#[derive(Debug, Serialize)]
pub(crate) struct ChooseReport {
    pub schema: u32,
    pub command: &'static str,
    pub presence: String,
    pub results: Vec<LocalResult>,
    /// `~`-masked backup locations of the copies set aside (the same shape as
    /// `scenery local restore`'s `set_aside`).
    pub set_aside: Vec<String>,
}

pub(crate) struct Chosen {
    pub report: ChooseReport,
    pub exit: i32,
    /// At least one copy was moved, so the daemon should be asked to sync.
    pub moved: bool,
}

fn refuse(presence: &str, id: &str, result: LocalOutcome, message: &str) -> Chosen {
    Chosen {
        report: ChooseReport {
            schema: 1,
            command: "sync_choose",
            presence: presence.to_string(),
            results: vec![LocalResult::new(id, result, message)],
            set_aside: Vec::new(),
        },
        exit: 2,
        moved: false,
    }
}

fn is_held_collision(i: &InventoryItem) -> bool {
    i.kind == "skill"
        && i.sync
            .as_ref()
            .is_some_and(|s| s.state == "held" && s.reason.as_deref() == Some("slug_collision"))
}

fn unmask(p: &str, home: &Path) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(p),
    }
}

pub(crate) fn choose(env: &ChooseEnv, keep: &str) -> Chosen {
    let s = &env.status;
    let report = status::collect(s);
    let presence = report.presence;
    if presence != "full_runner" {
        return refuse(
            presence,
            keep,
            LocalOutcome::Refused,
            "Scenery is not managing this Mac yet; nothing was changed.",
        );
    }
    if !report.sign_in.signed_in() {
        return refuse(
            presence,
            keep,
            LocalOutcome::Refused,
            "Scenery is not signed in on this Mac; nothing was changed.",
        );
    }

    let state_db = s.root.as_std_path().join("state.db");
    let inv = match collect_with_sync(
        &s.home,
        state_db.is_file().then_some(state_db.as_path()),
        OffsetDateTime::now_utc(),
        true,
    ) {
        Ok(inv) if !inv.sync_unavailable => inv,
        _ => {
            let mut c = refuse(
                presence,
                keep,
                LocalOutcome::Failed,
                "Could not read Scenery's data; nothing was changed.",
            );
            c.exit = 1;
            return c;
        }
    };

    let Some(kept) = inv.items.iter().find(|i| i.id == keep && i.kind == "skill") else {
        return refuse(
            presence,
            keep,
            LocalOutcome::NotFound,
            "No skill with this id; nothing was changed.",
        );
    };
    let canonical_root = s.home.join(".agents").join("skills");
    let is_managed_own = |i: &InventoryItem| {
        i.kind == "skill"
            && i.sync
                .as_ref()
                .is_some_and(|v| v.state == "synced" && v.own)
            && unmask(&i.path, &s.home).parent() == Some(canonical_root.as_path())
    };
    let same_name = |i: &&InventoryItem| i.id != keep && i.name == kept.name;
    let held_others: Vec<&InventoryItem> = inv
        .items
        .iter()
        .filter(same_name)
        .filter(|i| is_held_collision(i))
        .collect();
    let managed: Vec<&InventoryItem> = inv
        .items
        .iter()
        .filter(same_name)
        .filter(|i| is_managed_own(i))
        .collect();
    // A pair is either all held copies, or one synced own copy at the
    // canonical folder plus held stray copies.
    let (others, managed_copy): (Vec<&InventoryItem>, Option<&InventoryItem>) =
        if is_held_collision(kept) {
            (held_others, managed.first().copied())
        } else if is_managed_own(kept) && !held_others.is_empty() {
            (held_others, None)
        } else {
            return refuse(
                presence,
                keep,
                LocalOutcome::Refused,
                "This skill is not waiting for a choice; nothing was changed.",
            );
        };
    if others.is_empty() && managed_copy.is_none() {
        return refuse(
            presence,
            keep,
            LocalOutcome::Refused,
            "There is no other copy to choose between; nothing was changed.",
        );
    }

    // Only the client skill folders; one other copy means nothing moves.
    if let Some(odd) = others
        .iter()
        .find(|o| !in_client_skill_folder(&unmask(&o.path, &s.home), &s.home))
    {
        return refuse(
            presence,
            &odd.id,
            LocalOutcome::Refused,
            "This copy is not in a client skills folder, so Scenery will not move it; \
             nothing was changed.",
        );
    }

    if let Some(managed) = managed_copy {
        return keep_stray(env, presence, kept, managed, &others);
    }

    let journal = RestoreJournal::new(s.root.clone());
    let mut results = vec![LocalResult::new(
        keep,
        LocalOutcome::Kept,
        format!("Kept {}.", status::mask_home(&s.home, &kept.path)),
    )];
    let mut set_aside = Vec::new();
    let (moved, failed) = set_all_aside(env, &journal, &others, &mut results, &mut set_aside);
    Chosen {
        report: ChooseReport {
            schema: 1,
            command: "sync_choose",
            presence: presence.to_string(),
            results,
            set_aside,
        },
        exit: if failed { 1 } else { 0 },
        moved,
    }
}

/// Sets each copy aside in turn ([`set_one_aside`]); after a failure the rest
/// are not moved. Returns (anything moved, anything failed).
fn set_all_aside(
    env: &ChooseEnv,
    journal: &RestoreJournal,
    others: &[&InventoryItem],
    results: &mut Vec<LocalResult>,
    set_aside: &mut Vec<String>,
) -> (bool, bool) {
    let home = &env.status.home;
    let mut moved = false;
    let mut failed = false;
    for other in others {
        if failed {
            results.push(LocalResult::new(
                &other.id,
                LocalOutcome::Failed,
                "Not moved, because an earlier copy could not be set aside.",
            ));
            continue;
        }
        match set_one_aside(env, journal, other) {
            Ok(backup) => {
                results.push(LocalResult::new(
                    &other.id,
                    LocalOutcome::SetAside,
                    format!(
                        "Set aside {}. Restore original setup brings it back.",
                        status::mask_home(home, &other.path)
                    ),
                ));
                set_aside.push(status::mask_home(home, backup.as_ref()));
                moved = true;
            }
            Err(e) => {
                failed = true;
                results.push(LocalResult::new(
                    &other.id,
                    LocalOutcome::Failed,
                    format!(
                        "Could not set {} aside: {}. Nothing was lost.",
                        status::mask_home(home, &other.path),
                        status::mask_home(home, &format!("{e:#}"))
                    ),
                ));
            }
        }
    }
    (moved, failed)
}

/// The skill folders Scenery moves copies out of.
fn in_client_skill_folder(path: &Path, home: &Path) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    [
        home.join(".agents").join("skills"),
        home.join(".claude").join("skills"),
        home.join(".pi").join("agent").join("skills"),
    ]
    .iter()
    .any(|r| r == parent)
}

/// Flushes the journal file and its folder to disk, so the record of a
/// backup survives a power loss that follows the removal.
fn sync_journal(root: &camino::Utf8Path) -> Result<()> {
    let file = root.join("restore-journal.json");
    std::fs::File::open(file.as_std_path())
        .and_then(|f| f.sync_all())
        .context("could not flush the restore journal")?;
    std::fs::File::open(root.as_std_path())
        .and_then(|d| d.sync_all())
        .context("could not flush the restore journal's folder")?;
    Ok(())
}

/// Backup and journal entry first, then the backup is checked against the
/// source, the journal flushed, and only then the removal.
fn set_one_aside(
    env: &ChooseEnv,
    journal: &RestoreJournal,
    item: &InventoryItem,
) -> Result<camino::Utf8PathBuf> {
    let home = &env.status.home;
    let path = unmask(&item.path, home);
    // Only a skill folder named like the skill, inside the home.
    anyhow::ensure!(
        path.is_absolute()
            && path.starts_with(home)
            && !path
                .components()
                .any(|c| c == std::path::Component::ParentDir)
            && path.file_name().is_some_and(|n| n == item.name.as_str()),
        "not a skill folder inside the home folder"
    );
    let backup = back_up_before_delete_as(journal, &item.name, &path, "sync_choose")?;
    if let Some(hook) = env.after_backup {
        hook(&path)?;
    }
    let now = tree_fingerprint(&path, &[]).context("could not read the copy again")?;
    let saved = tree_fingerprint(backup.as_std_path(), &[]).context("could not read the backup")?;
    anyhow::ensure!(
        now == saved,
        "it changed while it was being backed up, so it was left in place (the backup is kept)"
    );
    sync_journal(&env.status.root)?;
    remove_backed_up_copy(&path).context("the backup was kept")?;
    Ok(backup)
}

// ── Keeping a stray copy over the user's own synced copy ─────────────────────

/// Any symlink in `dir` (the folder itself included)? A walk that fails
/// counts as one: nothing is replaced on a guess.
fn has_link(dir: &Path) -> bool {
    fn walk(d: &Path) -> std::io::Result<bool> {
        for e in std::fs::read_dir(d)? {
            let e = e?;
            let m = std::fs::symlink_metadata(e.path())?;
            if m.file_type().is_symlink() || (m.is_dir() && walk(&e.path())?) {
                return Ok(true);
            }
        }
        Ok(false)
    }
    match std::fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() && !m.file_type().is_symlink() => walk(dir).unwrap_or(true),
        _ => true,
    }
}

/// Why the user's own synced copy at `canonical` cannot take another copy's
/// content right now, if it cannot. Read-only.
fn replace_refusal(
    env: &ChooseEnv,
    canonical: &Path,
    stray: &Path,
    name: &str,
) -> Option<&'static str> {
    use scenery_daemon::managed_paths::marker::{
        marker_provenance, read_file_marker, HASH_VERSION_TREE,
    };
    use scenery_mcp::ownership::MANAGED_MARKER_FILENAME;
    let home = &env.status.home;
    if canonical != home.join(".agents").join("skills").join(name) {
        return Some("The synced copy is not in Scenery's shared skills folder, so Scenery will not change it; nothing was changed.");
    }
    if has_link(canonical) || has_link(stray) {
        return Some("One of the copies is or contains a link to a file elsewhere, so Scenery will not copy it; nothing was changed.");
    }
    if std::fs::symlink_metadata(stray.join(MANAGED_MARKER_FILENAME)).is_ok() {
        return Some("The copy you chose carries a Scenery marker file, so Scenery will not copy it; nothing was changed.");
    }
    if !matches!(read_file_marker(canonical), Ok(Some(_))) {
        return Some("The synced copy is not Scenery's own copy, so Scenery will not change it; nothing was changed.");
    }
    let Ok(conn) = rusqlite::Connection::open_with_flags(
        env.status.root.as_std_path().join("state.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    ) else {
        return Some("Could not read Scenery's data; nothing was changed.");
    };
    let prov = marker_provenance(&conn, &canonical.to_string_lossy());
    if !prov.is_auto_managed() {
        return Some("The synced copy is not your own skill, so Scenery will not change it; nothing was changed.");
    }
    // Everything in the synced copy must already be synced: its tree equals
    // the baseline the last upload recorded.
    let current = scenery_core::skill_tree::survey(canonical).map(|s| s.tree_hash);
    let synced = matches!(
        (prov.hash_version, prov.tree_hash.as_deref(), current.as_ref()),
        (Some(v), Some(base), Ok(cur)) if v >= HASH_VERSION_TREE && base == cur
    );
    if !synced {
        return Some("The synced copy has changes that have not synced yet. Try again after the next sync; nothing was changed.");
    }
    None
}

/// Back up the synced copy's current content with the runner's own backup
/// record (`managed`, reason `replaced_by_chosen_copy`: Restore never puts
/// it back over newer work, the copy stays on disk and in the skill's
/// history), then check the backup.
fn back_up_managed(
    env: &ChooseEnv,
    journal: &RestoreJournal,
    name: &str,
    canonical: &Path,
) -> Result<camino::Utf8PathBuf> {
    use scenery_core::restore_journal::{JournalEntry, JournalOp, JournalSource};
    let src = camino::Utf8Path::from_path(canonical)
        .ok_or_else(|| anyhow::anyhow!("the path is not valid UTF-8"))?;
    let backup = journal
        .backup_tree_unique("replaced-own", name, src)
        .context("could not back up the synced copy")?;
    journal
        .append(
            JournalEntry::new(
                JournalOp::FileDelete,
                JournalSource::Managed,
                canonical.to_string_lossy().to_string(),
            )
            .with_slug(name)
            .with_backup_path(backup.to_string())
            .with_detail(serde_json::json!({"reason": "replaced_by_chosen_copy"})),
        )
        .context("could not record the synced copy's backup")?;
    if let Some(hook) = env.after_backup {
        hook(canonical)?;
    }
    let now = tree_fingerprint(canonical, &[]).context("could not read the synced copy again")?;
    let saved = tree_fingerprint(backup.as_std_path(), &[]).context("could not read the backup")?;
    anyhow::ensure!(
        now == saved,
        "the synced copy changed while it was being backed up, so nothing was replaced (the backup is kept)"
    );
    sync_journal(&env.status.root)?;
    Ok(backup)
}

/// Replace the content of the synced copy at `canonical` with `stray`'s,
/// keeping Scenery's sidecar, so the daemon still knows it as the user's own
/// skill and its drift pass uploads the change as a new private version.
/// The new tree is built and checked next to it, then swapped in with two
/// renames; the old tree (already backed up) is removed last.
fn replace_content(canonical: &Path, stray: &Path) -> Result<()> {
    use scenery_core::safe_copy::{copy_tree, unique_token};
    use scenery_mcp::ownership::MANAGED_MARKER_FILENAME;
    let parent = canonical
        .parent()
        .ok_or_else(|| anyhow::anyhow!("no parent folder"))?;
    let name = canonical
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("no folder name"))?
        .to_string_lossy()
        .into_owned();
    let token = unique_token();
    let staging = parent.join(format!(".{name}.scenery-choose-{token}"));
    let old = parent.join(format!(".{name}.scenery-old-{token}"));
    let built = (|| -> Result<()> {
        copy_tree(stray, &staging).context("could not copy the chosen copy")?;
        std::fs::copy(
            canonical.join(MANAGED_MARKER_FILENAME),
            staging.join(MANAGED_MARKER_FILENAME),
        )
        .context("could not keep Scenery's marker")?;
        let want = tree_fingerprint(stray, &[MANAGED_MARKER_FILENAME])?;
        let got = tree_fingerprint(&staging, &[MANAGED_MARKER_FILENAME])?;
        anyhow::ensure!(want == got, "the copy did not match the chosen copy");
        Ok(())
    })();
    if let Err(e) = built {
        let _ = std::fs::remove_dir_all(&staging); // our own partial copy
        return Err(e);
    }
    if let Err(e) = std::fs::rename(canonical, &old) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e).context("could not move the synced copy");
    }
    if let Err(e) = std::fs::rename(&staging, canonical) {
        let _ = std::fs::rename(&old, canonical);
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e).context("could not put the chosen copy in place");
    }
    // The old tree is in the backups (checked), so it can go.
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

/// `--keep <a stray copy>` while the other copy is the user's own synced
/// copy: back up the synced copy, give it the stray's content (sidecar
/// kept), then set the stray copy (and any other held copy) aside. Refused
/// before anything changes when the replacement cannot be done safely.
fn keep_stray(
    env: &ChooseEnv,
    presence: &str,
    kept: &InventoryItem,
    managed: &InventoryItem,
    others: &[&InventoryItem],
) -> Chosen {
    let s = &env.status;
    let stray = unmask(&kept.path, &s.home);
    let canonical = unmask(&managed.path, &s.home);
    if !in_client_skill_folder(&stray, &s.home) {
        return refuse(
            presence,
            &kept.id,
            LocalOutcome::Refused,
            "This copy is not in a client skills folder, so Scenery will not move it; \
             nothing was changed.",
        );
    }
    if let Some(why) = replace_refusal(env, &canonical, &stray, &kept.name) {
        return refuse(presence, &kept.id, LocalOutcome::Refused, why);
    }
    // Serialise with the daemon's skill removals and free-mode commands.
    let db = s.root.as_std_path().join("state.db");
    let _lock = match scenery_daemon::managed_paths::marker::try_lock_skill_removal(&db) {
        Ok(Some(l)) => l,
        _ => return refuse(
            presence,
            &kept.id,
            LocalOutcome::Refused,
            "Scenery is busy with this Mac's skills. Try again in a moment; nothing was changed.",
        ),
    };

    let journal = RestoreJournal::new(s.root.clone());
    let failed_now = |msg: String| {
        let mut c = refuse(presence, &kept.id, LocalOutcome::Failed, &msg);
        c.exit = 1;
        c
    };
    let backup = match back_up_managed(env, &journal, &kept.name, &canonical) {
        Ok(b) => b,
        Err(e) => {
            return failed_now(format!(
                "Could not back up the synced copy: {}. Nothing was changed.",
                status::mask_home(&s.home, &format!("{e:#}"))
            ))
        }
    };
    if let Err(e) = replace_content(&canonical, &stray) {
        return failed_now(format!(
            "Could not copy {} into the synced copy: {}. Nothing was lost.",
            status::mask_home(&s.home, &kept.path),
            status::mask_home(&s.home, &format!("{e:#}"))
        ));
    }

    let mut results = vec![
        LocalResult::new(
            &kept.id,
            LocalOutcome::Kept,
            format!(
                "Kept the copy from {}. Scenery now syncs it from {} as a new version.",
                status::mask_home(&s.home, &kept.path),
                status::mask_home(&s.home, &managed.path)
            ),
        ),
        LocalResult::new(
            &managed.id,
            LocalOutcome::SetAside,
            format!(
                "The earlier content of {} was backed up; the skill's history keeps it.",
                status::mask_home(&s.home, &managed.path)
            ),
        ),
    ];
    let mut set_aside = vec![status::mask_home(&s.home, backup.as_ref())];
    // The chosen folder now lives on as the synced copy: set it aside like any
    // other copy (its record lets Restore return it to its own path).
    let mut strays: Vec<&InventoryItem> = vec![kept];
    strays.extend(others.iter().copied());
    let mut aside_results = Vec::new();
    let (_, failed) = set_all_aside(env, &journal, &strays, &mut aside_results, &mut set_aside);
    for r in aside_results {
        if r.id == kept.id {
            if r.result == LocalOutcome::Failed {
                results[0] = r;
            }
        } else {
            results.push(r);
        }
    }
    Chosen {
        report: ChooseReport {
            schema: 1,
            command: "sync_choose",
            presence: presence.to_string(),
            results,
            set_aside,
        },
        exit: if failed { 1 } else { 0 },
        moved: true,
    }
}

fn render_text(c: &Chosen) -> String {
    let mut out = String::new();
    for r in &c.report.results {
        let name = serde_json::to_value(&r.result)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        out.push_str(&format!("{}  {}  {}\n", r.id, name, r.message));
    }
    out
}

/// Chooses, then (when anything moved) asks the runner to sync. A runner
/// that is not running is not a failure: the message says so.
pub(crate) async fn run_in(
    env: &ChooseEnv,
    keep: &str,
    json: bool,
    out: &mut dyn std::io::Write,
) -> Result<i32> {
    if env.status.euid == 0 {
        if json {
            writeln!(
                out,
                r#"{{"schema": 1, "command": "sync_choose", "error": "run_as_root"}}"#
            )?;
        } else {
            eprintln!(
                "scenery sync choose: refusing to run as root. Run it as the user whose \
                 skills you want to choose between, not with sudo."
            );
        }
        return Ok(2);
    }
    let mut c = choose(env, keep);
    if c.moved {
        let kick = crate::sync_attention::now_report(&env.status.socket).await;
        let note = if kick.started {
            "Scenery will manage it on this sync.".to_string()
        } else {
            format!(
                "{} The runner will pick it up on its next sync or when it starts.",
                kick.message
            )
        };
        if let Some(r) = c
            .report
            .results
            .iter_mut()
            .find(|r| r.result == LocalOutcome::Kept)
        {
            r.message = format!("{} {note}", r.message);
        }
    }
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&c.report)?)?;
    } else {
        write!(out, "{}", render_text(&c))?;
    }
    Ok(c.exit)
}

pub(crate) async fn run(keep: &str, json: bool) -> Result<i32> {
    let home = dirs::home_dir().context("could not resolve the home directory")?;
    let root = scenery_core::state::AppState::resolve_root_dir()
        .map_err(|_| anyhow::anyhow!("could not find Scenery's data folder"))?;
    let socket = scenery_core::state::socket_path_in(&root).into_std_path_buf();
    let env = ChooseEnv {
        status: StatusEnv {
            euid: crate::inventory::real_euid(),
            home,
            root,
            system_plist: PathBuf::from(scenery_core::pkg_mode::SYSTEM_PLIST_PATH),
            managed_prefs_plist: PathBuf::from(format!(
                "{}.plist",
                scenery_core::pkg_mode::MANAGED_PREFS_DOMAIN
            )),
            socket,
            xdg_config_home: std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        },
        after_backup: None,
    };
    run_in(&env, keep, json, &mut std::io::stdout()).await
}

#[cfg(test)]
#[path = "sync_choose_tests.rs"]
mod tests;
