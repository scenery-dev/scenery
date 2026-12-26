#![allow(clippy::unwrap_used)]

use super::*;
use crate::copy;
use crate::support::Check;

const REGISTRY: &str = "https://dev.scenery.dev";

fn status_with(sign_in: &str, registry: Option<&str>) -> Status {
    Status {
        presence: "full_runner".to_string(),
        signed_in: sign_in == "ok" || sign_in == "locked",
        sign_in: sign_in.to_string(),
        user: Some("ada@example.com".to_string()),
        registry: registry.map(str::to_string),
        daemon_running: true,
    }
}

fn status(sign_in: &str) -> Status {
    status_with(sign_in, Some(REGISTRY))
}

fn read(c: &mut Controller, sign_in: &str) -> Vec<Effect> {
    c.on(Event::StatusRead(Some(status(sign_in))))
}

/// A controller past its first-run notice, in the given sign-in state.
fn controller_in(sign_in: &str) -> Controller {
    let mut c = Controller::new(true);
    c.on(Event::Started);
    read(&mut c, sign_in);
    c
}

fn notifications(effects: &[Effect]) -> Vec<String> {
    let mut out = Vec::new();
    for e in effects {
        if let Effect::Notify { text } = e {
            out.push(text.clone());
        }
    }
    out
}

fn has_run_pair(effects: &[Effect]) -> bool {
    for e in effects {
        if let Effect::RunPair { .. } = e {
            return true;
        }
    }
    false
}

#[test]
fn started_reads_status() {
    let mut c = Controller::new(true);
    assert_eq!(c.on(Event::Started), vec![Effect::ReadStatus]);
    assert_eq!(c.state(), &TrayState::Unknown);
    assert_eq!(c.busy(), Busy::No);
}

#[test]
fn change_signal_and_daemon_seen_read_status() {
    let mut c = controller_in("ok");
    assert_eq!(c.on(Event::ChangeSignal), vec![Effect::ReadStatus]);
    let effects = c.on(Event::DaemonSeen(DaemonSeen::Running));
    assert!(effects.contains(&Effect::ReadStatus));
}

#[test]
fn status_failure_gives_unknown_and_keeps_menu() {
    let mut c = controller_in("ok");
    let effects = c.on(Event::StatusRead(None));
    assert_eq!(c.state(), &TrayState::Unknown);
    assert!(effects.contains(&Effect::Redraw));
    assert_eq!(
        c.on(Event::MenuOpening),
        vec![Effect::ReadStatus, Effect::StartMenuWait]
    );
    assert!(c.on(Event::StatusRead(None)).contains(&Effect::ShowMenu));
}

fn menus(effects: &[Effect]) -> usize {
    effects.iter().filter(|e| **e == Effect::ShowMenu).count()
}

/// (1) While an action runs the menu opens at once with its busy text: the
/// status read would wait behind the action.
#[test]
fn menu_opens_at_once_while_busy() {
    let mut c = controller_in("none");
    c.on(Event::Clicked(Action::SignIn));
    assert_eq!(
        c.on(Event::MenuOpening),
        vec![Effect::ReadStatus, Effect::ShowMenu]
    );
    let mut c = controller_in("ok");
    c.on(Event::Clicked(Action::RunCheck));
    assert_eq!(
        c.on(Event::MenuOpening),
        vec![Effect::ReadStatus, Effect::ShowMenu]
    );
    // The read that follows does not open a second menu.
    assert_eq!(menus(&read(&mut c, "ok")), 0);
}

/// (2) Otherwise the menu waits for the fresh status, so a daemon that
/// died while nothing was watching it shows on the first opening.
#[test]
fn menu_opens_after_a_fresh_status() {
    let mut c = controller_in("ok");
    assert_eq!(
        c.on(Event::MenuOpening),
        vec![Effect::ReadStatus, Effect::StartMenuWait]
    );
    let effects = c.on(Event::StatusRead(Some(Status {
        daemon_running: false,
        ..status("ok")
    })));
    assert_eq!(c.state(), &TrayState::NotRunning);
    assert_eq!(effects.last(), Some(&Effect::ShowMenu));
    let redraw = effects.iter().position(|e| e == &Effect::Redraw);
    assert!(redraw.is_some_and(|i| i < effects.len() - 1), "{effects:?}");
    // Shown once: the wait ending and the next read open nothing.
    assert_eq!(c.on(Event::MenuWaitOver), vec![]);
    assert_eq!(menus(&read(&mut c, "ok")), 0);
}

