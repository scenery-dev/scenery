//! `scenery sync choose --use <held inventory id> --json`: the held stray copy
//! of a skill becomes the content of the copy Scenery already syncs at
//! `~/.agents/skills/<name>` (the user's own skill, or an active catalog
//! install). Teams mode only. The swap itself (verified backups of both trees,
//! a flushed intent, two renames, recovery) is
//! `scenery_daemon::managed_paths::sync_use`; this picks the two copies from
//! the runner's own inventory and reports.
//!
//! Accepted only for ONE synced copy at the canonical folder plus the named
//! held `slug_collision` copy in `~/.claude/skills` or `~/.pi/agent/skills`.
//! Refused (exit 2, nothing changed): not a signed-in full runner, the id is
//! not such a held copy, no (or more than one) synced copy, the copy is a link,
//! it holds a link inside (a tree with a link cannot be uploaded), or it holds
//! what looks like a secret (the upload would hold it back).
//!
//! The marker baseline is not touched, so drift sees the new content as a
//! local edit and uploads it: own skill, a new private version; catalog
//! skill, a private branch the user submits for review (`own` in the report).
//!
//! ```json
//! {"schema": 1, "command": "sync_choose", "presence": "full_runner",
//!  "results": [{"id": "skill:claude-code:notes", "result": "used", "message": "...", "candidates": []},
//!              {"id": "skill:shared:notes", "result": "replaced", "message": "...", "candidates": []}],
//!  "set_aside": ["~/.../restore-backups/<ts>/sync-use/notes", "~/.../restore-backups/<ts>/adopted/notes"],
//!  "own": true}
//! ```

use scenery_daemon::managed_paths::inventory::InventoryItem;
use scenery_daemon::managed_paths::local::{LocalOutcome, LocalResult};
use scenery_daemon::managed_paths::sync_use::{self, Relink, UseOutcome, UseRequest};

use crate::status::mask_home;
use crate::sync_choose::{
    in_client_skill_folder, is_held_collision, load, refuse, unmask, ChooseEnv, ChooseReport,
    Chosen,
};

fn is_synced_canonical(i: &InventoryItem, home: &std::path::Path) -> bool {
    let canonical_root = home.join(".agents").join("skills");
    i.kind == "skill"
        && i.sync.as_ref().is_some_and(|v| v.state == "synced")
        && unmask(&i.path, home).parent() == Some(canonical_root.as_path())
}

pub(crate) fn use_copy(env: &ChooseEnv, id: &str) -> Chosen {
    let s = &env.status;
    let (presence, inv) = match load(env, id) {
        Ok(v) => v,
        Err(c) => return c,
    };
    let no = |m: &str| refuse(presence, id, LocalOutcome::Refused, m);
    let Some(here) = inv.items.iter().find(|i| i.id == id && i.kind == "skill") else {
        return refuse(
            presence,
            id,
            LocalOutcome::NotFound,
            "No skill with this id; nothing was changed.",
        );
    };
    if !is_held_collision(here) {
        return no("This copy is not waiting for a choice; nothing was changed.");
    }
    let synced: Vec<&InventoryItem> = inv
        .items
        .iter()
        .filter(|i| i.id != id && i.name == here.name && is_synced_canonical(i, &s.home))
        .collect();
    let [synced] = synced.as_slice() else {
        return no(
            "Scenery does not sync another copy of this skill yet, so there is nothing to \
             replace. Choose the copy to keep instead; nothing was changed.",
        );
    };
    let stray = unmask(&here.path, &s.home);
    let canonical = unmask(&synced.path, &s.home);
    if !in_client_skill_folder(&stray, &s.home)
        || stray == canonical
        || !matches!(stray.file_name(), Some(n) if n == here.name.as_str())
    {
        return no(
            "This copy is not in a client skills folder, so Scenery will not move it; nothing \
             was changed.",
        );
    }
    if let Some(m) = unusable(&stray) {
        return no(m);
    }
    let own = synced.sync.as_ref().is_some_and(|v| v.own);
    let req = UseRequest {
        root: s.root.as_std_path(),
        home: &s.home,
        slug: &here.name,
        canonical: &canonical,
        stray: &stray,
    };
    match sync_use::use_stray(&req, &env.use_hooks) {
        Ok(out) => used(env, presence, here, synced, own, &out),
        Err(e) => {
            let mut message = format!(
                "Could not use this copy: {}. Nothing was lost.",
                mask_home(&s.home, &format!("{e:#}"))
            );
            if sync_use::in_flight(s.root.as_std_path(), &here.name) {
                message.push_str(" Scenery finishes or undoes the change on its next sync.");
            }
            let mut c = refuse(presence, id, LocalOutcome::Failed, &message);
            c.exit = 1;
            c
        }
    }
}

