#![allow(clippy::unwrap_used)]
use super::*;
use std::path::PathBuf;

fn leaks(s: &str) -> bool {
    [
        "/Users/alice",
        "/home/alice",
        "\\Users\\alice",
        "Users/alice",
    ]
    .iter()
    .any(|p| s.contains(p))
}

#[test]
fn masks_home_and_foreign_user_paths() {
    let home = PathBuf::from("/Users/alice");
    assert_eq!(
        mask_user_paths_in("/Users/alice/.agents/skills/pdf", Some(&home)),
        "~/.agents/skills/pdf"
    );
    assert_eq!(
        mask_user_paths_in("/home/alice/x and /home/bob/y", None),
        "~/x and ~/y"
    );
    // A Windows-shaped path goes up written with '/' (Files plan, design
    // section 7); it was "~\\x" before the mask context.
    assert_eq!(mask_user_paths_in("C:\\Users\\alice\\x", None), "~/x");
    assert_eq!(mask_user_paths_in("/tmp/skill", Some(&home)), "/tmp/skill");
}

#[test]
fn sibling_home_is_not_a_prefix_match() {
    let home = PathBuf::from("/data/al");
    assert_eq!(
        mask_user_paths_in("/data/alice/x", Some(&home)),
        "/data/alice/x"
    );
    assert_eq!(mask_user_paths_in("/data/al/x", Some(&home)), "~/x");
}

#[test]
fn json_strings_are_masked_deeply() {
    let home = PathBuf::from("/Users/alice");
    let mut v = serde_json::json!({
        "config_path": "/Users/alice/.cursor/mcp.json",
        "nested": [{"p": "/home/alice/.claude.json"}, 3, null],
    });
    mask_json_in(&mut v, Some(&home));
    let text = v.to_string();
    assert!(!leaks(&text), "{text}");
    assert!(text.contains("~/.cursor/mcp.json"));
}

// Windows: masking a home path joined with '/' yields a mixed-separator path, so the '~/' form is not produced (Files plan).
#[cfg(unix)]
#[test]
fn audit_batch_payloads_are_masked_before_upload() {
    use crate::registry::{mask_audit_batch, AuditEventPayload};
    let home = dirs::home_dir().unwrap();
    let cfg = home.join(".cursor/mcp.json").to_string_lossy().to_string();
    let events = vec![AuditEventPayload {
        event_type: "unmanaged_server_detected".into(),
        payload: serde_json::json!({
            "server_name": "x",
            "config_path": cfg,
            "other": "/Users/alice/.claude.json",
        }),
        created_at: 1,
    }];
    let wire = serde_json::to_string(&mask_audit_batch(&events)).unwrap();
    assert!(!wire.contains(home.to_string_lossy().as_ref()), "{wire}");
    assert!(!leaks(&wire), "{wire}");
    assert!(wire.contains("~/.cursor/mcp.json"));
}

use crate::mask_context::MaskContext;
use serde_json::json;
use std::path::Path;

fn win_ctx() -> MaskContext {
    MaskContext {
        homes: vec![r"C:\Users\Alice Smith".into(), r"C:\Users\ALICES~1".into()],
        user_names: vec!["alice".into(), "Alice Smith".into()],
        host_names: vec!["DESKTOP-7Q2".into()],
    }
}

#[test]
fn windows_home_with_a_space_is_masked_whole() {
    assert_eq!(
        mask_paths_with(
            r"open C:\Users\Alice Smith\.claude\skills\x failed",
            &win_ctx()
        ),
        "open ~/.claude/skills/x failed"
    );
}

#[test]
fn windows_home_in_any_case_and_prefix() {
    for s in [
        r"c:\users\alice smith\x",
        r"\\?\C:\Users\Alice Smith\x",
        "C:/Users/Alice Smith/x",
        r"C:\Users\ALICES~1\x",
    ] {
        assert_eq!(mask_paths_with(s, &win_ctx()), "~/x", "{s}");
    }
}

#[test]
fn other_drive_users_folder_is_masked() {
    assert_eq!(
        mask_paths_with(r"D:\Users\bob\proj", &MaskContext::default()),
        "~/proj"
    );
}