#[test]
fn menu_opens_after_a_failed_status_too() {
    let mut c = controller_in("ok");
    c.on(Event::MenuOpening);
    let effects = c.on(Event::StatusRead(None));
    assert_eq!(c.state(), &TrayState::Unknown);
    assert_eq!(effects.last(), Some(&Effect::ShowMenu));
}

/// (2) A read slower than the wait: the menu opens with the last known
/// state, and the late read only updates the state and the icon.
#[test]
fn slow_status_opens_the_menu_with_the_last_state() {
    let mut c = controller_in("ok");
    c.on(Event::MenuOpening);
    assert_eq!(c.on(Event::MenuWaitOver), vec![Effect::ShowMenu]);
    assert!(matches!(c.state(), TrayState::Working { .. }));
    let late = c.on(Event::StatusRead(Some(Status {
        daemon_running: false,
        ..status("ok")
    })));
    assert_eq!(menus(&late), 0);
    assert!(late.contains(&Effect::Redraw));
    assert_eq!(c.state(), &TrayState::NotRunning);
}

#[test]
fn a_second_menu_opening_while_waiting_shows_one_menu() {
    let mut c = controller_in("ok");
    c.on(Event::MenuOpening);
    assert_eq!(c.on(Event::MenuOpening), vec![Effect::ReadStatus]);
    assert_eq!(menus(&read(&mut c, "ok")), 1);
    assert_eq!(c.on(Event::MenuWaitOver), vec![]);
}

/// (3) A dialog queued while the menu waits drops the menu: it is never
/// shown after the dialog.
#[test]
fn a_dialog_while_waiting_drops_the_menu() {
    // A notification click that asks for the pairing code.
    let mut c = controller_in("revoked");
    c.on(Event::MenuOpening);
    let effects = c.on(Event::NotificationClicked);
    assert!(effects.contains(&Effect::AskPairCode));
    assert_eq!(menus(&read(&mut c, "revoked")), 0);
    assert_eq!(c.on(Event::MenuWaitOver), vec![]);

    // An error dialog.
    let mut c = controller_in("ok");
    c.on(Event::MenuOpening);
    let effects = c.on(Event::ActionDone {
        action: Action::SignOut,
        ok: false,
        message: None,
        timed_out: false,
    });
    assert!(effects
        .iter()
        .any(|e| matches!(e, Effect::ShowError { .. })));
    assert_eq!(menus(&effects), 0);
    assert_eq!(menus(&read(&mut c, "ok")), 0);
    assert_eq!(c.on(Event::MenuWaitOver), vec![]);

    // A double click that starts the state's fix.
    let mut c = controller_in("none");
    c.on(Event::MenuOpening);
    assert_eq!(
        c.on(Event::DefaultClicked),
        vec![Effect::Run(Action::SignIn)]
    );
    assert_eq!(menus(&read(&mut c, "none")), 0);
}

/// (4) A menu never opens unasked.
#[test]
fn no_menu_without_a_click() {
    let mut c = controller_in("ok");
    assert_eq!(c.on(Event::MenuWaitOver), vec![]);
    assert_eq!(menus(&read(&mut c, "ok")), 0);
    assert_eq!(menus(&c.on(Event::StatusRead(None))), 0);
    assert_eq!(menus(&c.on(Event::ChangeSignal)), 0);
    assert_eq!(menus(&c.on(Event::DaemonSeen(DaemonSeen::Running))), 0);
}

