//! The tray's state and menu, as pure functions of `scenery status --json`
//! and what the supervisor knows about the daemon it runs.

use serde::Deserialize;

use crate::copy;

/// The fields of `scenery status --json` the tray reads. Unknown fields are
/// ignored so a newer runner's extra fields do not break the tray.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Status {
    pub presence: String,
    pub signed_in: bool,
    pub sign_in: String,
    pub user: Option<String>,
    pub registry: Option<String>,
    pub daemon_running: bool,
}

/// What the supervisor itself knows about the daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonSeen {
    /// The supervisor started it and it is running.
    Running,
    /// It exited and the supervisor is backing off before starting it again.
    Restarting,
    /// It kept exiting and the supervisor stopped trying.
    GaveUp,
    /// The supervisor does not run the daemon; trust `status`.
    NotSupervised,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayState {
    Working { user: Option<String> },
    NotSignedIn,
    SignedOut,
    Revoked,
    NotRunning,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    SignIn,
    PairAgain,
    Restart,
    RunCheck,
    OpenPortal,
    SignOut,
}

/// The action running right now, if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Busy {
    No,
    SigningIn,
    Pairing,
    Restarting,
    Checking,
    SigningOut,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItem {
    pub text: String,
    pub action: Option<Action>,
    pub default: bool,
    pub enabled: bool,
    pub separator_before: bool,
}

/// The Windows tooltip buffer (`NOTIFYICONDATAW::szTip`) holds 128 UTF-16
/// units including the terminating NUL.
const TOOLTIP_MAX: usize = 127;

/// Maps the runner's status and the supervisor's view of the daemon to one
/// state. Not running outranks every sign-in state because `auth login`
/// needs a running daemon.
pub fn state_of(status: Option<&Status>, daemon: DaemonSeen) -> TrayState {
    let Some(status) = status else {
        return TrayState::Unknown;
    };
    let not_running = match daemon {
        DaemonSeen::Restarting | DaemonSeen::GaveUp => true,
        DaemonSeen::NotSupervised => !status.daemon_running,
        DaemonSeen::Running => false,
    };
    if not_running {
        return TrayState::NotRunning;
    }
    match status.sign_in.as_str() {
        "revoked" => TrayState::Revoked,
        "ended" | "unreadable" | "missing" => TrayState::SignedOut,
        "none" => TrayState::NotSignedIn,
        "ok" | "locked" => TrayState::Working {
            user: status.user.clone(),
        },
        _ => TrayState::Unknown,
    }
}

/// True for every state but Working: the icon shows the attention dot.
pub fn needs_attention(state: &TrayState) -> bool {
    match state {
        TrayState::Working { .. } => false,
        TrayState::NotSignedIn
        | TrayState::SignedOut
        | TrayState::Revoked
        | TrayState::NotRunning
        | TrayState::Unknown => true,
    }
}

/// The status line, cut to fit the tooltip buffer.
pub fn tooltip(state: &TrayState) -> String {
    let line = copy::status_line(state);
    if line.encode_utf16().count() <= TOOLTIP_MAX {
        return line;
    }
    let ellipsis = '…';
    let budget = TOOLTIP_MAX - ellipsis.len_utf16();
    let mut out = String::new();
    let mut used = 0;
    for c in line.chars() {
        if used + c.len_utf16() > budget {
            break;
        }
        used += c.len_utf16();
        out.push(c);
    }
    out.push(ellipsis);
    out
}

/// The action that fixes a state, with its menu text.
fn fix_for(state: &TrayState) -> Option<(Action, &'static str)> {
    match state {
        TrayState::NotSignedIn => Some((Action::SignIn, copy::ITEM_SIGN_IN)),
        TrayState::SignedOut => Some((Action::SignIn, copy::ITEM_SIGN_IN_AGAIN)),
        TrayState::Revoked => Some((Action::PairAgain, copy::ITEM_PAIR_AGAIN)),
        TrayState::NotRunning => Some((Action::Restart, copy::ITEM_RESTART)),
        TrayState::Working { .. } | TrayState::Unknown => None,
    }
}

fn busy_action(busy: Busy) -> Option<(Action, &'static str)> {
    match busy {
        Busy::No => None,
        Busy::SigningIn => Some((Action::SignIn, copy::BUSY_SIGNING_IN)),
        Busy::Pairing => Some((Action::PairAgain, copy::BUSY_PAIRING)),
        Busy::Restarting => Some((Action::Restart, copy::BUSY_RESTARTING)),
        Busy::Checking => Some((Action::RunCheck, copy::BUSY_CHECKING)),
        Busy::SigningOut => Some((Action::SignOut, copy::BUSY_SIGNING_OUT)),
    }
}

fn action_item(action: Action, text: &str, default: bool) -> MenuItem {
    MenuItem {
        text: text.to_string(),
        action: Some(action),
        default,
        enabled: true,
        separator_before: false,
    }
}

/// The menu for a state. While an action runs, its item shows the busy text
/// and every action item is disabled, so a second click starts nothing.
pub fn menu_for(state: &TrayState, busy: Busy) -> Vec<MenuItem> {
    let mut items = vec![MenuItem {
        text: copy::status_line(state),
        action: None,
        default: false,
        enabled: false,
        separator_before: false,
    }];
    let fix = fix_for(state);
    if let Some((action, text)) = fix {
        items.push(action_item(action, text, true));
    }
    let mut portal = action_item(Action::OpenPortal, copy::ITEM_OPEN_PORTAL, false);
    portal.enabled = !matches!(state, TrayState::Unknown);
    items.push(portal);
    items.push(action_item(Action::RunCheck, copy::ITEM_RUN_CHECK, false));
    if !matches!(fix, Some((Action::Restart, _))) {
        items.push(action_item(Action::Restart, copy::ITEM_RESTART, false));
    }
    if let Some(first_action) = items.get_mut(1) {
        first_action.separator_before = true;
    }
    if matches!(state, TrayState::Working { .. }) {
        let mut sign_out = action_item(Action::SignOut, copy::ITEM_SIGN_OUT, false);
        sign_out.separator_before = true;
        items.push(sign_out);
    }
    apply_busy(&mut items, busy);
    items
}

fn apply_busy(items: &mut [MenuItem], busy: Busy) {
    let Some((running, busy_text)) = busy_action(busy) else {
        return;
    };
    for item in items.iter_mut() {
        if item.action.is_none() {
            continue;
        }
        item.enabled = false;
        if item.action == Some(running) {
            item.text = busy_text.to_string();
        }
    }
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod model_tests;