#[test]
fn redirected_profile_is_masked_through_the_context() {
    let ctx = MaskContext {
        homes: vec![r"\\fs01\home$\alice".into(), r"D:\Profiles\alice".into()],
        ..Default::default()
    };
    assert_eq!(
        mask_paths_with(r"\\fs01\HOME$\alice\a and D:\profiles\Alice\b", &ctx),
        "~/a and ~/b"
    );
}

#[test]
fn sid_is_masked_in_paths_and_text() {
    assert_eq!(
        mask_paths_with(
            r"\\.\pipe\scenery-agent-S-1-5-21-111-222-333-1001",
            &win_ctx()
        ),
        r"\\.\pipe\scenery-agent-<sid>"
    );
}

#[test]
fn names_are_masked_only_in_free_text() {
    // Outside free text the computer name is masked only as a host (Plan 3
    // ruling, 2026-12-26); the account name only in free text.
    assert_eq!(
        mask_paths_with("alice-notes on DESKTOP-7Q2", &win_ctx()),
        "alice-notes on DESKTOP-7Q2"
    );
    assert_eq!(
        mask_free_text_with("failed for alice on DESKTOP-7Q2", &win_ctx()),
        "failed for ~ on <host>"
    );
    assert_eq!(
        mask_free_text_with("alice-notes", &win_ctx()),
        "alice-notes"
    ); // '-' joins the word
}

#[test]
fn json_masks_names_only_under_free_text_keys() {
    let mut v =
        json!({"name": "alice-notes", "path": r"C:\Users\alice\x", "error": "alice: denied"});
    mask_json_with(&mut v, &win_ctx());
    assert_eq!(
        v,
        json!({"name": "alice-notes", "path": "~/x", "error": "~: denied"})
    );
}

#[test]
fn public_users_folder_is_kept() {
    assert_eq!(
        mask_paths_with(r"C:\Users\Public\x", &MaskContext::default()),
        "C:/Users/Public/x"
    );
}

#[test]
fn unix_output_is_unchanged() {
    let ctx = MaskContext::for_home(Path::new("/Users/adam"));
    for i in [
        "/Users/adam/x y",
        "/home/bob/x",
        "/Users/Shared/x",
        "no path here",
    ] {
        assert_eq!(
            mask_paths_with(i, &ctx),
            mask_user_paths_in(i, Some(Path::new("/Users/adam")))
        );
    }
}

/// Outputs recorded on macOS from the masking as it was before the mask
/// context existed. They pin today's behaviour, not an ideal.
#[test]
fn unix_old_entry_points_are_byte_identical_to_the_recorded_outputs() {
    let table: serde_json::Value =
        serde_json::from_str(include_str!("path_mask_vectors.json")).unwrap();
    for row in table["paths"].as_array().unwrap() {
        let text = row["text"].as_str().unwrap();
        let home = row["home"].as_str().map(Path::new);
        // Windows: a Windows host stores a home in Windows form, so a Unix home row reads by the Windows home rule (Files plan).
        if cfg!(windows) && home.is_some() {
            continue;
        }
        let out = row["out"].as_str().unwrap();
        assert_eq!(mask_user_paths_in(text, home), out, "{text}");
        let ctx = home.map(MaskContext::for_home).unwrap_or_default();
        assert_eq!(mask_paths_with(text, &ctx), out, "{text}");
    }
    let mut j = json!({"error": "alice failed at /Users/alice/x", "nested": [{"message": "/home/bob/y"}], "name": "alice-notes"});
    mask_json_in(&mut j, Some(Path::new("/Users/alice")));
    assert_eq!(j, table["json"]);
    // A Unix context with a user name never masks it as a word.
    // Windows: a Windows host always masks the account name as a word in free text (Files plan).
    #[cfg(unix)]
    {
        let mut j = json!({"error": "alice failed at /Users/alice/x", "nested": [{"message": "/home/bob/y"}], "name": "alice-notes"});
        let ctx = MaskContext {
            homes: vec!["/Users/alice".into()],
            user_names: vec!["alice".into()],
            host_names: vec![],
        };
        mask_json_with(&mut j, &ctx);
        assert_eq!(j, table["json"]);
    }
}