#[test]
fn second_click_while_busy_is_ignored() {
    let mut c = controller_in("none");
    assert_eq!(
        c.on(Event::Clicked(Action::SignIn)),
        vec![Effect::Run(Action::SignIn)]
    );
    assert_eq!(c.busy(), Busy::SigningIn);
    assert_eq!(c.on(Event::Clicked(Action::SignIn)), vec![]);
    assert_eq!(c.on(Event::Clicked(Action::Restart)), vec![]);
    assert_eq!(c.on(Event::DefaultClicked), vec![]);
    assert_eq!(c.on(Event::NotificationClicked), vec![]);
    assert_eq!(c.busy(), Busy::SigningIn);
}

#[test]
fn restart_needs_no_confirmation() {
    let mut c = controller_in("ok");
    assert_eq!(
        c.on(Event::Clicked(Action::Restart)),
        vec![Effect::Run(Action::Restart)]
    );
    assert_eq!(c.busy(), Busy::Restarting);
}

#[test]
fn run_check_reads_doctor_and_shows_the_result() {
    let mut c = controller_in("ok");
    assert_eq!(
        c.on(Event::Clicked(Action::RunCheck)),
        vec![Effect::RunDoctor]
    );
    assert_eq!(c.busy(), Busy::Checking);
    let doctor = Doctor {
        runner_version: "2.9.1".to_string(),
        registry: Some(REGISTRY.to_string()),
        checks: vec![Check {
            id: "signed_in".to_string(),
            status: "fail".to_string(),
            detail: "Not signed in".to_string(),
        }],
    };
    let effects = c.on(Event::DoctorRead(Some(doctor.clone())));
    assert_eq!(c.busy(), Busy::No);
    assert!(effects.contains(&Effect::ShowCheck {
        text: check_dialog_text(&doctor),
        support: support_text(&doctor),
    }));
    assert!(effects.contains(&Effect::ReadStatus));
}

#[test]
fn failed_check_offers_try_again() {
    let mut c = controller_in("ok");
    c.on(Event::Clicked(Action::RunCheck));
    let effects = c.on(Event::DoctorRead(None));
    assert_eq!(c.busy(), Busy::No);
    assert!(effects.contains(&Effect::ShowError {
        text: copy::CHECK_FAILED.to_string(),
        retry: Some(Action::RunCheck),
    }));
}

#[test]
fn pair_code_is_trimmed_and_empty_is_refused() {
    let mut c = controller_in("revoked");
    c.on(Event::Clicked(Action::PairAgain));
    assert_eq!(c.busy(), Busy::Pairing);
    assert_eq!(
        c.on(Event::PairCodeEntered(Some(" AB12 \r\n".to_string()))),
        vec![Effect::RunPair {
            code: "AB12".to_string()
        }]
    );
    assert_eq!(c.busy(), Busy::Pairing);

    let refused: Vec<Option<String>> = vec![Some(String::new()), Some("   ".to_string()), None];
    for code in refused {
        let mut c = controller_in("revoked");
        c.on(Event::Clicked(Action::PairAgain));
        let effects = c.on(Event::PairCodeEntered(code.clone()));
        assert!(!has_run_pair(&effects), "{code:?} started a pair");
        assert_eq!(c.busy(), Busy::No, "{code:?} left the tray busy");
    }
}

#[test]
fn pair_code_without_a_pair_click_is_ignored() {
    let mut c = controller_in("revoked");
    let effects = c.on(Event::PairCodeEntered(Some("AB12".to_string())));
    assert!(!has_run_pair(&effects));
}

#[test]
fn pair_opens_the_pairing_page() {
    for registry in ["https://dev.scenery.dev", "https://dev.scenery.dev/"] {
        let mut c = Controller::new(true);
        c.on(Event::StatusRead(Some(status_with(
            "revoked",
            Some(registry),
        ))));
        assert_eq!(
            c.on(Event::Clicked(Action::PairAgain)),
            vec![
                Effect::OpenUrl("https://dev.scenery.dev/portal/devices?pair=1".to_string()),
                Effect::AskPairCode,
            ]
        );
    }
}

