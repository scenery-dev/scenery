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
//! the managed copy alone. `--keep <a stray id>` in such a pair is
//! refused before anything changes (exit 2): "Scenery already syncs another
//! copy of this skill. Use this copy instead, or remove the duplicate." (that
//! is `--use <the stray id>`, `sync_use.rs`). After the synced copy is kept, Claude Code's link to it is
//! put back at the set-aside stray's path when that is
//! `~/.claude/skills/<name>` (one `symlink` call; anything found there is left
//! alone and the kept result says the link could not be put back).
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
    /// Tests only: called with Claude Code's link path after the strays are
    /// set aside and before the link to the kept synced copy is made (where
    /// something else could appear at that path).
    pub before_relink: Option<fn(&Path)>,
    /// `--use` only: test hooks of the swap.
    pub use_hooks: scenery_daemon::managed_paths::sync_use::UseHooks,
    /// Settle an interrupted `--use` swap before reading (production: true).
    pub settle: bool,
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
    /// `--use` only: the skill is the user's own (`true`: the change becomes
    /// a new private version) or a catalog skill (`false`: a private branch
    /// to submit for review).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own: Option<bool>,
}

pub(crate) struct Chosen {
    pub report: ChooseReport,
    pub exit: i32,
    /// At least one copy was moved, so the daemon should be asked to sync.
    pub moved: bool,
}

pub(crate) fn refuse(presence: &str, id: &str, result: LocalOutcome, message: &str) -> Chosen {
    Chosen {
        report: ChooseReport {
            schema: 1,
            command: "sync_choose",
            presence: presence.to_string(),
            results: vec![LocalResult::new(id, result, message)],
            set_aside: Vec::new(),
            own: None,
        },
        exit: 2,
        moved: false,
    }
}

pub(crate) fn is_held_collision(i: &InventoryItem) -> bool {
    i.kind == "skill"
        && i.sync
            .as_ref()
            .is_some_and(|s| s.state == "held" && s.reason.as_deref() == Some("slug_collision"))
}

pub(crate) fn unmask(p: &str, home: &Path) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(p),
    }
}

/// The checks every choice starts with (a signed-in full runner, readable
/// data), after settling an interrupted `--use` swap. `Err` is the refusal to
/// print.
pub(crate) fn load(
    env: &ChooseEnv,
    id: &str,
) -> std::result::Result<
    (
        &'static str,
        scenery_daemon::managed_paths::inventory::Inventory,
    ),
    Chosen,
> {
    let s = &env.status;
    let report = status::collect(s);
    let presence = report.presence;
    if presence != "full_runner" {
        return Err(refuse(
            presence,
            id,
            LocalOutcome::Refused,
            "Scenery is not managing this Mac yet; nothing was changed.",
        ));
    }
    if !report.sign_in.signed_in() {
        return Err(refuse(
            presence,
            id,
            LocalOutcome::Refused,
            "Scenery is not signed in on this Mac; nothing was changed.",
        ));
    }
    if env.settle {
        scenery_daemon::managed_paths::sync_use::recover(s.root.as_std_path(), &s.home);
    }
    let state_db = s.root.as_std_path().join("state.db");
    match collect_with_sync(
        &s.home,
        state_db.is_file().then_some(state_db.as_path()),
        OffsetDateTime::now_utc(),
        true,
    ) {
        Ok(inv) if !inv.sync_unavailable => Ok((presence, inv)),
        _ => {
            let mut c = refuse(
                presence,
                id,
                LocalOutcome::Failed,
                "Could not read Scenery's data; nothing was changed.",
            );
            c.exit = 1;
            Err(c)
        }
    }
}

