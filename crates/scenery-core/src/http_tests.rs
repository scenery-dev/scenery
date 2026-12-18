#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::http::{AsyncSendTrackedExt, SendTrackedExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The 426 state is process-global; serialize the tests that touch it.
static STATE_LOCK: Mutex<()> = Mutex::new(());

const BODY_426: &str = r#"{"code":"runner_upgrade_required","min":"9.9.9"}"#;

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Guard rail: every backend-bound client must come from this module so it
/// carries `X-Scenery-Runner-Version`. Ollama (local, not the backend) is the
/// only exemption.
#[test]
fn no_client_built_outside_this_module() {
    let crates_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let forbidden = [
        "reqwest::Client::builder(",
        "reqwest::blocking::Client::builder(",
        "reqwest::Client::new(",
        "reqwest::blocking::Client::new(",
        "reqwest::get(",
        "reqwest::blocking::get(",
    ];
    let mut files = Vec::new();
    for krate in std::fs::read_dir(&crates_dir).unwrap() {
        let src = krate.unwrap().path().join("src");
        if src.is_dir() {
            rust_files(&src, &mut files);
        }
    }
    let mut offenders = Vec::new();
    for file in files {
        let name = file.file_name().unwrap().to_string_lossy().to_string();
        if name.ends_with("_tests.rs") || name == "http.rs" || name == "ollama.rs" {
            continue;
        }
        let text = std::fs::read_to_string(&file).unwrap();
        for pat in forbidden {
            if text.contains(pat) {
                offenders.push(format!("{} uses `{pat}`", file.display()));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "build clients with scenery_core::http::{{async,blocking}}_client_builder():\n{}",
        offenders.join("\n")
    );
}

#[test]
fn blocking_client_sends_version_header() {
    let mut server = mockito::Server::new();
    let m = server
        .mock("GET", "/x")
        .match_header(RUNNER_VERSION_HEADER, RUNNER_VERSION)
        .with_status(200)
        .create();
    let client = blocking_client().unwrap();
    let resp = client.get(format!("{}/x", server.url())).send().unwrap();
    assert!(resp.status().is_success());
    m.assert();
}

#[test]
fn async_client_sends_version_header() {
    let mut server = mockito::Server::new();
    let m = server
        .mock("GET", "/x")
        .match_header(RUNNER_VERSION_HEADER, RUNNER_VERSION)
        .with_status(200)
        .create();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let resp = rt
        .block_on(async {
            async_client()
                .unwrap()
                .get(format!("{}/x", server.url()))
                .send_tracked()
                .await
        })
        .unwrap();
    assert!(resp.status().is_success());
    m.assert();
}

#[test]
fn version_header_is_the_crate_version() {
    let headers = default_headers();
    assert_eq!(
        headers
            .get(RUNNER_VERSION_HEADER)
            .unwrap()
            .to_str()
            .unwrap(),
        env!("CARGO_PKG_VERSION")
    );
}

#[test]
fn parses_upgrade_body_plain_and_wrapped() {
    assert_eq!(
        parse_upgrade_body(BODY_426.as_bytes()).as_deref(),
        Some("9.9.9")
    );
    let wrapped = format!(r#"{{"detail":{BODY_426}}}"#);
    assert_eq!(
        parse_upgrade_body(wrapped.as_bytes()).as_deref(),
        Some("9.9.9")
    );
    assert_eq!(parse_upgrade_body(b"not json"), None);
    assert_eq!(
        parse_upgrade_body(br#"{"code":"other","min":"1.0.0"}"#),
        None
    );
}

#[test]
fn upgrade_message_is_actionable() {
    let e = UpgradeRequired {
        min: Some("2.1.0".into()),
    };
    assert_eq!(
        e.to_string(),
        "Scenery 2.1.0 or newer required; run `brew upgrade scenery`"
    );
    assert!(UpgradeRequired { min: None }
        .to_string()
        .contains("brew upgrade scenery"));
}

#[test]
fn blocking_send_tracked_records_426_and_preserves_response() {
    let _g = STATE_LOCK.lock().unwrap();
    clear_upgrade_required();
    let mut server = mockito::Server::new();
    let _m = server
        .mock("GET", "/gated")
        .with_status(426)
        .with_header("content-type", "application/json")
        .with_body(BODY_426)
        .create();
    let resp = blocking_client()
        .unwrap()
        .get(format!("{}/gated", server.url()))
        .send_tracked()
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UPGRADE_REQUIRED);
    assert_eq!(resp.text().unwrap(), BODY_426);
    assert_eq!(
        current_upgrade_required(),
        Some(UpgradeRequired {
            min: Some("9.9.9".into())
        })
    );
    clear_upgrade_required();
}

#[test]
fn async_send_tracked_records_426_and_preserves_response() {
    let _g = STATE_LOCK.lock().unwrap();
    clear_upgrade_required();
    let mut server = mockito::Server::new();
    let _m = server
        .mock("GET", "/gated")
        .with_status(426)
        .with_body(BODY_426)
        .create();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let body = rt.block_on(async {
        let resp = async_client()
            .unwrap()
            .get(format!("{}/gated", server.url()))
            .send_tracked()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UPGRADE_REQUIRED);
        resp.text().await.unwrap()
    });
    assert_eq!(body, BODY_426);
    assert_eq!(
        current_upgrade_required().unwrap().min.as_deref(),
        Some("9.9.9")
    );
    clear_upgrade_required();
}

#[test]
fn non_426_does_not_record() {
    let _g = STATE_LOCK.lock().unwrap();
    clear_upgrade_required();
    let mut server = mockito::Server::new();
    let _m = server.mock("GET", "/ok").with_status(200).create();
    blocking_client()
        .unwrap()
        .get(format!("{}/ok", server.url()))
        .send_tracked()
        .unwrap();
    assert_eq!(current_upgrade_required(), None);
}

/// A tiny keep-alive HTTP/1.1 server that counts the connections it accepts.
fn counting_server() -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let accepted = std::sync::Arc::new(AtomicUsize::new(0));
    let count = accepted.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            count.fetch_add(1, Ordering::SeqCst);
            std::thread::spawn(move || {
                let mut stream = stream;
                let mut buf = [0u8; 4096];
                while let Ok(n) = stream.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\ncontent-type: text/plain\r\n\r\nok",
                    );
                }
            });
        }
    });
    (url, accepted)
}