#[test]
fn pair_without_a_registry_still_asks_for_the_code() {
    let mut c = Controller::new(true);
    c.on(Event::StatusRead(Some(status_with("revoked", None))));
    assert_eq!(
        c.on(Event::Clicked(Action::PairAgain)),
        vec![Effect::AskPairCode]
    );
}

#[test]
fn open_portal_uses_the_registry() {
    for registry in ["https://dev.scenery.dev", "https://dev.scenery.dev/"] {
        let mut c = Controller::new(true);
        c.on(Event::StatusRead(Some(status_with("ok", Some(registry)))));
        assert_eq!(
            c.on(Event::Clicked(Action::OpenPortal)),
            vec![Effect::OpenUrl(
                "https://dev.scenery.dev/portal".to_string()
            )]
        );
        assert_eq!(c.busy(), Busy::No);
    }
    let mut c = Controller::new(true);
    c.on(Event::StatusRead(Some(status_with("ok", None))));
    assert_eq!(c.on(Event::Clicked(Action::OpenPortal)), vec![]);
}

#[test]
fn registry_survives_a_failed_read() {
    let mut c = controller_in("ok");
    c.on(Event::StatusRead(None));
    assert_eq!(c.registry(), Some(REGISTRY));
}

#[test]
fn signed_out_notifies_once_until_working_again() {
    let mut c = controller_in("ok");
    assert_eq!(
        notifications(&read(&mut c, "ended")),
        vec![copy::STATUS_SIGNED_OUT.to_string()]
    );
    assert_eq!(notifications(&read(&mut c, "ended")), Vec::<String>::new());
    assert_eq!(
        notifications(&read(&mut c, "missing")),
        Vec::<String>::new()
    );
    assert_eq!(notifications(&read(&mut c, "ok")), Vec::<String>::new());
    assert_eq!(
        notifications(&read(&mut c, "ended")),
        vec![copy::STATUS_SIGNED_OUT.to_string()]
    );
}

#[test]
fn revoked_notifies_from_working() {
    let mut c = controller_in("ok");
    assert_eq!(
        notifications(&read(&mut c, "revoked")),
        vec![copy::STATUS_REVOKED.to_string()]
    );
    assert_eq!(
        notifications(&read(&mut c, "revoked")),
        Vec::<String>::new()
    );
}

#[test]
fn signed_out_without_working_first_does_not_notify() {
    let mut c = Controller::new(true);
    assert_eq!(notifications(&read(&mut c, "ended")), Vec::<String>::new());
}

#[test]
fn first_run_notifies_once() {
    let mut c = Controller::new(false);
    c.on(Event::Started);
    let effects = read(&mut c, "none");
    assert_eq!(
        notifications(&effects),
        vec![copy::NOTIFY_INSTALLED.to_string()]
    );
    assert!(effects.contains(&Effect::RememberFirstRunShown));
    let again = read(&mut c, "none");
    assert_eq!(notifications(&again), Vec::<String>::new());
    assert!(!again.contains(&Effect::RememberFirstRunShown));

    let mut shown = Controller::new(true);
    let effects = read(&mut shown, "none");
    assert_eq!(notifications(&effects), Vec::<String>::new());
    assert!(!effects.contains(&Effect::RememberFirstRunShown));
}

#[test]
fn first_run_waits_for_a_real_status() {
    let mut c = Controller::new(false);
    let effects = c.on(Event::StatusRead(None));
    assert!(!effects.contains(&Effect::RememberFirstRunShown));
    let effects = read(&mut c, "none");
    assert_eq!(
        notifications(&effects),
        vec![copy::NOTIFY_INSTALLED.to_string()]
    );
}

#[test]
fn first_run_is_spent_once_signed_in() {
    let mut c = Controller::new(false);
    let effects = read(&mut c, "ok");
    assert_eq!(notifications(&effects), Vec::<String>::new());
    assert!(effects.contains(&Effect::RememberFirstRunShown));
    c.on(Event::Clicked(Action::SignOut));
    c.on(Event::SignOutConfirmed(true));
    c.on(Event::ActionDone {
        action: Action::SignOut,
        ok: true,
        message: None,
        timed_out: false,
    });
    assert_eq!(notifications(&read(&mut c, "none")), Vec::<String>::new());
}