#[test]
fn names_need_three_characters_and_longer_names_go_first() {
    let ctx = MaskContext {
        homes: vec![r"C:\Users\al".into()],
        user_names: vec![
            "al".into(),
            "bo".into(),
            "Alice".into(),
            "Alice Smith".into(),
        ],
        host_names: vec!["pc7".into(), "pc7.corp.example".into()],
    };
    assert_eq!(
        mask_free_text_with(
            "al met bo; ALICE SMITH and alice on PC7.corp.example and pc7",
            &ctx
        ),
        "al met bo; ~ and ~ on <host> and <host>"
    );
}

#[test]
fn windows_users_name_runs_to_the_separator_and_keeps_system_folders() {
    let ctx = MaskContext::default();
    assert_eq!(
        mask_paths_with("at C:\\Users\\Bob Jones\\x y", &ctx),
        "at ~/x y"
    );
    assert_eq!(mask_paths_with("\"c:/users/bob\"", &ctx), "\"~\"");
    assert_eq!(mask_paths_with(r"\\?\C:\Users\bob\x", &ctx), "~/x");
    for kept in ["Public", "Default", "Default User", "All Users", "public"] {
        assert_eq!(
            mask_paths_with(&format!(r"C:\Users\{kept}\a\b"), &ctx),
            format!("C:/Users/{kept}/a/b"),
            "{kept}"
        );
    }
    // A word that is not inside a path is never touched.
    assert_eq!(
        mask_paths_with("Users and Public", &ctx),
        "Users and Public"
    );
}

#[test]
fn windows_home_is_not_a_prefix_of_a_longer_name_and_handles_unc_verbatim() {
    let ctx = MaskContext {
        homes: vec![r"\\fs01\home$\alice".into(), r"D:\Profiles\al".into()],
        ..Default::default()
    };
    assert_eq!(
        mask_paths_with(r"D:\Profiles\alice\x and D:\Profiles\al\y", &ctx),
        r"D:\Profiles\alice\x and ~/y"
    );
    assert_eq!(
        mask_paths_with(r"\\?\UNC\fs01\home$\alice\a\b", &ctx),
        "~/a/b"
    );
}

#[test]
fn non_ascii_names_match_without_case() {
    let ctx = MaskContext {
        homes: vec![r"C:\Users\Jürgen".into(), r"E:\Data\Øyvind".into()],
        user_names: vec!["Jürgen".into()],
        ..Default::default()
    };
    assert_eq!(mask_paths_with(r"e:\data\øyvind\x", &ctx), "~/x");
    assert_eq!(mask_free_text_with("JÜRGEN: denied", &ctx), "~: denied");
}

// ---- Fix round 1 ----

/// The masking as it was before the mask context (commit 17ff484), kept
/// here as the reference every Unix-shaped input must still match.
mod old_rules {
    fn ends_component(next: Option<char>) -> bool {
        matches!(next, None | Some('/') | Some('\\'))
            || next.is_some_and(|c| !c.is_alphanumeric() && !matches!(c, '_' | '-' | '.'))
    }

    fn replace_home(text: &str, home: &str) -> String {
        if home.len() <= 1 || !text.contains(home) {
            return text.to_string();
        }
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(idx) = rest.find(home) {
            let after = &rest[idx + home.len()..];
            out.push_str(&rest[..idx]);
            if ends_component(after.chars().next()) {
                out.push('~');
            } else {
                out.push_str(home);
            }
            rest = after;
        }
        out.push_str(rest);
        out
    }