pub(crate) fn choose(env: &ChooseEnv, keep: &str) -> Chosen {
    let s = &env.status;
    let (presence, inv) = match load(env, keep) {
        Ok(v) => v,
        Err(c) => return c,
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
    // Beside the user's own synced copy only that copy can be kept: a stray
    // never replaces it.
    if is_held_collision(kept) && !managed.is_empty() {
        return refuse(
            presence,
            keep,
            LocalOutcome::Refused,
            "Scenery already syncs another copy of this skill. Use this copy instead, or \
             remove the duplicate.",
        );
    }
    let keeping_synced = is_managed_own(kept);
    let others: Vec<&InventoryItem> =
        if is_held_collision(kept) || (keeping_synced && !held_others.is_empty()) {
            held_others
        } else {
            return refuse(
                presence,
                keep,
                LocalOutcome::Refused,
                "This skill is not waiting for a choice; nothing was changed.",
            );
        };
    if others.is_empty() {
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

    let journal = RestoreJournal::new(s.root.clone());
    let mut results = vec![LocalResult::new(
        keep,
        LocalOutcome::Kept,
        format!("Kept {}.", status::mask_home(&s.home, &kept.path)),
    )];
    let mut set_aside = Vec::new();
    let (moved, failed) = set_all_aside(env, &journal, &others, &mut results, &mut set_aside);
    if keeping_synced && moved {
        if let Some(note) = relink_set_aside(env, kept, &others) {
            results[0].message = format!("{} {note}", results[0].message);
        }
    }
    Chosen {
        report: ChooseReport {
            schema: 1,
            command: "sync_choose",
            presence: presence.to_string(),
            results,
            set_aside,
            own: None,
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
                forget_hold(env, other);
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

/// The user kept their own synced copy: put Claude Code's link to it back at
/// `~/.claude/skills/<name>` when a set-aside stray held that exact path (the
/// link the user's folder had replaced). One `symlink` call: it fails
/// atomically when anything is at the path (never copies, merges or writes
/// through a link), and on any error the path is left alone and nothing is
/// removed. Returns a line for the kept result when the link could not be
/// made. Only the Claude Code link: strays are set aside only from
/// `~/.agents/skills`, `~/.claude/skills` and `~/.pi/agent/skills`, so an
/// Antigravity link path is never one a stray held.
fn relink_set_aside(
    env: &ChooseEnv,
    kept: &InventoryItem,
    others: &[&InventoryItem],
) -> Option<String> {
    let home = &env.status.home;
    let claude = home.join(".claude").join("skills").join(&kept.name);
    if !others.iter().any(|o| unmask(&o.path, home) == claude) {
        return None;
    }
    if let Some(hook) = env.before_relink {
        hook(&claude);
    }
    let canonical = unmask(&kept.path, home);
    match symlink_dir(&canonical, &claude) {
        Ok(()) => None,
        Err(e) => {
            tracing::warn!(error = %e, "sync choose: could not link Claude Code to the kept copy");
            Some(format!(
                "Claude Code's link to it could not be put back at {} ({}), so Claude Code does not \
                 load this skill from there; whatever is at that path was left as it is.",
                status::mask_home(home, &claude.to_string_lossy()),
                e.kind()
            ))
        }
    }
}

#[cfg(unix)]
fn symlink_dir(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(not(unix))]
fn symlink_dir(_target: &Path, _link: &Path) -> std::io::Result<()> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

/// The copy is confirmed set aside: drop its own `held` / `slug_collision`
/// attempt row now, so `sync attention` clears without waiting for the next
/// tick (which would release it anyway). Best effort.
fn forget_hold(env: &ChooseEnv, item: &InventoryItem) {
    let path = unmask(&item.path, &env.status.home);
    let db = env.status.root.as_std_path().join("state.db");
    let Ok(conn) =
        rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
    else {
        return;
    };
    let _ = conn.busy_timeout(std::time::Duration::from_millis(500));
    if let Err(e) = conn.execute(
        "DELETE FROM auto_manage_attempts \
         WHERE slug = ?1 AND source_path = ?2 AND status = 'held' AND reason = 'slug_collision'",
        rusqlite::params![
            item.name,
            scenery_core::state::path_row_key(
                &conn,
                "auto_manage_attempts",
                "source_path",
                &path.to_string_lossy()
            )
        ],
    ) {
        tracing::warn!(error = %e, "sync choose: could not clear the set-aside copy's hold row");
    }
}

/// The skill folders Scenery moves copies out of.
pub(crate) fn in_client_skill_folder(path: &Path, home: &Path) -> bool {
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
pub(crate) fn sync_journal(root: &camino::Utf8Path) -> Result<()> {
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
    action: Action<'_>,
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
    let mut c = match action {
        Action::Keep(keep) => choose(env, keep),
        Action::Use(id) => crate::sync_use::use_copy(env, id),
    };
    if c.moved {
        let kick = match &env.status.endpoint {
            Some(endpoint) => crate::sync_attention::now_report(endpoint).await,
            None => crate::sync_attention::now_report_in(&env.status.root).await,
        };
        let note = if kick.started {
            match action {
                Action::Keep(_) => "Scenery will manage it on this sync.".to_string(),
                Action::Use(_) => "Scenery will upload it on this sync.".to_string(),
            }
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
            .find(|r| matches!(r.result, LocalOutcome::Kept | LocalOutcome::Used))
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

/// What `sync choose` was asked to do.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Action<'a> {
    Keep(&'a str),
    Use(&'a str),
}

/// The environment for the real user's home and data folder. `settle`:
/// finish or undo an interrupted `--use` swap before reading (never for the
/// read-only `sync compare`).
pub(crate) fn env_for_user(settle: bool) -> Result<ChooseEnv> {
    let home = scenery_core::home::home_dir().context("could not resolve the home directory")?;
    let root = scenery_core::state::AppState::resolve_root_dir()
        .map_err(|_| anyhow::anyhow!("could not find Scenery's data folder"))?;
    let endpoint = scenery_core::state::endpoint_in(&root).ok();
    Ok(ChooseEnv {
        status: StatusEnv {
            euid: crate::inventory::real_euid(),
            home,
            root,
            system_plist: PathBuf::from(scenery_core::pkg_mode::SYSTEM_PLIST_PATH),
            managed_prefs_plist: PathBuf::from(format!(
                "{}.plist",
                scenery_core::pkg_mode::MANAGED_PREFS_DOMAIN
            )),
            endpoint,
            xdg_config_home: std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
            policy_registry: scenery_core::win_policy::registry_url(),
        },
        after_backup: None,
        before_relink: None,
        use_hooks: Default::default(),
        settle,
    })
}

pub(crate) async fn run(action: Action<'_>, json: bool) -> Result<i32> {
    let env = env_for_user(true)?;
    run_in(&env, action, json, &mut std::io::stdout()).await
}

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
#[path = "sync_choose_tests.rs"]
pub(crate) mod tests;