/// A tray added to a PC that was signed in before: its first status is
/// Signed out or Revoked. That spends the notice too, so a later sign-out
/// never says "Scenery is installed".
#[test]
fn first_run_is_spent_by_signed_out_and_revoked() {
    for first in ["ended", "revoked"] {
        let mut c = Controller::new(false);
        let effects = read(&mut c, first);
        assert_eq!(notifications(&effects), Vec::<String>::new(), "{first}");
        assert!(effects.contains(&Effect::RememberFirstRunShown), "{first}");
        assert_eq!(
            notifications(&read(&mut c, "none")),
            Vec::<String>::new(),
            "{first}"
        );
    }
}

#[test]
fn first_run_waits_while_not_running() {
    let mut c = Controller::new(false);
    let effects = c.on(Event::StatusRead(Some(Status {
        daemon_running: false,
        ..status("none")
    })));
    assert!(!effects.contains(&Effect::RememberFirstRunShown));
    assert_eq!(
        notifications(&read(&mut c, "none")),
        vec![copy::NOTIFY_INSTALLED.to_string()]
    );
}

#[test]
fn first_run_notification_click_starts_sign_in() {
    let mut c = Controller::new(false);
    read(&mut c, "none");
    assert_eq!(
        c.on(Event::NotificationClicked),
        vec![Effect::Run(Action::SignIn)]
    );
}

#[test]
fn not_running_does_not_notify_unless_gave_up() {
    let mut c = controller_in("ok");
    let effects = c.on(Event::DaemonSeen(DaemonSeen::Restarting));
    assert_eq!(c.state(), &TrayState::NotRunning);
    assert_eq!(notifications(&effects), Vec::<String>::new());
    let mut c = controller_in("ok");
    let effects = c.on(Event::StatusRead(Some(Status {
        daemon_running: false,
        ..status("ok")
    })));
    assert_eq!(c.state(), &TrayState::NotRunning);
    assert_eq!(notifications(&effects), Vec::<String>::new());

    let mut c = controller_in("ok");
    c.on(Event::DaemonSeen(DaemonSeen::Restarting));
    let effects = c.on(Event::DaemonSeen(DaemonSeen::GaveUp));
    assert_eq!(
        notifications(&effects),
        vec![copy::STATUS_NOT_RUNNING.to_string()]
    );
    let again = c.on(Event::DaemonSeen(DaemonSeen::GaveUp));
    assert_eq!(notifications(&again), Vec::<String>::new());
    c.on(Event::DaemonSeen(DaemonSeen::Running));
    let later = c.on(Event::DaemonSeen(DaemonSeen::GaveUp));
    assert_eq!(
        notifications(&later),
        vec![copy::STATUS_NOT_RUNNING.to_string()]
    );
}

#[test]
fn gave_up_notification_click_restarts() {
    let mut c = controller_in("ok");
    c.on(Event::DaemonSeen(DaemonSeen::GaveUp));
    assert_eq!(
        c.on(Event::NotificationClicked),
        vec![Effect::Run(Action::Restart)]
    );
}

#[test]
fn sign_out_needs_confirmation() {
    let mut c = controller_in("ok");
    assert_eq!(
        c.on(Event::Clicked(Action::SignOut)),
        vec![Effect::ConfirmSignOut]
    );
    assert_eq!(c.busy(), Busy::SigningOut);
    assert_eq!(c.on(Event::SignOutConfirmed(false)), vec![]);
    assert_eq!(c.busy(), Busy::No);

    c.on(Event::Clicked(Action::SignOut));
    assert_eq!(
        c.on(Event::SignOutConfirmed(true)),
        vec![Effect::Run(Action::SignOut)]
    );
    assert_eq!(c.busy(), Busy::SigningOut);
}

