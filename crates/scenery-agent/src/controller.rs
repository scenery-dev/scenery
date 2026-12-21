//! The tray's controller: events in, effects out. Pure, so every rule of
//! the tray (busy, notifications, first run, the pairing code) is tested
//! here without a window. The Windows shell turns each effect into a call
//! and each result back into an event.
//!
//! It never asks to be woken: the state is re-read only on the events the
//! shell feeds it (start, menu opening, change signal, daemon seen, action
//! done), never on a timer.

use crate::copy;
use crate::model::{menu_for, state_of, Action, Busy, DaemonSeen, Status, TrayState};
use crate::support::{check_dialog_text, support_text, Doctor};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Started,
    MenuOpening,
    ChangeSignal,
    DaemonSeen(DaemonSeen),
    Clicked(Action),
    DefaultClicked,
    NotificationClicked,
    /// `None` when `status --json` failed or timed out.
    StatusRead(Option<Status>),
    ActionDone {
        action: Action,
        ok: bool,
        message: Option<String>,
    },
    DoctorRead(Option<Doctor>),
    /// `None` when the user cancelled the pairing dialog.
    PairCodeEntered(Option<String>),
    SignOutConfirmed(bool),
}

/// What the shell must do. `RunPair` carries the pairing code: the shell
/// passes it to the child's environment only and never logs an effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    ReadStatus,
    Redraw,
    ShowMenu,
    Run(Action),
    RunPair { code: String },
    RunDoctor,
    AskPairCode,
    ConfirmSignOut,
    OpenUrl(String),
    Notify { text: String },
    ShowError { text: String, retry: Option<Action> },
    ShowCheck { text: String, support: String },
    RememberFirstRunShown,
}

#[derive(Debug, Clone)]
pub struct Controller {
    status: Option<Status>,
    /// The registry from the last status that was read, kept across a
    /// failed read so Try again still finds the pairing page.
    registry: Option<String>,
    daemon: DaemonSeen,
    state: TrayState,
    busy: Busy,
    first_run_shown: bool,
    /// Set while Working; the next Signed out or Revoked notifies and
    /// clears it, so the notice is not repeated until Working again.
    signed_out_armed: bool,
    /// Set once the give-up notice was shown, until the daemon is seen in
    /// another state.
    gave_up_notified: bool,
}

/// Characters stripped from both ends of a pasted pairing code.
fn is_pair_code_noise(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '"' | '\'' | '\u{201C}' | '\u{201D}' | '\u{2018}' | '\u{2019}'
        )
}

impl Controller {
    pub fn new(first_run_shown: bool) -> Self {
        Controller {
            status: None,
            registry: None,
            daemon: DaemonSeen::NotSupervised,
            state: TrayState::Unknown,
            busy: Busy::No,
            first_run_shown,
            signed_out_armed: false,
            gave_up_notified: false,
        }
    }

    pub fn state(&self) -> &TrayState {
        &self.state
    }

    pub fn busy(&self) -> Busy {
        self.busy
    }

    /// The registry the runner last reported, for the shell's runner calls.
    pub fn registry(&self) -> Option<&str> {
        self.registry.as_deref()
    }

    pub fn on(&mut self, e: Event) -> Vec<Effect> {
        match e {
            Event::Started | Event::ChangeSignal => vec![Effect::ReadStatus],
            Event::MenuOpening => vec![Effect::ReadStatus, Effect::ShowMenu],
            Event::DaemonSeen(daemon) => self.on_daemon(daemon),
            Event::Clicked(action) => self.on_click(action),
            Event::DefaultClicked | Event::NotificationClicked => self.on_default(),
            Event::StatusRead(status) => self.on_status(status),
            Event::ActionDone {
                action,
                ok,
                message,
            } => self.on_done(action, ok, message),
            Event::DoctorRead(doctor) => self.on_doctor(doctor),
            Event::PairCodeEntered(code) => self.on_pair_code(code),
            Event::SignOutConfirmed(yes) => self.on_sign_out_confirmed(yes),
        }
    }

    fn on_daemon(&mut self, daemon: DaemonSeen) -> Vec<Effect> {
        self.daemon = daemon;
        let mut out = vec![Effect::ReadStatus];
        let new = state_of(self.status.as_ref(), daemon);
        if new != self.state {
            out.push(Effect::Redraw);
        }
        out.extend(self.enter_state(new));
        match daemon {
            DaemonSeen::GaveUp => {
                if !self.gave_up_notified {
                    self.gave_up_notified = true;
                    out.push(notify(copy::status_line(&TrayState::NotRunning)));
                }
            }
            DaemonSeen::Running | DaemonSeen::Restarting | DaemonSeen::NotSupervised => {
                self.gave_up_notified = false;
            }
        }
        out
    }

    fn on_status(&mut self, status: Option<Status>) -> Vec<Effect> {
        if let Some(read) = &status {
            self.registry = read.registry.clone();
        }
        let known = status.is_some();
        self.status = status;
        let new = state_of(self.status.as_ref(), self.daemon);
        let mut out = vec![Effect::Redraw];
        out.extend(self.enter_state(new));
        if known {
            out.extend(self.first_run());
        }
        out
    }

