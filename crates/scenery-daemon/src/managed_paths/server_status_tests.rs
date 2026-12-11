#![allow(clippy::unwrap_used)]
use super::*;
use mockito::{Matcher, Server};
use serde_json::json;

fn state() -> (tempfile::TempDir, AppState) {
    let tmp = tempfile::tempdir().unwrap();
    let root = camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap();
    let st = AppState::bootstrap_in(root).unwrap();
    (tmp, st)
}

const DEV: &str = "11111111-1111-1111-1111-111111111111";
const OTHER: &str = "22222222-2222-2222-2222-222222222222";

fn body() -> serde_json::Value {
    json!({"items": [
        {"id": "d1", "kind": "skill", "slug": "pdf", "source_path": "~/.claude/skills/pdf",
         "status": "managed", "device_id": DEV, "tracked_reason": null, "blocked_reason": null,
         "skill": {"id": "u", "skill_id": "adam~pdf", "share_status": "pending_review"},
         "request": null},
        {"id": "d2", "kind": "mcp", "slug": "linear", "source_path": "~/.claude.json",
         "status": "submitted", "device_id": DEV,
         "request": {"id": "r1", "status": "pending", "decision": null}},
        {"id": "d3", "kind": "skill", "slug": "foreign", "source_path": "~/.claude/skills/foreign",
         "status": "managed", "device_id": OTHER}
    ], "total": 3, "counts": {}})
}

#[tokio::test]
async fn refresh_stores_one_row_per_discovery() {
    let (_t, st) = state();
    let mut server = Server::new_async().await;
    // The server ignores `device_id` and returns the other device's row too.
    let m = server
        .mock("GET", "/portal/managed-paths/discoveries")
        .match_query(Matcher::AllOf(vec![
            Matcher::UrlEncoded("status".into(), "all".into()),
            Matcher::UrlEncoded("device_id".into(), DEV.into()),
        ]))
        .match_header("authorization", "Bearer tok")
        .with_body(body().to_string())
        .expect(1)
        .create_async()
        .await;
    let n = refresh(&reqwest::Client::new(), &server.url(), "tok", &st, DEV)
        .await
        .unwrap();
    m.assert_async().await;
    assert_eq!(n, 2);
    let rows = load(&st).unwrap();
    assert_eq!(rows.len(), 2);
    let mcp = &rows[0];
    assert_eq!((mcp.kind.as_str(), mcp.slug.as_str()), ("mcp", "linear"));
    assert_eq!(mcp.status.as_deref(), Some("submitted"));
    assert_eq!(mcp.request_id.as_deref(), Some("r1"));
    assert_eq!(mcp.request_status.as_deref(), Some("pending"));
    assert_eq!(mcp.request_decision, None);
    let skill = &rows[1];
    assert_eq!(skill.discovery_id.as_deref(), Some("d1"));
    assert_eq!(skill.skill_id.as_deref(), Some("adam~pdf"));
    assert_eq!(skill.share_status.as_deref(), Some("pending_review"));
    assert!(skill.fetched_at > 0);
    assert!(rows.iter().all(|r| r.slug != "foreign"));
}

#[tokio::test]
async fn refresh_failure_keeps_old_rows() {
    let (_t, st) = state();
    let mut server = Server::new_async().await;
    let ok = server
        .mock("GET", "/portal/managed-paths/discoveries")
        .match_query(Matcher::Any)
        .with_body(body().to_string())
        .create_async()
        .await;
    refresh(&reqwest::Client::new(), &server.url(), "tok", &st, DEV)
        .await
        .unwrap();
    let before = load(&st).unwrap();
    ok.remove_async().await;

    let _bad = server
        .mock("GET", "/portal/managed-paths/discoveries")
        .match_query(Matcher::Any)
        .with_status(500)
        .create_async()
        .await;
    assert!(
        refresh(&reqwest::Client::new(), &server.url(), "tok", &st, DEV)
            .await
            .is_err()
    );
    assert_eq!(load(&st).unwrap(), before);
    assert_eq!(before.len(), 2);

    // A 200 with an unreadable body is a failure too.
    server.reset();
    let _junk = server
        .mock("GET", "/portal/managed-paths/discoveries")
        .match_query(Matcher::Any)
        .with_body("not json")
        .create_async()
        .await;
    assert!(
        refresh(&reqwest::Client::new(), &server.url(), "tok", &st, DEV)
            .await
            .is_err()
    );
    assert_eq!(load(&st).unwrap(), before);
}

#[tokio::test]
async fn a_successful_refresh_replaces_rows_that_are_gone() {
    let (_t, st) = state();
    let mut server = Server::new_async().await;
    let first = server
        .mock("GET", "/portal/managed-paths/discoveries")
        .match_query(Matcher::Any)
        .with_body(body().to_string())
        .create_async()
        .await;
    refresh(&reqwest::Client::new(), &server.url(), "tok", &st, DEV)
        .await
        .unwrap();
    first.remove_async().await;
    let _empty = server
        .mock("GET", "/portal/managed-paths/discoveries")
        .match_query(Matcher::Any)
        .with_body(r#"{"items": []}"#)
        .create_async()
        .await;
    assert_eq!(
        refresh(&reqwest::Client::new(), &server.url(), "tok", &st, DEV)
            .await
            .unwrap(),
        0
    );
    assert!(load(&st).unwrap().is_empty());
}