#[test]
fn confirmation_without_a_sign_out_click_runs_nothing() {
    let mut c = controller_in("ok");
    assert_eq!(c.on(Event::SignOutConfirmed(true)), vec![]);
}

#[test]
fn failed_sign_in_offers_try_again() {
    let mut c = controller_in("none");
    c.on(Event::Clicked(Action::SignIn));
    let effects = c.on(Event::ActionDone {
        action: Action::SignIn,
        ok: false,
        message: Some("the browser sign-in timed out".to_string()),
        timed_out: false,
    });
    assert_eq!(
        effects,
        vec![
            Effect::ReadStatus,
            Effect::ShowError {
                text: "the browser sign-in timed out".to_string(),
                retry: Some(Action::SignIn),
            },
        ]
    );
    assert_eq!(c.busy(), Busy::No);
}

/// A sign-in or pairing the runner gave up on in time has its own words:
/// it took too long, try again (not "run a check").
#[test]
fn timeout_has_its_own_words() {
    let cases = [
        (Action::SignIn, copy::SIGN_IN_TOO_LONG),
        (Action::PairAgain, copy::PAIR_TOO_LONG),
    ];
    for (action, words) in cases {
        let mut c = controller_in("none");
        let effects = c.on(Event::ActionDone {
            action,
            ok: false,
            message: Some("auth/wait_for_callback failed".to_string()),
            timed_out: true,
        });
        assert!(
            effects.contains(&Effect::ShowError {
                text: words.to_string(),
                retry: Some(action),
            }),
            "{action:?}: {effects:?}"
        );
        assert_eq!(c.busy(), Busy::No);
    }
    let mut c = controller_in("ok");
    let effects = c.on(Event::ActionDone {
        action: Action::Restart,
        ok: false,
        message: None,
        timed_out: true,
    });
    assert!(effects.contains(&Effect::ShowError {
        text: copy::ACTION_FAILED.to_string(),
        retry: None,
    }));
}

/// The supervisor gave up, the user restarted, and the supervisor then
/// reports the daemon running: the tray leaves Not running.
#[test]
fn restart_after_give_up_returns_to_working() {
    let mut c = controller_in("ok");
    c.on(Event::DaemonSeen(DaemonSeen::GaveUp));
    assert_eq!(c.state(), &TrayState::NotRunning);
    c.on(Event::Clicked(Action::Restart));
    c.on(Event::ActionDone {
        action: Action::Restart,
        ok: true,
        message: None,
        timed_out: false,
    });
    read(&mut c, "ok");
    assert_eq!(c.state(), &TrayState::NotRunning);
    let effects = c.on(Event::DaemonSeen(DaemonSeen::Running));
    assert!(effects.contains(&Effect::ReadStatus));
    assert!(matches!(c.state(), TrayState::Working { .. }));
}

#[test]
fn failure_retry_is_only_for_sign_in_and_pair() {
    let cases = [
        (Action::SignIn, Some(Action::SignIn)),
        (Action::PairAgain, Some(Action::PairAgain)),
        (Action::Restart, None),
        (Action::SignOut, None),
    ];
    for (action, retry) in cases {
        let mut c = controller_in("ok");
        let effects = c.on(Event::ActionDone {
            action,
            ok: false,
            message: None,
            timed_out: false,
        });
        assert!(
            effects.contains(&Effect::ShowError {
                text: copy::ACTION_FAILED.to_string(),
                retry,
            }),
            "{action:?}: {effects:?}"
        );
    }
}

#[test]
fn success_notifies_with_the_action_words() {
    let cases = [
        (Action::SignIn, vec![copy::NOTIFY_SIGNED_IN.to_string()]),
        (Action::PairAgain, vec![copy::NOTIFY_SIGNED_IN.to_string()]),
        (Action::Restart, vec![copy::NOTIFY_RESTARTED.to_string()]),
        (Action::SignOut, Vec::new()),
    ];
    for (action, expected) in cases {
        let mut c = controller_in("ok");
        let effects = c.on(Event::ActionDone {
            action,
            ok: true,
            message: None,
            timed_out: false,
        });
        assert_eq!(notifications(&effects), expected, "{action:?}");
    }
}