/// The cost this removes: every fresh client opens its own connection (a TCP
/// plus TLS handshake against the real registry, about 11 ms of CPU each);
/// clones of the shared client reuse one.
#[test]
fn the_shared_blocking_client_reuses_one_connection_where_fresh_clients_do_not() {
    use std::sync::atomic::Ordering;
    let (url, accepted) = counting_server();
    for _ in 0..3 {
        let c = crate::http::blocking_client().unwrap();
        assert_eq!(c.get(&url).send().unwrap().status(), 200);
    }
    assert_eq!(
        accepted.load(Ordering::SeqCst),
        3,
        "one connection per fresh client"
    );

    let (url, accepted) = counting_server();
    for _ in 0..3 {
        let c = crate::http::shared_blocking_client().unwrap();
        assert_eq!(c.get(&url).send().unwrap().status(), 200);
    }
    assert_eq!(
        accepted.load(Ordering::SeqCst),
        1,
        "one connection for all of them"
    );
}

#[test]
fn registry_and_auth_clients_share_the_connection_pool() {
    use std::sync::atomic::Ordering;
    let (url, accepted) = counting_server();
    // Same path the daemon takes: a new RegistryClient per call.
    for _ in 0..3 {
        let r = crate::registry::RegistryClient::new(url.clone());
        let _ = r.fetch_approved_servers(); // the body is not JSON: only the request matters
    }
    assert_eq!(accepted.load(Ordering::SeqCst), 1);
}

/// Serves one request per connection normally; a second request on the same
/// (pooled) connection is read and then dropped with no reply, like a server
/// whose idle timeout fired just as the client reused the connection.
fn dropping_server() -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let requests = std::sync::Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let count = count.clone();
            std::thread::spawn(move || {
                let mut stream = stream;
                let mut buf = [0u8; 4096];
                let mut served = 0;
                while let Ok(n) = stream.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    count.fetch_add(1, Ordering::SeqCst);
                    if served == 1 {
                        return; // drop with no response
                    }
                    served += 1;
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\ncontent-type: text/plain\r\n\r\nok",
                    );
                }
            });
        }
    });
    (url, requests)
}

#[test]
fn a_get_on_a_connection_the_server_dropped_is_retried_once() {
    let (url, _) = dropping_server();
    let c = crate::http::blocking_client().unwrap();
    assert_eq!(c.get(&url).send_tracked().unwrap().status(), 200);
    assert_eq!(c.get(&url).send_tracked().unwrap().status(), 200);
}

#[test]
fn a_post_on_a_connection_the_server_dropped_is_never_retried() {
    use std::sync::atomic::Ordering;
    let (url, requests) = dropping_server();
    let c = crate::http::blocking_client().unwrap();
    assert_eq!(c.get(&url).send_tracked().unwrap().status(), 200);
    assert!(c.post(&url).body("x").send_tracked().is_err());
    // The POST reached the server once; a retry would make it three.
    assert_eq!(requests.load(Ordering::SeqCst), 2);
}

#[test]
fn an_async_get_on_a_dropped_connection_is_retried_once() {
    let (url, _) = dropping_server();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let c = crate::http::async_client().unwrap();
        assert_eq!(c.get(&url).send_tracked().await.unwrap().status(), 200);
        assert_eq!(c.get(&url).send_tracked().await.unwrap().status(), 200);
    });
}

#[test]
fn the_shared_pool_idle_time_is_under_the_sync_tick() {
    assert!(crate::http::SHARED_POOL_IDLE <= std::time::Duration::from_secs(90));
}
