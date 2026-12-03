//! `scenery daemon uninstall --json`: remove only the per-user agent that
//! `scenery daemon install` created, and say so in one JSON object for the
//! Mac app. Never the pkg or brew agent, never state or skills.
//!
//! ```json
//! {"schema": 1, "command": "remove_agent", "removed": true,
//!  "presence": "none|free_mode|full_runner", "message": "..."}
//! ```
//!
//! `presence` is detected after the removal. Exit 0 when the agent was
//! removed or there was nothing to remove, 1 when the removal failed, 2 when
//! refused: run as root, or the only agent present is a pkg or brew one this
//! command does not own.

use crate::install::{presence, AgentRemoval, RunnerPresence};
use anyhow::Result;
use serde::Serialize;
use std::path::{Path, PathBuf};

/// Everything the command needs from the machine, injected so tests use a
/// fixture home, no real euid and no real `launchctl`.
pub(crate) struct RemoveAgentEnv<'a> {
    pub euid: u32,
    pub home: PathBuf,
    /// The Scenery data dir (where `state.db` lives).
    pub root: PathBuf,
    pub system_plist: PathBuf,
    pub xdg_config_home: Option<PathBuf>,
    /// Removes the per-user agent (production: `install::uninstall_to` with
    /// its progress lines discarded).
    pub remove: &'a dyn Fn() -> Result<AgentRemoval>,
}

#[derive(Debug, Serialize)]
struct RemoveAgentJson {
    schema: u32,
    command: &'static str,
    removed: bool,
    presence: &'static str,
    message: String,
}

fn presence_name(p: RunnerPresence) -> &'static str {
    match p {
        RunnerPresence::None => "none",
        RunnerPresence::FreeMode => "free_mode",
        RunnerPresence::FullRunner => "full_runner",
    }
}

/// Run the command; prints exactly one JSON object to `out` and returns the
/// exit code.
pub(crate) fn run_json(env: &RemoveAgentEnv, out: &mut dyn std::io::Write) -> Result<i32> {
    let (code, removed, message) = decide(env);
    let presence = presence::detect_in(
        &env.root,
        &env.home,
        &env.system_plist,
        env.xdg_config_home.as_deref(),
    );
    let body = RemoveAgentJson {
        schema: 1,
        command: "remove_agent",
        removed,
        presence: presence_name(presence),
        message,
    };
    writeln!(out, "{}", serde_json::to_string(&body)?)?;
    Ok(code)
}

/// `(exit code, removed, message)`.
fn decide(env: &RemoveAgentEnv) -> (i32, bool, String) {
    if env.euid == 0 {
        return (
            2,
            false,
            "Refusing to run as root; run it as the user whose Scenery agent you want to remove."
                .into(),
        );
    }
    match (env.remove)() {
        Ok(AgentRemoval::Removed) => (
            0,
            true,
            "Scenery's background agent was removed; your skills and Scenery's data were kept."
                .into(),
        ),
        Ok(AgentRemoval::NothingToRemove)
            if presence::foreign_agent_installed(
                &env.home,
                &env.system_plist,
                env.xdg_config_home.as_deref(),
            ) =>
        {
            (
                2,
                false,
                "The Scenery agent on this Mac was installed by your IT department's package \
                 or by Homebrew, so this command does not remove it."
                    .into(),
            )
        }
        Ok(AgentRemoval::NothingToRemove) => (
            0,
            false,
            "No Scenery background agent was installed, so nothing was removed.".into(),
        ),
        Err(e) => (
            1,
            false,
            format!(
                "Could not remove Scenery's background agent: {}.",
                mask_home(&env.home, &format!("{e:#}"))
                    .trim_end_matches(['.', '\n', ' '])
                    .replace('\n', " ")
            ),
        ),
    }
}

fn mask_home(home: &Path, text: &str) -> String {
    let h = home.display().to_string();
    if h.is_empty() || h == "/" {
        text.to_string()
    } else {
        text.replace(&h, "~")
    }
}

#[cfg(test)]
#[path = "daemon_uninstall_tests.rs"]
mod tests;
