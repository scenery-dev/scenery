//! Every word the tray shows the user, in one place.
//!
//! The words match the Mac menu bar where the state is the same, with "PC"
//! for "Mac" and "Sign in" (never "Log in").

use crate::model::TrayState;

/// The title of every dialog and notification.
pub const APP_NAME: &str = "Scenery";

pub const STATUS_WORKING: &str = "Scenery is on.";
pub const STATUS_NOT_SIGNED_IN: &str = "Sign in to finish setting up Scenery";
pub const STATUS_SIGNED_OUT: &str = "Scenery was signed out on this PC";
pub const STATUS_REVOKED: &str = "IT signed this PC out of Scenery";
pub const STATUS_NOT_RUNNING: &str = "Scenery is not running";
pub const STATUS_UNKNOWN: &str = "Scenery could not read its status";

pub const ITEM_SIGN_IN: &str = "Sign in…";
pub const ITEM_SIGN_IN_AGAIN: &str = "Sign in again…";
pub const ITEM_PAIR_AGAIN: &str = "Pair this PC again…";
pub const ITEM_OPEN_PORTAL: &str = "Open the portal";
pub const ITEM_RUN_CHECK: &str = "Run a check…";
pub const ITEM_RESTART: &str = "Restart Scenery";
pub const ITEM_SIGN_OUT: &str = "Sign out…";

pub const BUSY_SIGNING_IN: &str = "Waiting for the browser…";
pub const BUSY_PAIRING: &str = "Pairing…";
pub const BUSY_RESTARTING: &str = "Restarting…";
pub const BUSY_CHECKING: &str = "Running the check…";
pub const BUSY_SIGNING_OUT: &str = "Signing out…";

pub const NOTIFY_INSTALLED: &str = "Scenery is installed. Sign in to finish.";
pub const NOTIFY_SIGNED_IN: &str = "Scenery is signed in.";
pub const NOTIFY_RESTARTED: &str = "Scenery restarted.";

pub const CHECK_ALL_OK: &str = "Everything looks fine.";
pub const CHECK_COPY_FOR_SUPPORT: &str = "Copy for support";
pub const CHECK_CLOSE: &str = "Close";
pub const CHECK_TRY_AGAIN: &str = "Try again";
pub const CHECK_FAILED: &str = "Scenery could not run the check.";

/// Shown when a sign-in or a pairing ran out of time (`auth login` waits
/// up to 5 minutes for the browser; pairing has the same timeout).
pub const SIGN_IN_TOO_LONG: &str = "The sign-in took too long. Try again.";
pub const PAIR_TOO_LONG: &str = "Pairing took too long. Try again.";

/// Shown when an action failed and the runner gave no error line.
pub const ACTION_FAILED: &str = "Scenery could not finish that. Run a check to see why.";

pub const SIGN_OUT_CONFIRM: &str =
    "Scenery will stop syncing tools on this PC until you sign in again.";
pub const SIGN_OUT_TITLE: &str = "Sign out of Scenery?";
pub const SIGN_OUT_BUTTON: &str = "Sign out";

pub const PAIR_TITLE: &str = "Pair this PC again";
pub const PAIR_HINT: &str = "Enter the pairing code from the Scenery portal.";
pub const PAIR_LABEL: &str = "Pairing code";
pub const PAIR_BUTTON: &str = "Pair";
pub const PAIR_CANCEL: &str = "Cancel";

/// The first menu line (and the tooltip) for a state.
pub fn status_line(state: &TrayState) -> String {
    match state {
        TrayState::Working { user: Some(user) } => {
            format!("Scenery is on. Signed in as {user}.")
        }
        TrayState::Working { user: None } => STATUS_WORKING.to_string(),
        TrayState::NotSignedIn => STATUS_NOT_SIGNED_IN.to_string(),
        TrayState::SignedOut => STATUS_SIGNED_OUT.to_string(),
        TrayState::Revoked => STATUS_REVOKED.to_string(),
        TrayState::NotRunning => STATUS_NOT_RUNNING.to_string(),
        TrayState::Unknown => STATUS_UNKNOWN.to_string(),
    }
}
