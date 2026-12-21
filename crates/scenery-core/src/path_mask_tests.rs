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
    assert_eq!(mask_user_paths_in("C:\\Users\\alice\\x", None), "~\\x");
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
