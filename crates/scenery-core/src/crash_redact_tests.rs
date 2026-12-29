#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

fn r(s: &str) -> String {
    let ctx = MaskContext {
        homes: vec!["/Users/alice".into()],
        user_names: vec!["alice".into()],
        ..Default::default()
    };
    redact(s, &ctx)
}

#[test]
fn home_and_other_users_paths_collapse() {
    let out = r("a /Users/alice/x.rs b /Users/bob/y.rs c /home/carol/z d C:\\Users\\dave\\w.rs");
    for name in ["alice", "bob", "carol", "dave"] {
        assert!(!out.contains(name), "{out}");
    }
    assert!(out.contains("~/x.rs") && out.contains("~/y.rs") && out.contains("~/z"));
    // A Windows host writes the masked path with '/' like the upload does.
    let want = if cfg!(windows) { "~/w.rs" } else { "~\\w.rs" };
    assert!(out.contains(want), "{out}");
}

#[test]
fn known_prefixes_masked() {
    let out = r("scn_pat_abc123 ghp_abcdef sk-live-1 AKIA1234");
    assert_eq!(out.matches(REDACTED).count(), 4, "{out}");
}

#[test]
fn newline_separated_text_is_masked() {
    let out = r("line one\nscn_pat_abc123\nnext eyJhbGciOi.payload.sig\nend");
    assert!(
        !out.contains("scn_pat_abc123") && !out.contains("eyJhbGciOi"),
        "{out}"
    );
    assert!(out.contains("line one") && out.contains("end"));
}

#[test]
fn key_equals_value_is_masked() {
    let out = r("failed token=eyJabc.def.ghi and password=hunter2 ok");
    assert!(!out.contains("eyJabc") && !out.contains("hunter2"), "{out}");
}

#[test]
fn quoted_json_is_masked() {
    let out = r(r#"body {"token":"sk-abc","name":"visible","api_key":"short"}"#);
    assert!(!out.contains("sk-abc") && !out.contains("short"), "{out}");
    assert!(out.contains("visible"));
}

#[test]
fn authorization_headers_are_masked() {
    let out = r("Authorization: Bearer abc\nauthorization: xyz\nProxy bearer qqq");
    for s in ["abc", "xyz", "qqq"] {
        assert!(!out.contains(s), "{out}");
    }
}

#[test]
fn url_query_and_userinfo_are_masked() {
    let out = r("GET https://user:pw@example.com/path?code=123&state=abc failed");
    assert!(
        !out.contains("pw") && !out.contains("code=123") && !out.contains("user:"),
        "{out}"
    );
    assert!(out.contains("example.com/path"));
}

#[test]
fn emails_are_masked() {
    let out = r("owner bob@example.com rejected");
    assert!(!out.contains("bob@"), "{out}");
}

#[test]
fn long_opaque_runs_masked_but_paths_survive() {
    let out = r("blob 0123456789abcdef0123456789abcdef and crates/scenery-core/src/state.rs");
    assert!(!out.contains("0123456789abcdef0123"), "{out}");
    assert!(out.contains("crates/scenery-core/src/state.rs"));
}

#[test]
fn backtrace_keeps_only_symbols() {
    let raw = "   0: scenery_core::state::open\n             at /Users/alice/code/state.rs:10:5\n   1: main\n             at ./x.rs:1\n";
    let out = backtrace_symbols(raw);
    assert!(out.contains("scenery_core::state::open") && out.contains("1: main"));
    assert!(!out.contains("alice") && !out.contains("at "));
}

use crate::mask_context::MaskContext;

// Windows: a Windows host always uses the Windows rules (names as words, '/' paths); this pins the Unix ones (design section 7).
#[cfg(unix)]
#[test]
fn unix_redact_is_byte_identical_to_the_old_rules() {
    // Generated on macOS from redact(text, home, user) before the mask
    // context existed; the recorded outputs pin that behaviour.
    let table: serde_json::Value =
        serde_json::from_str(include_str!("crash_redact_vectors.json")).unwrap();
    let rows = table.as_array().unwrap();
    assert_eq!(rows.len(), 12);
    for row in rows {
        let ctx = MaskContext {
            homes: vec![row["home"].as_str().unwrap().into()],
            user_names: vec![row["user"].as_str().unwrap().into()],
            ..Default::default()
        };
        let text = row["text"].as_str().unwrap();
        assert_eq!(redact(text, &ctx), row["out"].as_str().unwrap(), "{text}");
    }
}

#[test]
fn windows_crash_text_is_masked() {
    let win_ctx = MaskContext {
        homes: vec![r"C:\Users\Alice Smith".into(), r"C:\Users\ALICES~1".into()],
        user_names: vec!["alice".into(), "Alice Smith".into()],
        host_names: vec!["DESKTOP-7Q2".into()],
    };
    assert_eq!(
        redact(
            r"panic at C:\Users\Alice Smith\x.rs on DESKTOP-7Q2",
            &win_ctx
        ),
        "panic at ~/x.rs on <host>"
    );
}

/// Redacting text again leaves it as it is: a `[REDACTED]` after a secret
/// key is not wrapped a second time (queued Windows crash records are
/// redacted again at upload).
#[test]
fn redact_is_idempotent() {
    let win_ctx = MaskContext {
        homes: vec![r"C:\Users\Alice Smith".into()],
        user_names: vec!["alice".into(), "Alice Smith".into()],
        host_names: vec!["DESKTOP-7Q2".into()],
    };
    let unix_ctx = MaskContext {
        homes: vec!["/Users/alice".into()],
        user_names: vec!["alice".into()],
        ..Default::default()
    };
    let text = "password=hunter2 token: abc Authorization: Bearer xyz \
                https://u:p@h/x?q=1 scn_pat_abc123 api_key=[REDACTED]";
    for ctx in [&win_ctx, &unix_ctx] {
        let once = redact(text, ctx);
        assert!(!once.contains("[[REDACTED]]"), "{once}");
        assert_eq!(redact(&once, ctx), once);
    }
}