/// Why this copy cannot become the synced content, before anything changes.
fn unusable(stray: &std::path::Path) -> Option<&'static str> {
    let link = std::fs::symlink_metadata(stray).map_or(true, |m| !m.is_dir());
    if link {
        return Some(
            "This copy is a link to another folder, so Scenery will not replace the synced copy \
             with it; nothing was changed.",
        );
    }
    match scenery_core::skill_tree::survey_full(stray) {
        Ok(t) if !t.symlinks.is_empty() => {
            return Some(
                "This copy contains a link to another file or folder, which Scenery cannot \
                 upload. Remove the link first; nothing was changed.",
            )
        }
        Ok(_) => {}
        Err(_) => return Some("Could not read this copy; nothing was changed."),
    }
    match scenery_core::skill_tree::scan_secrets(stray) {
        Ok(hits) if hits.is_empty() => None,
        Ok(_) => Some(
            "This copy contains what looks like a password or key, which Scenery does not \
             upload. Remove it first; nothing was changed.",
        ),
        Err(_) => Some("Could not read this copy; nothing was changed."),
    }
}

/// A catalog skill's changes do not run until IT approves them in these modes.
fn strict_mode(env: &ChooseEnv) -> bool {
    let db = env.status.root.as_std_path().join("state.db");
    let Ok(conn) =
        rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
    else {
        return false;
    };
    let mode: Option<String> = conn
        .query_row(
            "SELECT value FROM sync_state WHERE key = 'managed_paths_mode'",
            [],
            |r| r.get(0),
        )
        .ok();
    matches!(mode.as_deref(), Some("quarantine" | "approve_required"))
}

fn used(
    env: &ChooseEnv,
    presence: &str,
    here: &InventoryItem,
    synced: &InventoryItem,
    own: bool,
    out: &UseOutcome,
) -> Chosen {
    let home = &env.status.home;
    let canonical = mask_home(home, &synced.path);
    let stray = mask_home(home, &here.path);
    let mut used = format!("Scenery now syncs this copy's files from {canonical}.");
    if out.stray_removed {
        used.push_str(&format!(
            " The folder at {stray} was moved to the restore backups."
        ));
    } else {
        used.push_str(&format!(
            " This copy changed while Scenery was working, so the folder at {stray} was left as \
             it is; Scenery syncs the content it had before that change."
        ));
    }
    match &out.relink {
        Relink::NotNeeded => {}
        Relink::Made => used.push_str(&format!(
            " Claude Code's link to the synced copy is at {stray} again."
        )),
        Relink::Blocked(why) => used.push_str(&format!(
            " Claude Code's link to the synced copy could not be put at {stray} ({why}); \
             whatever is at that path was left as it is."
        )),
    }
    let mut replaced =
        "Its earlier content was saved in the restore backups first; nothing was lost.".to_string();
    if out.had_unsynced_edits {
        replaced.push_str(" It had changes that were not uploaded yet; they are in that backup.");
    }
    replaced.push_str(if own {
        " The new content becomes a new private version of your skill."
    } else {
        " The new content becomes a private branch of this catalog skill; submit it for review \
         in the portal."
    });
    if !own && strict_mode(env) {
        replaced.push_str(" In this organization it does not run until IT approves it.");
    }
    Chosen {
        report: ChooseReport {
            schema: 1,
            command: "sync_choose",
            presence: presence.to_string(),
            results: vec![
                LocalResult::new(&here.id, LocalOutcome::Used, used),
                LocalResult::new(&synced.id, LocalOutcome::Replaced, replaced),
            ],
            set_aside: vec![
                mask_home(home, out.backup_canonical.as_str()),
                mask_home(home, out.backup_stray.as_str()),
            ],
            own: Some(own),
        },
        exit: 0,
        moved: true,
    }
}

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
#[path = "sync_use_tests.rs"]
mod tests;
