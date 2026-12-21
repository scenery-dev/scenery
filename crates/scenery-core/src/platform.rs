//! Platform gating for code paths a later plan implements on Windows.
//!
//! A command that has no Windows implementation yet fails with
//! [`WINDOWS_NOT_READY`] instead of doing less than it does on Unix.

/// The single message for a Windows code path that a later plan implements.
pub const WINDOWS_NOT_READY: &str =
    "this command is not available on Windows yet in this build of Scenery";

/// `Err(anyhow!(WINDOWS_NOT_READY))` on Windows, `Ok(())` elsewhere.
///
/// `what` names the path being refused; it is logged, never shown in place
/// of the message.
#[cfg(windows)]
pub fn require_unix_for_now(what: &str) -> anyhow::Result<()> {
    tracing::debug!(what, "refusing a path not built for Windows yet");
    Err(anyhow::anyhow!(WINDOWS_NOT_READY))
}

/// `Err(anyhow!(WINDOWS_NOT_READY))` on Windows, `Ok(())` elsewhere.
#[cfg(not(windows))]
pub fn require_unix_for_now(_what: &str) -> anyhow::Result<()> {
    Ok(())
}