    /// Moves to a state and returns the notification the change earns.
    fn enter_state(&mut self, new: TrayState) -> Vec<Effect> {
        let mut out = Vec::new();
        match &new {
            TrayState::Working { .. } => self.signed_out_armed = true,
            TrayState::SignedOut | TrayState::Revoked => {
                if self.signed_out_armed {
                    self.signed_out_armed = false;
                    out.push(notify(copy::status_line(&new)));
                }
            }
            TrayState::NotSignedIn | TrayState::NotRunning | TrayState::Unknown => {}
        }
        self.state = new;
        out
    }

    /// The install notice, once: on the first Not signed in. Reaching
    /// Working first spends it silently, so a later sign-out never says
    /// "Scenery is installed".
    fn first_run(&mut self) -> Vec<Effect> {
        if self.first_run_shown {
            return Vec::new();
        }
        let mut out = Vec::new();
        match self.state {
            TrayState::NotSignedIn => out.push(notify(copy::NOTIFY_INSTALLED.to_string())),
            TrayState::Working { .. } => {}
            TrayState::SignedOut
            | TrayState::Revoked
            | TrayState::NotRunning
            | TrayState::Unknown => return out,
        }
        self.first_run_shown = true;
        out.push(Effect::RememberFirstRunShown);
        out
    }

    fn on_click(&mut self, action: Action) -> Vec<Effect> {
        if self.busy != Busy::No {
            return Vec::new();
        }
        match action {
            Action::SignIn => {
                self.busy = Busy::SigningIn;
                vec![Effect::Run(Action::SignIn)]
            }
            Action::Restart => {
                self.busy = Busy::Restarting;
                vec![Effect::Run(Action::Restart)]
            }
            Action::RunCheck => {
                self.busy = Busy::Checking;
                vec![Effect::RunDoctor]
            }
            Action::OpenPortal => self.open("/portal").into_iter().collect(),
            Action::PairAgain => {
                self.busy = Busy::Pairing;
                let mut out: Vec<Effect> =
                    self.open("/portal/devices?pair=1").into_iter().collect();
                out.push(Effect::AskPairCode);
                out
            }
            Action::SignOut => {
                self.busy = Busy::SigningOut;
                vec![Effect::ConfirmSignOut]
            }
        }
    }

    /// A double click or a notification click: the state's default item.
    fn on_default(&mut self) -> Vec<Effect> {
        let mut default = None;
        for item in menu_for(&self.state, Busy::No) {
            if item.default {
                default = item.action;
            }
        }
        match default {
            Some(action) => self.on_click(action),
            None => Vec::new(),
        }
    }

    fn open(&self, path: &str) -> Option<Effect> {
        let base = self.registry.as_deref()?.trim_end_matches('/');
        if base.is_empty() {
            return None;
        }
        Some(Effect::OpenUrl(format!("{base}{path}")))
    }

    fn on_done(&mut self, action: Action, ok: bool, message: Option<String>) -> Vec<Effect> {
        self.busy = Busy::No;
        let mut out = vec![Effect::ReadStatus];
        if ok {
            match action {
                Action::SignIn | Action::PairAgain => {
                    out.push(notify(copy::NOTIFY_SIGNED_IN.to_string()));
                }
                Action::Restart => out.push(notify(copy::NOTIFY_RESTARTED.to_string())),
                Action::SignOut | Action::RunCheck | Action::OpenPortal => {}
            }
            return out;
        }
        let retry = match action {
            Action::SignIn | Action::PairAgain => Some(action),
            Action::Restart | Action::SignOut | Action::RunCheck | Action::OpenPortal => None,
        };
        let text = match message {
            Some(line) if !line.trim().is_empty() => line,
            Some(_) | None => copy::ACTION_FAILED.to_string(),
        };
        out.push(Effect::ShowError { text, retry });
        out
    }

    fn on_doctor(&mut self, doctor: Option<Doctor>) -> Vec<Effect> {
        self.busy = Busy::No;
        let result = match doctor {
            Some(d) => Effect::ShowCheck {
                text: check_dialog_text(&d),
                support: support_text(&d),
            },
            None => Effect::ShowError {
                text: copy::CHECK_FAILED.to_string(),
                retry: Some(Action::RunCheck),
            },
        };
        vec![Effect::ReadStatus, result]
    }

    fn on_pair_code(&mut self, code: Option<String>) -> Vec<Effect> {
        if self.busy != Busy::Pairing {
            return Vec::new();
        }
        let trimmed = match &code {
            Some(raw) => raw.trim_matches(is_pair_code_noise),
            None => "",
        };
        if trimmed.is_empty() {
            self.busy = Busy::No;
            return Vec::new();
        }
        vec![Effect::RunPair {
            code: trimmed.to_string(),
        }]
    }

    fn on_sign_out_confirmed(&mut self, yes: bool) -> Vec<Effect> {
        if self.busy != Busy::SigningOut {
            return Vec::new();
        }
        if yes {
            return vec![Effect::Run(Action::SignOut)];
        }
        self.busy = Busy::No;
        Vec::new()
    }
}

fn notify(text: String) -> Effect {
    Effect::Notify { text }
}

#[cfg(test)]
#[path = "controller_tests.rs"]
mod controller_tests;
