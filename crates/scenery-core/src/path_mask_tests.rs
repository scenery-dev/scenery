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
