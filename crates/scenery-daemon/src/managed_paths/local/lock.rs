//! The free-mode command lock: the existing `skill-removal.lock` file lock
//! ([`super::super::marker::try_lock_skill_removal`]), so two `scenery local`
//! processes (or a free-mode command and the daemon's removals) never change
//! skills at once. Never waits: a held lock is reported to the user.

use super::super::marker::try_lock_skill_removal;
use anyhow::Result;
use scenery_core::state::AppState;
use std::fs;

/// Take the command lock without waiting. `Ok(None)` means another process
/// holds it. The lock is released when the returned file is dropped. Touches
/// nothing but the lock file.
pub(super) fn try_lock_commands(state: &AppState) -> Result<Option<fs::File>> {
    try_lock_skill_removal(state.db_path.as_std_path())
}
