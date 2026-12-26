//! The tray's controller: events in, effects out. Pure, so every rule of
//! the tray (busy, notifications, first run, the pairing code) is tested
//! here without a window. The Windows shell turns each effect into a call
//! and each result back into an event.
//!
//! It never asks to be woken: the state is re-read only on the events the
//! shell feeds it (start, menu opening, change signal, daemon seen, action
//! done), never on a timer. While nothing runs, the menu is shown after the
//! status read its opening asked for, or after the shell's short post-click
//! wait (`MenuWaitOver`); while an action runs it is shown at once.

use std::fmt;

use crate::copy;
use crate::model::{menu_for, state_of, Action, Busy, DaemonSeen, Status, TrayState};
use crate::support::{check_dialog_text, support_text, Doctor};

/// `Debug` is written by hand so `PairCodeEntered` never prints its code.
#[derive(Clone, PartialEq, Eq)]
pub enum Event {
    Started,
    MenuOpening,
    /// The shell's short wait for the menu's status read is over.
    MenuWaitOver,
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
        /// The tray ended the call at its timeout.
        timed_out: bool,
    },
    DoctorRead(Option<Doctor>),
    /// `None` when the user cancelled the pairing dialog.
    PairCodeEntered(Option<String>),
    SignOutConfirmed(bool),
}

/// What the shell must do. `RunPair` carries the pairing code: the shell
/// passes it to the child's environment only and never logs an effect.
/// `Debug` is written by hand so `RunPair` never prints its code.
#[derive(Clone, PartialEq, Eq)]
pub enum Effect {
    ReadStatus,
    Redraw,
    ShowMenu,
    /// Start the short wait (about 1 s) after which the shell feeds
    /// `MenuWaitOver`.
    StartMenuWait,
    Run(Action),
    RunPair {
        code: String,
    },
    RunDoctor,
    AskPairCode,
    ConfirmSignOut,
    OpenUrl(String),
    Notify {
        text: String,
    },
    ShowError {
        text: String,
        retry: Option<Action>,
    },
    ShowCheck {
        text: String,
        support: String,
    },
    RememberFirstRunShown,
}

const REDACTED: &str = "<redacted>";

impl fmt::Debug for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Event::Started => f.write_str("Started"),
            Event::MenuOpening => f.write_str("MenuOpening"),
            Event::MenuWaitOver => f.write_str("MenuWaitOver"),
            Event::ChangeSignal => f.write_str("ChangeSignal"),
            Event::DaemonSeen(d) => f.debug_tuple("DaemonSeen").field(d).finish(),
            Event::Clicked(a) => f.debug_tuple("Clicked").field(a).finish(),
            Event::DefaultClicked => f.write_str("DefaultClicked"),
            Event::NotificationClicked => f.write_str("NotificationClicked"),
            Event::StatusRead(s) => f.debug_tuple("StatusRead").field(s).finish(),
            Event::ActionDone {
                action,
                ok,
                message,
                timed_out,
            } => f
                .debug_struct("ActionDone")
                .field("action", action)
                .field("ok", ok)
                .field("message", message)
                .field("timed_out", timed_out)
                .finish(),
            Event::DoctorRead(d) => f.debug_tuple("DoctorRead").field(d).finish(),
            Event::PairCodeEntered(code) => {
                let shown = code.as_ref().map(|_| REDACTED);
                f.debug_tuple("PairCodeEntered").field(&shown).finish()
            }
            Event::SignOutConfirmed(yes) => f.debug_tuple("SignOutConfirmed").field(yes).finish(),
        }
    }
}