    fn collapse_user_paths(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while !rest.is_empty() {
            let hit = ["/Users/", "/home/", "\\Users\\", "/users/"]
                .iter()
                .filter_map(|m| rest.find(m).map(|i| (i, m.len())))
                .min();
            let Some((idx, mlen)) = hit else {
                out.push_str(rest);
                break;
            };
            let (before, after) = rest.split_at(idx);
            let before = match before.as_bytes() {
                [.., d, b':'] if d.is_ascii_alphabetic() => &before[..before.len() - 2],
                _ => before,
            };
            out.push_str(before);
            out.push('~');
            let tail = &after[mlen..];
            let end = tail
                .find(|c: char| {
                    matches!(c, '/' | '\\') || c.is_whitespace() || c == '"' || c == '\''
                })
                .unwrap_or(tail.len());
            rest = &tail[end..];
        }
        out
    }

    pub fn mask_user_paths_in(text: &str, home: Option<&str>) -> String {
        let once = match home {
            Some(h) => replace_home(text, h),
            None => text.to_string(),
        };
        collapse_user_paths(&once)
    }
}

#[test]
fn old_reference_matches_the_recorded_vectors() {
    let table: serde_json::Value =
        serde_json::from_str(include_str!("path_mask_vectors.json")).unwrap();
    for row in table["paths"].as_array().unwrap() {
        let text = row["text"].as_str().unwrap();
        assert_eq!(
            old_rules::mask_user_paths_in(text, row["home"].as_str()),
            row["out"].as_str().unwrap(),
            "{text}"
        );
    }
}

/// Unix-shaped text (no `\`, no single-letter `x:` token) goes through
/// exactly the old rules, through every entry point.
#[test]
fn unix_shaped_text_matches_the_old_rules_property() {
    let lead = [
        "",
        "PATH=",
        "file:",
        "key:",
        "url=https://h/",
        "\"",
        "'",
        "x ",
        "env HOME=",
        "a,",
    ];
    let paths = [
        "/Users/bob/bin",
        "/home/carol",
        "/usr/bin",
        "/Users/Shared/xy",
        "/users/eve",
        "~/.x",
        "/data/alice/yz",
        // A one-letter word or last path name right before `:/` reads as a
        // drive by the Windows rule (`x:/Users/...`), so the table has none.
        "/Users/alice xy",
        "/Users/alice",
        "//Users/dan/qr",
        "https://example.com/Users/bob?q=1",
        "/home/bob/.claude.json\"",
    ];
    let joins = [":", " ", ",", ";", "=", "\" \"", "\n", "", " and ", "' '"];
    let mut count = 0;
    for l in lead {
        for a in paths {
            for j in joins {
                for b in paths {
                    let text = format!("{l}{a}{j}{b}");
                    // Windows: a Windows host stores a home in Windows form, so only the no-home rows apply there (Files plan).
                    let homes: &[Option<&str>] = if cfg!(windows) {
                        &[None]
                    } else {
                        &[None, Some("/Users/alice"), Some("/home/carol")]
                    };
                    for &home in homes {
                        let want = old_rules::mask_user_paths_in(&text, home);
                        let home_path = home.map(Path::new);
                        assert_eq!(mask_user_paths_in(&text, home_path), want, "{text}");
                        let ctx = home_path.map(MaskContext::for_home).unwrap_or_default();
                        assert_eq!(mask_paths_with(&text, &ctx), want, "{text}");
                        // Free text too, on every host: the context has no
                        // user names, so the account-name rule adds nothing.
                        let mut v = json!({"error": text, "p": [text]});
                        mask_json_with(&mut v, &ctx);
                        assert_eq!(v, json!({"error": want, "p": [want]}), "{text}");
                        count += 1;
                    }
                }
            }
        }
    }
    assert!(
        count > if cfg!(windows) { 10_000 } else { 40_000 },
        "{count}"
    );
}

#[test]
fn users_rule_rescans_after_a_match() {
    let ctx = MaskContext::default();
    let out = mask_paths_with(r"copy C:\Users\bob to C:\Users\carol\x", &ctx);
    assert!(!out.contains("bob") && !out.contains("carol"), "{out}");
    assert_eq!(out, "copy ~ ~/x");
    assert_eq!(
        mask_paths_with(r"C:\Users\bob\bin;C:\Users\carol\bin", &ctx),
        "~/bin;~/bin"
    );
    assert_eq!(
        mask_paths_with(r"C:\Users\Alice Smith\x and D:/Users/Bo Li", &ctx),
        "~/x and ~"
    );
    assert_eq!(
        mask_paths_with(r"from C:\Users\bob\a \\srv\Users\carol\b", &ctx),
        "from ~/a \\\\srv~/b"
    );
    // A home match rescans its rest too.
    let out = mask_paths_with(r"C:\Users\Alice Smith\x;C:\Users\carol\y", &win_ctx());
    assert_eq!(out, "~/x;~/y");
}

