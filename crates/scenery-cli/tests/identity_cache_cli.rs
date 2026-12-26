//! `scenery auth pair` caches who paired, so `scenery status` names the user
//! and org; a pairing whose identity fetch fails leaves the cache cleared,
//! never the previous user's. Real binary, fixture HOME, local mock registry.
#![cfg(unix)]
#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::process::{Command, Output};

fn scenery(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_scenery"))
        .args(args)
        .env("HOME", home)
        .env(scenery_core::home::TEST_HOME_ENV, home)
        .env("SCENERY_DISABLE_KEYCHAIN", "1")
        // Never post a real change notification from a test run.
        .env("SCENERY_NO_NOTIFY", "1")
        .env_remove("SCENERY_REGISTRY_URL")
        .env_remove("SCN_PAIR_CODE")
        .env_remove("XDG_DATA_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_RUNTIME_DIR")
        .output()
        .unwrap()
}

fn pair_mock(server: &mut mockito::Server, token: &str) -> mockito::Mock {
    server
        .mock("POST", "/api/devices/confirm-pair")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            serde_json::json!({
                "device_id": "dev-1",
                "access_token": token,
                "refresh_token": format!("ref-{token}"),
            })
            .to_string(),
        )
        .create()
}

fn status(home: &Path) -> serde_json::Value {
    let out = scenery(home, &["status", "--json"]);
    assert_eq!(out.status.code(), Some(0));
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn pairing_caches_the_identity_and_a_failed_fetch_clears_it() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut server = mockito::Server::new();
    let url = server.url();

    let pair = pair_mock(&mut server, "tok-one");
    let me = server
        .mock("GET", "/portal/auth/me")
        .match_header("authorization", "Bearer tok-one")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            r#"{"id":"u1","email":"one@example.com","display_name":"One","org_name":"Acme"}"#,
        )
        .create();
    let out = scenery(
        &home,
        &["auth", "pair", "SCN-AAAA-BBBB", "--registry-url", &url],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    pair.assert();
    me.assert();
    let v = status(&home);
    assert_eq!(v["signed_in"], true, "{v}");
    assert_eq!(v["user"], "one@example.com", "{v}");
    assert_eq!(v["user_name"], "One", "{v}");
    assert_eq!(v["org"], "Acme", "{v}");

    // A second pairing whose identity fetch fails: no stale name.
    server.reset();
    let pair = pair_mock(&mut server, "tok-two");
    let me = server
        .mock("GET", "/portal/auth/me")
        .match_header("authorization", "Bearer tok-two")
        .with_status(500)
        .create();
    let out = scenery(
        &home,
        &["auth", "pair", "SCN-CCCC-DDDD", "--registry-url", &url],
    );
    assert_eq!(out.status.code(), Some(0));
    pair.assert();
    me.assert();
    let v = status(&home);
    assert_eq!(v["signed_in"], true, "{v}");
    assert!(v["user"].is_null() && v["org"].is_null(), "{v}");
}
