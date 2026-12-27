#![allow(clippy::unwrap_used)]
use super::*;
use scenery_core::state::AppState;

fn state(label: &str) -> (AppState, camino::Utf8PathBuf) {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = camino::Utf8PathBuf::from_path_buf(
        std::env::temp_dir().join(format!("remote-skills-{label}-{nanos}")),
    )
    .unwrap();
    (AppState::bootstrap_in(root.clone()).unwrap(), root)
}

const OK: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"ok"}]}}"#;

#[test]
fn expired_token_refreshes_once_and_retries() {
    let (st, root) = state("retry");
    let mut server = mockito::Server::new();
    let url = server.url();
    auth::save_tokens(&st, &url, "old", "r1").unwrap();
    let _stale = server
        .mock("POST", "/mcp")
        .match_header("authorization", "Bearer old")
        .with_status(401)
        .create();
    let _refresh = server
        .mock("POST", "/portal/auth/refresh")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"access_token":"new","refresh_token":"r2","token_type":"bearer","expires_in":3600}"#)
        .create();
    let fresh = server
        .mock("POST", "/mcp")
        .match_header("authorization", "Bearer new")
        .with_status(200)
        .with_body(OK)
        .create();
    let r = handle(
        "search_skills",
        &serde_json::json!({}),
        &st,
        &Some(url.clone()),
    );
    fresh.assert();
    assert_eq!(r.content[0].text, "ok");
    assert_eq!(
        auth::load_tokens(&st, &url).unwrap().unwrap().access_token,
        "new"
    );
    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

#[test]
fn refresh_5xx_keeps_the_session() {
    let (st, root) = state("5xx");
    let mut server = mockito::Server::new();
    let url = server.url();
    auth::save_tokens(&st, &url, "old", "r1").unwrap();
    let _stale = server.mock("POST", "/mcp").with_status(401).create();
    let _refresh = server
        .mock("POST", "/portal/auth/refresh")
        .with_status(503)
        .create();
    let r = handle(
        "search_skills",
        &serde_json::json!({}),
        &st,
        &Some(url.clone()),
    );
    assert_eq!(r.is_error, Some(true));
    assert!(
        auth::load_tokens(&st, &url).unwrap().is_some(),
        "tokens must stay"
    );
    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

/// Offline (nothing listens on the server's port): the call fails and the
/// session stays. The refresh's own offline case is in
/// `scenery_core::auth` (`refresh_session_clears_only_on_a_server_rejection`).
#[test]
fn refresh_offline_keeps_the_session() {
    let (st, root) = state("offline");
    let dead = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", l.local_addr().unwrap())
    };
    auth::save_tokens(&st, &dead, "old", "r1").unwrap();
    let r = handle(
        "search_skills",
        &serde_json::json!({}),
        &st,
        &Some(dead.clone()),
    );
    assert_eq!(r.is_error, Some(true));
    assert!(auth::load_tokens(&st, &dead).unwrap().is_some());
    assert_eq!(
        st.get_sync_state(auth::SESSION_ENDED_KEY).unwrap(),
        None,
        "offline is not an ended session"
    );
    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

#[test]
fn refresh_401_clears_the_session() {
    let (st, root) = state("401");
    let mut server = mockito::Server::new();
    let url = server.url();
    auth::save_tokens(&st, &url, "old", "r1").unwrap();
    let _stale = server.mock("POST", "/mcp").with_status(401).create();
    let _refresh = server
        .mock("POST", "/portal/auth/refresh")
        .with_status(401)
        .create();
    let r = handle(
        "search_skills",
        &serde_json::json!({}),
        &st,
        &Some(url.clone()),
    );
    assert!(r.content[0].text.contains("scenery auth login"));
    assert!(auth::load_tokens(&st, &url).unwrap().is_none());
    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

#[test]
fn user_revoked_403_clears_the_session() {
    let (st, root) = state("revoked");
    let mut server = mockito::Server::new();
    let url = server.url();
    auth::save_tokens(&st, &url, "old", "r1").unwrap();
    let _m = server
        .mock("POST", "/mcp")
        .with_status(403)
        .with_body(r#"{"detail":{"code":"user_revoked"}}"#)
        .create();
    let r = handle(
        "load_skill",
        &serde_json::json!({"skill_id": "x"}),
        &st,
        &Some(url.clone()),
    );
    assert_eq!(r.is_error, Some(true));
    assert!(r.content[0].text.contains("removed or revoked"));
    assert!(auth::load_tokens(&st, &url).unwrap().is_none());
    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}