#[test]
fn a_drive_is_one_letter_at_a_token_start() {
    let ctx = MaskContext::default();
    // Not drives: the letter follows a letter or digit.
    assert_eq!(
        mask_user_paths_in("PATH=/usr/bin:/Users/Shared/bin:/Users/bob/bin", None),
        "PATH=/usr/bi~/bi~/bin"
    );
    assert_eq!(
        mask_user_paths_in("file:/Users/bob x and /Users/carol/y", None),
        "fil~ x and ~/y"
    );
    // Drives.
    assert_eq!(
        mask_paths_with("file:///C:/Users/bob x/y", &ctx),
        "file:///~/y"
    );
    assert_eq!(mask_paths_with("--flag=C:/Users/bob/x", &ctx), "--flag=~/x");
}

#[test]
fn doubled_separators_are_one_separator() {
    let home = MaskContext {
        homes: vec![r"C:\Users\alice".into()],
        ..Default::default()
    };
    assert_eq!(
        mask_paths_with(r#"open "C:\\Users\\alice\\x\\y""#, &home),
        r#"open "~/x/y""#
    );
    assert_eq!(
        mask_paths_with(r#"open "C:\\Users\\al\\x""#, &MaskContext::default()),
        r#"open "~/x""#
    );
    let redirected = MaskContext {
        homes: vec![r"D:\Profiles\al".into()],
        ..Default::default()
    };
    assert_eq!(
        mask_paths_with(r"D:\\Profiles\\al\\x and D://profiles//AL//y", &redirected),
        "~/x and ~/y"
    );
}

#[test]
fn entra_and_lowercase_sids_are_masked() {
    assert_eq!(
        mask_sids(r"\\.\pipe\scenery-agent-S-1-12-1-1111-2222-3333-4444"),
        r"\\.\pipe\scenery-agent-<sid>"
    );
    assert_eq!(
        mask_sids(r"\\.\pipe\scenery-agent-S-1-12-1-1111-2222-3333-4444-ab12"),
        r"\\.\pipe\scenery-agent-<sid>-ab12"
    );
    assert_eq!(mask_sids("user s-1-5-21-1-2-3-500 here"), "user <sid> here");
    assert_eq!(mask_sids("S-1-5-21-1-2-3"), "<sid>");
    assert_eq!(mask_sids("S-1-5-18 stays"), "S-1-5-18 stays");
    assert_eq!(
        mask_paths_with("x S-1-12-1-1-2-3-4", &MaskContext::default()),
        "x <sid>"
    );
}

#[test]
fn the_computer_name_is_masked_in_paths_and_free_text() {
    // Plan 3 ruling, 2026-12-26 (Task 11 fix round 2): only as a UNC server
    // or URL host, or in free text; anything else keeps it.
    let ctx = win_ctx();
    assert_eq!(
        mask_paths_with(r"\\DESKTOP-7Q2\c$\x", &ctx),
        r"\\<host>\c$\x"
    );
    assert_eq!(
        mask_paths_with("desktop-7q2.local", &ctx),
        "desktop-7q2.local"
    );
    assert_eq!(
        mask_free_text_with("desktop-7q2.local", &ctx),
        "<host>.local"
    );
    let mut v =
        json!({"path": r"\\desktop-7q2\share", "reason": "on DESKTOP-7Q2", "name": "alice-notes"});
    mask_json_with(&mut v, &ctx);
    assert_eq!(
        v,
        json!({"path": r"\\<host>\share", "reason": "on <host>", "name": "alice-notes"})
    );
    // Part of a longer word: kept.
    assert_eq!(mask_paths_with("DESKTOP-7Q2X", &ctx), "DESKTOP-7Q2X");
}

#[test]
fn a_home_followed_by_a_dot_name_is_masked() {
    let ctx = MaskContext {
        homes: vec![r"D:\Profiles\alice".into(), r"C:\Users\alice".into()],
        ..Default::default()
    };
    assert_eq!(mask_paths_with(r"D:\Profiles\alice.old\x", &ctx), "~.old/x");
    assert_eq!(mask_paths_with(r"C:\Users\alice.smith\x", &ctx), "~/x");
}

#[test]
fn parent_steps_out_of_a_system_folder_are_masked() {
    let ctx = MaskContext::default();
    assert_eq!(mask_paths_with(r"C:\Users\Public\..\alice\x", &ctx), "~/x");
    assert_eq!(
        mask_paths_with(r"C:\Users\Public\x\..\y", &ctx),
        "C:/Users/Public/x/../y"
    );
}

// ---- Fix round 2 ----

#[test]
fn an_apostrophe_in_a_profile_name_is_masked_whole() {
    let ctx = MaskContext {
        homes: vec![r"C:\Users\O'Brien".into()],
        user_names: vec!["obrien".into(), "O'Brien".into()],
        ..Default::default()
    };
    assert_eq!(mask_paths_with(r"C:\Users\O'Brien\x", &ctx), "~/x");
    assert_eq!(
        mask_free_text_with(r"denied: C:\Users\O'Brien\x", &ctx),
        "denied: ~/x"
    );
    let mut v = json!({"path": r"C:\Users\O'Brien\x", "error": r"open C:\Users\O'Brien\x failed"});
    mask_json_with(&mut v, &ctx);
    assert_eq!(v, json!({"path": "~/x", "error": "open ~/x failed"}));
    let none = MaskContext::default();
    let out = mask_paths_with(r"C:\Users\O'Brien\x and C:\Users\D'Arcy\y", &none);
    assert!(!out.contains("Brien") && !out.contains("Arcy"), "{out}");
    assert_eq!(out, "~/x and ~/y");
    assert_eq!(
        mask_paths_with(r"'C:\Users\bob\x' is missing", &none),
        "'~/x' is missing"
    );
    assert_eq!(
        mask_paths_with(r"'C:\Users\bob' is missing", &none),
        "'~' is missing"
    );
    assert_eq!(mask_paths_with(r"('C:\Users\bob'), x", &none), "('~'), x");
    // The longer of the home and the Users name wins (M8 kept).
    let home = MaskContext {
        homes: vec![r"C:\Users\alice".into()],
        ..Default::default()
    };
    assert_eq!(mask_paths_with(r"C:\Users\alice.smith\x", &home), "~/x");
}

#[test]
fn a_unix_rule_after_a_doubled_separator_is_still_tried() {
    assert_eq!(
        mask_user_paths_in("/opt/q:/Users/bob/x//home/carol/y", None),
        "/opt/~/x/~/y"
    );
    assert_eq!(
        mask_paths_with(r"C:\Users\bob\a\\Users\carol", &MaskContext::default()),
        "~/a~"
    );
}

/// The scan is linear: 2 MB of each shape finishes well inside the bound.
#[test]
fn masking_is_linear_in_the_input_length() {
    const MB2: usize = 2 * 1024 * 1024;
    let rep = |s: &str| s.repeat(MB2 / s.len());
    let inputs = [
        ("backslashes", rep("\\")),
        ("slashes", rep("/")),
        ("drives", rep("C:")),
        ("spaces", rep(" ")),
        ("users", rep("C:\\Users\\")),
        ("name then spaces", format!(r"C:\Users\bob{}x", rep(" "))),
        ("slash users", rep("/Users/")),
        (
            "doubled after a match",
            format!(r"C:\Users\bob{}", rep("\\")),
        ),
        // Task 11 fix round 3: one UNC or URL opening after another.
        ("space slashes", rep(" //")),
        ("scheme slashes", rep("://")),
        ("unc openings", rep(" \\\\")),
        ("urls", rep("http://a")),
        ("comment lines", rep("\n    // comment")),
        ("host urls", rep(" http://desktop-7q2.local:1/")),
    ];
    let unix = MaskContext {
        homes: vec!["/Users/alice".into()],
        user_names: vec!["alice".into()],
        ..Default::default()
    };
    let windows = MaskContext {
        homes: vec![r"C:\Users\Alice Smith".into(), r"\\fs01\home$\alice".into()],
        user_names: vec!["alice".into(), "Alice Smith".into()],
        host_names: vec!["DESKTOP-7Q2".into(), "desktop-7q2.corp".into()],
    };
    let mut worst = std::time::Duration::ZERO;
    for (name, text) in &inputs {
        for (cname, ctx) in [("unix", &unix), ("windows", &windows)] {
            for (entry, f) in [
                (
                    "mask_free_text_with",
                    mask_free_text_with as fn(&str, &MaskContext) -> String,
                ),
                ("redact", crate::crash_redact::redact),
                (
                    "mask_paths_with",
                    mask_paths_with as fn(&str, &MaskContext) -> String,
                ),
                ("leaks", |t: &str, c: &MaskContext| {
                    crate::upload_guard::leaks(t, c, false).to_string()
                }),
            ] {
                let t = std::time::Instant::now();
                let _ = f(text, ctx);
                let took = t.elapsed();
                eprintln!("{entry} on 2 MB of {name} under {cname}: {took:?}");
                worst = worst.max(took);
                assert!(
                    took < std::time::Duration::from_secs(5),
                    "{entry} on {name} under {cname}: {took:?}"
                );
            }
        }
    }
    eprintln!("masking 2 MB: worst case {worst:?}");
}

// ---- Fix round 3 ----

#[test]
fn rules_are_tried_where_the_scan_resumes_after_a_match() {
    let none = MaskContext::default();
    assert_eq!(mask_paths_with(r"/home//Users\bob\x", &none), "~~/x");
    for text in [
        r"/Users//Users\bob\x",
        r"/users/\Users\bob\x",
        r"/home/\Users\bob\x",
    ] {
        let out = mask_paths_with(text, &none);
        assert!(!out.contains("bob"), "{text} -> {out}");
    }
}

#[test]
fn a_users_folder_named_users_does_not_hide_the_next_name() {
    let none = MaskContext::default();
    let out = mask_paths_with(r"/Users/\Users\bob", &none);
    assert!(!out.contains("bob"), "{out}");
    let out = mask_paths_with(r"C:\Users\Users\bob\x", &none);
    assert!(!out.contains("bob"), "{out}");
    // A last name `Users` is still masked.
    assert_eq!(mask_paths_with(r"C:\Users\Users", &none), "~");
}

#[test]
fn the_name_prefilter_keeps_case_folded_first_letters() {
    // U+212A KELVIN SIGN lowercases to `k`.
    let ctx = MaskContext {
        homes: vec![r"C:\Users\kim".into()],
        user_names: vec!["Kim".into()],
        host_names: vec!["kpc".into()],
        ..Default::default()
    };
    assert_eq!(mask_free_text_with("hi \u{212A}im", &ctx), "hi ~");
    assert_eq!(mask_free_text_with("on \u{212A}PC", &ctx), "on <host>");
    assert_eq!(mask_paths_with("\\\\\u{212A}PC\\x", &ctx), r"\\<host>\x");
    // A name that starts with the Kelvin sign matches a plain `k`.
    let kelvin = MaskContext {
        homes: vec![r"C:\Users\x".into()],
        user_names: vec!["\u{212A}im".into()],
        ..Default::default()
    };
    assert_eq!(mask_free_text_with("hi kim", &kelvin), "hi ~");
}

#[test]
fn text_without_a_separator_still_gets_the_sid_and_host_rules() {
    let ctx = win_ctx();
    assert_eq!(
        mask_free_text_with("alice on DESKTOP-7Q2 as S-1-5-21-1-2-3-4", &ctx),
        "~ on <host> as <sid>"
    );
}
