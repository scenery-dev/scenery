#![allow(clippy::unwrap_used)]

use super::*;
use crate::copy;
use std::path::PathBuf;

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../apps/macos/Fixtures/runner")
}

fn status(sign_in: &str, daemon_running: bool) -> Status {
    Status {
        presence: "full_runner".to_string(),
        signed_in: sign_in == "ok" || sign_in == "locked",
        sign_in: sign_in.to_string(),
        user: Some("ada@example.com".to_string()),
        registry: Some("https://dev.scenery.dev".to_string()),
        daemon_running,
    }
}

fn working() -> TrayState {
    TrayState::Working {
        user: Some("ada@example.com".to_string()),
    }
}

#[test]
fn state_of_follows_the_rules() {
    let cases: Vec<(Option<Status>, DaemonSeen, TrayState)> = vec![
        (None, DaemonSeen::Running, TrayState::Unknown),
        (
            Some(status("ok", true)),
            DaemonSeen::Restarting,
            TrayState::NotRunning,
        ),
        (
            Some(status("ok", true)),
            DaemonSeen::GaveUp,
            TrayState::NotRunning,
        ),
        (
            Some(status("ok", false)),
            DaemonSeen::NotSupervised,
            TrayState::NotRunning,
        ),
        (
            Some(status("revoked", true)),
            DaemonSeen::Running,
            TrayState::Revoked,
        ),
        (
            Some(status("ended", true)),
            DaemonSeen::Running,
            TrayState::SignedOut,
        ),
        (
            Some(status("unreadable", true)),
            DaemonSeen::Running,
            TrayState::SignedOut,
        ),
        (
            Some(status("missing", true)),
            DaemonSeen::Running,
            TrayState::SignedOut,
        ),
        (
            Some(status("none", true)),
            DaemonSeen::Running,
            TrayState::NotSignedIn,
        ),
        (Some(status("ok", true)), DaemonSeen::Running, working()),
        (
            Some(status("ok", true)),
            DaemonSeen::NotSupervised,
            working(),
        ),
        (Some(status("locked", true)), DaemonSeen::Running, working()),
        (
            Some(status("something-new", true)),
            DaemonSeen::Running,
            TrayState::Unknown,
        ),
    ];
    for (input, daemon, expected) in cases {
        let got = state_of(input.as_ref(), daemon.clone());
        assert_eq!(got, expected, "status {input:?}, daemon {daemon:?}");
    }
}

#[test]
fn not_running_outranks_sign_in() {
    for sign_in in ["none", "ended", "revoked", "ok", "locked", "unreadable"] {
        let s = status(sign_in, false);
        assert_eq!(
            state_of(Some(&s), DaemonSeen::GaveUp),
            TrayState::NotRunning,
            "{sign_in}"
        );
        assert_eq!(
            state_of(Some(&s), DaemonSeen::NotSupervised),
            TrayState::NotRunning,
            "{sign_in}"
        );
    }
}

#[test]
fn locked_counts_as_working() {
    let s = status("locked", true);
    assert_eq!(state_of(Some(&s), DaemonSeen::Running), working());
    assert!(!needs_attention(&working()));
}

#[test]
fn unknown_sign_in_value_is_unknown() {
    let s = status("", true);
    assert_eq!(state_of(Some(&s), DaemonSeen::Running), TrayState::Unknown);
    let s = status("OK", true);
    assert_eq!(state_of(Some(&s), DaemonSeen::Running), TrayState::Unknown);
}

#[test]
fn fixtures_parse() {
    let dir = fixtures_dir();
    let mut seen = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if !(name.starts_with("status-") && name.ends_with(".json")) {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let parsed: Status =
            serde_json::from_str(&text).unwrap_or_else(|e| panic!("{name} does not parse: {e}"));
        assert!(!parsed.sign_in.is_empty(), "{name}");
        seen += 1;
    }
    assert!(seen >= 9, "expected the status fixtures, found {seen}");

    let text = std::fs::read_to_string(dir.join("doctor-signed-in.json")).unwrap();
    let doctor: crate::support::Doctor = serde_json::from_str(&text).unwrap();
    assert_eq!(doctor.runner_version, "0.0.0-fixture");
    assert_eq!(doctor.checks.len(), 16);

    let text = std::fs::read_to_string(dir.join("status-user-agent-sign-in-revoked.json")).unwrap();
    let revoked: Status = serde_json::from_str(&text).unwrap();
    assert_eq!(
        state_of(Some(&revoked), DaemonSeen::Running),
        TrayState::Revoked
    );
    let text = std::fs::read_to_string(dir.join("status-user-agent-signed-in.json")).unwrap();
    let signed_in: Status = serde_json::from_str(&text).unwrap();
    assert_eq!(state_of(Some(&signed_in), DaemonSeen::Running), working());
}

fn texts(items: &[MenuItem]) -> Vec<String> {
    items.iter().map(|i| i.text.clone()).collect()
}

fn defaults(items: &[MenuItem]) -> Vec<String> {
    items
        .iter()
        .filter(|i| i.default)
        .map(|i| i.text.clone())
        .collect()
}

fn every_state() -> Vec<TrayState> {
    vec![
        working(),
        TrayState::Working { user: None },
        TrayState::NotSignedIn,
        TrayState::SignedOut,
        TrayState::Revoked,
        TrayState::NotRunning,
        TrayState::Unknown,
    ]
}

