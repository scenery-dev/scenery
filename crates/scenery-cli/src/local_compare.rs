//! `scenery local compare <inventory id> [--json]`: what differs between one
//! copy of a skill and the other copies of the same name that free mode would
//! ask the user to choose between. Read-only: it scans like `scenery
//! inventory` (no `AppState`, no keychain, no file, no `state.db` write, no
//! daemon call, no network). Free mode and no-runner Macs only; with a full
//! runner `sync compare` is the command.
//!
//! The id must be an unmanaged, unprotected skill that has another copy of its
//! name (managed or unmanaged, not protected, not turned off) whose content hash
//! differs from its own (an unknown hash counts as different). Those are the
//! copies `scenery local manage` reports as `conflict`. `against` lists every
//! such other copy, in inventory order (`published: false`, `own: null`).
//!
//! The report is the `sync compare` shape (`"schema": 1`), with `"command":
//! "local_compare"`; the per-file rules are the same code (`compare_dirs`).
//! A copy that is a link to a folder (a dev skill linked into a client folder)
//! is compared by its target folder; links inside a tree are never followed.
//! Exit 0 compared, 2 refused / not found / run as root (`{"error":
//! "run_as_root"}`), 1 failed.

use anyhow::Result;
use scenery_daemon::managed_paths::inventory::{collect_with_sync, InventoryItem};
use scenery_daemon::managed_paths::local::LocalOutcome;
use time::OffsetDateTime;

use crate::local::{presence_name, LocalEnv, FULL_RUNNER_MSG};
use crate::status::mask_home;
use crate::sync_choose::unmask;
use crate::sync_compare::{compare_dirs, render_text, CompareReport, Compared, Copy, Other};

fn report(env: &LocalEnv, id: &str, result: LocalOutcome, message: &str, exit: i32) -> Compared {
    Compared {
        report: CompareReport {
            schema: 1,
            command: "local_compare",
            presence: presence_name(env.presence).to_string(),
            id: id.to_string(),
            result,
            message: message.to_string(),
            name: None,
            here: None,
            against: Vec::new(),
            truncated: false,
        },
        exit,
    }
}

/// A skill free mode can list as a copy: not protected, and either unmanaged
/// or the managed copy the others are compared with.
fn is_copy(i: &InventoryItem) -> bool {
    i.kind == "skill" && !i.protected && (i.state == "unmanaged" || i.state == "managed")
}

fn differs(a: &InventoryItem, b: &InventoryItem) -> bool {
    match (&a.content_hash, &b.content_hash) {
        (Some(x), Some(y)) => x != y,
        _ => true,
    }
}

pub(crate) fn compare(env: &LocalEnv, id: &str) -> Compared {
    if env.presence == crate::install::RunnerPresence::FullRunner {
        return report(
            env,
            id,
            LocalOutcome::Refused,
            &format!("{FULL_RUNNER_MSG}; nothing was changed."),
            2,
        );
    }
    let state_db = env.root.as_std_path().join("state.db");
    let inv = match collect_with_sync(
        &env.home,
        state_db.is_file().then_some(state_db.as_path()),
        OffsetDateTime::now_utc(),
        false,
    ) {
        Ok(inv) => inv,
        Err(e) => {
            return report(
                env,
                id,
                LocalOutcome::Failed,
                &format!(
                    "Could not scan this Mac: {}",
                    mask_home(&env.home, &format!("{e:#}"))
                ),
                1,
            )
        }
    };
    let Some(here) = inv.items.iter().find(|i| i.id == id && i.kind == "skill") else {
        return report(env, id, LocalOutcome::NotFound, "No skill with this id.", 2);
    };
    if here.state != "unmanaged" || !is_copy(here) {
        return report(
            env,
            id,
            LocalOutcome::Refused,
            "This copy is not waiting for a choice, so there is nothing to compare.",
            2,
        );
    }
    let others: Vec<&InventoryItem> = inv
        .items
        .iter()
        .filter(|i| i.id != id && is_copy(i) && i.name == here.name && differs(here, i))
        .collect();
    if others.is_empty() {
        return report(
            env,
            id,
            LocalOutcome::Refused,
            "No other copy of this skill differs from this one, so there is nothing to compare.",
            2,
        );
    }
    let dir = |i: &InventoryItem| {
        let p = unmask(&i.path, &env.home);
        scenery_core::path_key::canonical(&p).unwrap_or(p)
    };
    let others_in: Vec<Other> = others
        .iter()
        .map(|o| Other {
            id: o.id.clone(),
            masked_path: mask_home(&env.home, &o.path),
            dir: dir(o),
            published: false,
            own: None,
        })
        .collect();
    let (against, truncated) = match compare_dirs(&env.home, &dir(here), &others_in) {
        Ok(v) => v,
        Err(e) => {
            return report(
                env,
                id,
                LocalOutcome::Failed,
                &format!(
                    "Could not compare the copies: {}",
                    mask_home(&env.home, &format!("{e:#}"))
                ),
                1,
            )
        }
    };
    let message = if against
        .iter()
        .all(|a| a.files.iter().all(|f| f.status == "same"))
    {
        "The copies have the same files."
    } else {
        "The copies differ."
    };
    Compared {
        report: CompareReport {
            schema: 1,
            command: "local_compare",
            presence: presence_name(env.presence).to_string(),
            id: id.to_string(),
            result: LocalOutcome::Compared,
            message: message.to_string(),
            name: Some(here.name.clone()),
            here: Some(Copy {
                id: here.id.clone(),
                path: mask_home(&env.home, &here.path),
            }),
            against,
            truncated,
        },
        exit: 0,
    }
}

pub(crate) fn run_in(
    env: &LocalEnv,
    id: &str,
    json: bool,
    out: &mut dyn std::io::Write,
) -> Result<i32> {
    if env.euid == 0 {
        if json {
            writeln!(
                out,
                r#"{{"schema": 1, "command": "local_compare", "error": "run_as_root"}}"#
            )?;
        } else {
            eprintln!("scenery local compare: refusing to run as root. Run it as the user whose skills these are, not with sudo.");
        }
        return Ok(2);
    }
    let c = compare(env, id);
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&c.report)?)?;
    } else {
        write!(out, "{}", render_text(&c))?;
    }
    Ok(c.exit)
}

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
#[path = "local_compare_tests.rs"]
mod tests;
