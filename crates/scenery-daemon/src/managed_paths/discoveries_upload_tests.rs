#![allow(clippy::unwrap_used)]
use super::*;

#[test]
fn uploaded_discoveries_carry_no_local_user_name() {
    let home = dirs::home_dir().unwrap();
    let skill = home
        .join(".agents/skills/pdf")
        .to_string_lossy()
        .to_string();
    let items = vec![
        DiscoveryItem {
            kind: "skill".into(),
            slug: "pdf".into(),
            source_path: skill.clone(),
            canonical_hash: "h".into(),
            detail: Some(serde_json::json!({"note": "/Users/alice/x"})),
            local: None,
        },
        DiscoveryItem {
            kind: "skill".into(),
            slug: "other".into(),
            source_path: "/home/alice/.pi/agent/skills/other".into(),
            canonical_hash: "h".into(),
            detail: None,
            local: None,
        },
    ];
    let wire = serde_json::to_string(&masked_for_upload(&items)).unwrap();
    for needle in [
        home.to_string_lossy().as_ref(),
        "/Users/alice",
        "/home/alice",
    ] {
        assert!(!wire.contains(needle), "{needle} leaked: {wire}");
    }
    assert!(wire.contains("~/.agents/skills/pdf"));
    // The caller's items stay absolute for local use.
    assert_eq!(items[0].source_path, skill);
}