#[test]
fn menu_working_has_sign_out_and_no_default() {
    let items = menu_for(&working(), Busy::No);
    assert_eq!(
        texts(&items),
        vec![
            "Scenery is on. Signed in as ada@example.com.",
            copy::ITEM_OPEN_PORTAL,
            copy::ITEM_RUN_CHECK,
            copy::ITEM_RESTART,
            copy::ITEM_SIGN_OUT,
        ]
    );
    assert!(defaults(&items).is_empty());
    assert!(!items[0].enabled);
    assert_eq!(items[0].action, None);
    assert!(items[1].separator_before);
    assert!(items[4].separator_before);
    assert_eq!(items[4].action, Some(Action::SignOut));
    for item in &items[1..] {
        assert!(item.enabled, "{}", item.text);
    }
}

#[test]
fn menu_not_signed_in_defaults_to_sign_in() {
    let items = menu_for(&TrayState::NotSignedIn, Busy::No);
    assert_eq!(
        texts(&items),
        vec![
            copy::STATUS_NOT_SIGNED_IN,
            copy::ITEM_SIGN_IN,
            copy::ITEM_OPEN_PORTAL,
            copy::ITEM_RUN_CHECK,
            copy::ITEM_RESTART,
        ]
    );
    assert_eq!(defaults(&items), vec![copy::ITEM_SIGN_IN]);
    assert_eq!(items[1].action, Some(Action::SignIn));
    assert!(items[1].separator_before);

    let items = menu_for(&TrayState::SignedOut, Busy::No);
    assert_eq!(defaults(&items), vec![copy::ITEM_SIGN_IN_AGAIN]);
    assert_eq!(items[1].action, Some(Action::SignIn));

    let items = menu_for(&TrayState::NotRunning, Busy::No);
    assert_eq!(
        texts(&items),
        vec![
            copy::STATUS_NOT_RUNNING,
            copy::ITEM_RESTART,
            copy::ITEM_OPEN_PORTAL,
            copy::ITEM_RUN_CHECK,
        ]
    );
    assert_eq!(defaults(&items), vec![copy::ITEM_RESTART]);

    let items = menu_for(&TrayState::Unknown, Busy::No);
    assert!(defaults(&items).is_empty());
    let portal = items
        .iter()
        .find(|i| i.action == Some(Action::OpenPortal))
        .unwrap();
    assert!(!portal.enabled);
}

#[test]
fn menu_revoked_offers_pair_not_sign_in() {
    let items = menu_for(&TrayState::Revoked, Busy::No);
    assert_eq!(defaults(&items), vec![copy::ITEM_PAIR_AGAIN]);
    assert_eq!(items[1].action, Some(Action::PairAgain));
    assert!(!items.iter().any(|i| i.action == Some(Action::SignIn)));
    assert!(!items.iter().any(|i| i.action == Some(Action::SignOut)));
}

#[test]
fn menu_busy_disables_actions_and_shows_busy_text() {
    let cases = [
        (
            TrayState::NotSignedIn,
            Busy::SigningIn,
            Action::SignIn,
            copy::BUSY_SIGNING_IN,
        ),
        (
            TrayState::SignedOut,
            Busy::SigningIn,
            Action::SignIn,
            copy::BUSY_SIGNING_IN,
        ),
        (
            TrayState::Revoked,
            Busy::Pairing,
            Action::PairAgain,
            copy::BUSY_PAIRING,
        ),
        (
            TrayState::NotRunning,
            Busy::Restarting,
            Action::Restart,
            copy::BUSY_RESTARTING,
        ),
        (
            working(),
            Busy::Restarting,
            Action::Restart,
            copy::BUSY_RESTARTING,
        ),
        (
            working(),
            Busy::Checking,
            Action::RunCheck,
            copy::BUSY_CHECKING,
        ),
        (
            working(),
            Busy::SigningOut,
            Action::SignOut,
            copy::BUSY_SIGNING_OUT,
        ),
    ];
    for (state, busy, action, busy_text) in cases {
        let items = menu_for(&state, busy);
        let running = items.iter().find(|i| i.action == Some(action)).unwrap();
        assert_eq!(running.text, busy_text, "{state:?} {busy:?}");
        for item in &items {
            assert!(!item.enabled, "{state:?} {busy:?}: {} enabled", item.text);
        }
        let idle = menu_for(&state, Busy::No);
        assert_eq!(idle.len(), items.len());
    }
}

#[test]
fn menu_never_has_quit_or_uninstall() {
    let busies = [
        Busy::No,
        Busy::SigningIn,
        Busy::Pairing,
        Busy::Restarting,
        Busy::Checking,
        Busy::SigningOut,
    ];
    for state in every_state() {
        for busy in busies {
            for item in menu_for(&state, busy) {
                let lower = item.text.to_lowercase();
                assert!(!lower.contains("quit"), "{}", item.text);
                assert!(!lower.contains("exit"), "{}", item.text);
                assert!(!lower.contains("uninstall"), "{}", item.text);
                assert!(!lower.contains("log in"), "{}", item.text);
                assert!(!lower.contains("mac"), "{}", item.text);
            }
        }
    }
}

#[test]
fn needs_attention_is_every_state_but_working() {
    for state in every_state() {
        let working = matches!(state, TrayState::Working { .. });
        assert_eq!(needs_attention(&state), !working, "{state:?}");
    }
}

#[test]
fn tooltip_is_at_most_127_chars() {
    let long = TrayState::Working {
        user: Some("u".repeat(200)),
    };
    let tip = tooltip(&long);
    assert!(tip.chars().count() <= 127, "{}", tip.chars().count());
    assert!(tip.encode_utf16().count() <= 127);
    assert!(tip.starts_with("Scenery is on. Signed in as uuu"));

    let wide = TrayState::Working {
        user: Some("\u{1F600}".repeat(200)),
    };
    assert!(tooltip(&wide).encode_utf16().count() <= 127);

    for state in every_state() {
        let tip = tooltip(&state);
        assert_eq!(tip, copy::status_line(&state));
    }
    assert_eq!(
        tooltip(&TrayState::Working { user: None }),
        "Scenery is on."
    );
}