#[test]
fn action_done_rereads_status() {
    let mut c = controller_in("ok");
    c.on(Event::Clicked(Action::Restart));
    let effects = c.on(Event::ActionDone {
        action: Action::Restart,
        ok: true,
        message: None,
        timed_out: false,
    });
    assert_eq!(effects.first(), Some(&Effect::ReadStatus));
}

/// The menu shows no busy text when the busy action has no item in the
/// current state's menu, yet it disables every item. So busy must end with
/// the action, whatever the state has become meanwhile.
#[test]
fn busy_clears_when_the_action_ends_whatever_the_state() {
    let mut c = controller_in("none");
    c.on(Event::Clicked(Action::SignIn));
    read(&mut c, "ok");
    c.on(Event::ActionDone {
        action: Action::SignIn,
        ok: true,
        message: None,
        timed_out: false,
    });
    assert_eq!(c.busy(), Busy::No);

    let mut c = controller_in("ok");
    c.on(Event::Clicked(Action::RunCheck));
    c.on(Event::DaemonSeen(DaemonSeen::GaveUp));
    c.on(Event::DoctorRead(None));
    assert_eq!(c.busy(), Busy::No);

    let mut c = controller_in("revoked");
    c.on(Event::Clicked(Action::PairAgain));
    read(&mut c, "ok");
    c.on(Event::PairCodeEntered(None));
    assert_eq!(c.busy(), Busy::No);

    let mut c = controller_in("ok");
    c.on(Event::Clicked(Action::SignOut));
    read(&mut c, "ended");
    c.on(Event::SignOutConfirmed(false));
    assert_eq!(c.busy(), Busy::No);
}

#[test]
fn default_click_runs_the_state_fix() {
    let mut c = controller_in("none");
    assert_eq!(
        c.on(Event::DefaultClicked),
        vec![Effect::Run(Action::SignIn)]
    );
    let mut c = controller_in("ended");
    assert_eq!(
        c.on(Event::DefaultClicked),
        vec![Effect::Run(Action::SignIn)]
    );
    let mut c = controller_in("revoked");
    assert_eq!(
        c.on(Event::DefaultClicked),
        vec![
            Effect::OpenUrl("https://dev.scenery.dev/portal/devices?pair=1".to_string()),
            Effect::AskPairCode,
        ]
    );
    let mut c = controller_in("ok");
    assert_eq!(c.on(Event::DefaultClicked), vec![]);
    assert_eq!(c.busy(), Busy::No);
}

#[test]
fn status_read_redraws() {
    let mut c = Controller::new(true);
    let effects = read(&mut c, "ok");
    assert!(effects.contains(&Effect::Redraw));
    assert_eq!(
        c.state(),
        &TrayState::Working {
            user: Some("ada@example.com".to_string())
        }
    );
}

#[test]
fn pair_code_pasted_with_quotes_is_trimmed() {
    for pasted in ["\"AB12\"", " 'AB12' ", "\u{201C}AB12\u{201D}\n"] {
        let mut c = controller_in("revoked");
        c.on(Event::Clicked(Action::PairAgain));
        assert_eq!(
            c.on(Event::PairCodeEntered(Some(pasted.to_string()))),
            vec![Effect::RunPair {
                code: "AB12".to_string()
            }],
            "{pasted:?}"
        );
    }
}

#[test]
fn debug_never_prints_the_pair_code() {
    let event = Event::PairCodeEntered(Some("SECRET-CODE".to_string()));
    let effect = Effect::RunPair {
        code: "SECRET-CODE".to_string(),
    };
    let shown = format!("{event:?} {effect:?} {:#?} {:#?}", event, effect);
    assert!(!shown.contains("SECRET"), "{shown}");
    assert!(shown.contains("<redacted>"));
    assert_eq!(
        format!("{:?}", Event::PairCodeEntered(None)),
        "PairCodeEntered(None)"
    );
}