impl fmt::Debug for Effect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Effect::ReadStatus => f.write_str("ReadStatus"),
            Effect::Redraw => f.write_str("Redraw"),
            Effect::ShowMenu => f.write_str("ShowMenu"),
            Effect::StartMenuWait => f.write_str("StartMenuWait"),
            Effect::Run(a) => f.debug_tuple("Run").field(a).finish(),
            Effect::RunPair { .. } => f
                .debug_struct("RunPair")
                .field("code", &format_args!("{REDACTED}"))
                .finish(),
            Effect::RunDoctor => f.write_str("RunDoctor"),
            Effect::AskPairCode => f.write_str("AskPairCode"),
            Effect::ConfirmSignOut => f.write_str("ConfirmSignOut"),
            Effect::OpenUrl(url) => f.debug_tuple("OpenUrl").field(url).finish(),
            Effect::Notify { text } => f.debug_struct("Notify").field("text", text).finish(),
            Effect::ShowError { text, retry } => f
                .debug_struct("ShowError")
                .field("text", text)
                .field("retry", retry)
                .finish(),
            Effect::ShowCheck { text, support } => f
                .debug_struct("ShowCheck")
                .field("text", text)
                .field("support", support)
                .finish(),
            Effect::RememberFirstRunShown => f.write_str("RememberFirstRunShown"),
        }
    }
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
    /// The menu was asked for while nothing ran: it is shown after the next
    /// status read, or when the shell's short wait is over, whichever comes
    /// first, and dropped when anything else is started meanwhile.
    menu_waiting: bool,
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
            menu_waiting: false,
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
        let out = self.handle(e);
        if self.menu_waiting && out.iter().any(starts_something) {
            // A dialog, an action or the browser comes first: the menu is
            // never shown after it.
            self.menu_waiting = false;
        }
        out
    }

    fn handle(&mut self, e: Event) -> Vec<Effect> {
        match e {
            Event::Started | Event::ChangeSignal => vec![Effect::ReadStatus],
            Event::MenuOpening => self.on_menu_opening(),
            Event::MenuWaitOver => {
                if std::mem::take(&mut self.menu_waiting) {
                    vec![Effect::ShowMenu]
                } else {
                    Vec::new()
                }
            }
            Event::DaemonSeen(daemon) => self.on_daemon(daemon),
            Event::Clicked(action) => self.on_click(action),
            Event::DefaultClicked | Event::NotificationClicked => self.on_default(),
            Event::StatusRead(status) => self.on_status(status),
            Event::ActionDone {
                action,
                ok,
                message,
                timed_out,
            } => self.on_done(action, ok, message, timed_out),
            Event::DoctorRead(doctor) => self.on_doctor(doctor),
            Event::PairCodeEntered(code) => self.on_pair_code(code),
            Event::SignOutConfirmed(yes) => self.on_sign_out_confirmed(yes),
        }
    }

    /// While an action runs the status read would wait behind it on the
    /// worker, so the menu opens at once, with the busy text. Otherwise it
    /// waits for the read, for a short while at most.
    fn on_menu_opening(&mut self) -> Vec<Effect> {
        if self.busy != Busy::No {
            self.menu_waiting = false;
            return vec![Effect::ReadStatus, Effect::ShowMenu];
        }
        if self.menu_waiting {
            return vec![Effect::ReadStatus];
        }
        self.menu_waiting = true;
        vec![Effect::ReadStatus, Effect::StartMenuWait]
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
        if std::mem::take(&mut self.menu_waiting) {
            out.push(Effect::ShowMenu);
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

    /// The install notice, once: on the first Not signed in. Any other known
    /// sign-in state first (Working, Signed out, Revoked) spends it
    /// silently, so a later sign-out never says "Scenery is installed".
    /// Not running and Unknown leave it for a later read.
    fn first_run(&mut self) -> Vec<Effect> {
        if self.first_run_shown {
            return Vec::new();
        }
        let mut out = Vec::new();
        match self.state {
            TrayState::NotSignedIn => out.push(notify(copy::NOTIFY_INSTALLED.to_string())),
            TrayState::Working { .. } | TrayState::SignedOut | TrayState::Revoked => {}
            TrayState::NotRunning | TrayState::Unknown => return out,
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

    fn on_done(
        &mut self,
        action: Action,
        ok: bool,
        message: Option<String>,
        timed_out: bool,
    ) -> Vec<Effect> {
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
        let too_long = match action {
            Action::SignIn if timed_out => Some(copy::SIGN_IN_TOO_LONG),
            Action::PairAgain if timed_out => Some(copy::PAIR_TOO_LONG),
            _ => None,
        };
        let text = match (too_long, message) {
            (Some(words), _) => words.to_string(),
            (None, Some(line)) if !line.trim().is_empty() => line,
            (None, Some(_) | None) => copy::ACTION_FAILED.to_string(),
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

/// An effect after which a waiting menu would open unasked.
fn starts_something(effect: &Effect) -> bool {
    match effect {
        Effect::Run(_)
        | Effect::RunPair { .. }
        | Effect::RunDoctor
        | Effect::AskPairCode
        | Effect::ConfirmSignOut
        | Effect::OpenUrl(_)
        | Effect::ShowError { .. }
        | Effect::ShowCheck { .. } => true,
        Effect::ReadStatus
        | Effect::Redraw
        | Effect::ShowMenu
        | Effect::StartMenuWait
        | Effect::Notify { .. }
        | Effect::RememberFirstRunShown => false,
    }
}

fn notify(text: String) -> Effect {
    Effect::Notify { text }
}

#[cfg(test)]
#[path = "controller_tests.rs"]
mod controller_tests;
