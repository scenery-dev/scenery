#![allow(clippy::unwrap_used)]
use super::*;

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

fn repo() -> RepoRef {
    RepoRef {
        owner: "o".into(),
        repo: "r".into(),
    }
}

fn fetcher(server: &mockito::ServerGuard) -> GithubFetcher {
    GithubFetcher::new(GithubEndpoints::for_test(&server.url())).unwrap()
}

#[test]
fn pin_reads_sha_body() {
    let mut s = mockito::Server::new();
    let m = s
        .mock("GET", "/api/repos/o/r/commits/HEAD")
        .match_header("accept", "application/vnd.github.sha")
        .with_body(SHA)
        .create();
    assert_eq!(fetcher(&s).pin(&repo()).unwrap(), SHA);
    m.assert();
}

#[test]
fn pin_404_is_repo_not_found() {
    let mut s = mockito::Server::new();
    let _m = s
        .mock("GET", "/api/repos/o/r/commits/HEAD")
        .with_status(404)
        .create();
    assert_eq!(fetcher(&s).pin(&repo()), Err(FetchError::RepoNotFound));
}

#[test]
fn pin_rate_limited_reports_reset() {
    let mut s = mockito::Server::new();
    let _m = s
        .mock("GET", "/api/repos/o/r/commits/HEAD")
        .with_status(403)
        .with_header("x-ratelimit-remaining", "0")
        .with_header("x-ratelimit-reset", "1765000000")
        .create();
    assert_eq!(
        fetcher(&s).pin(&repo()),
        Err(FetchError::RateLimited {
            reset_at: Some("2025-12-06T05:46:40Z".into())
        })
    );
}

#[test]
fn pin_non_sha_body_is_http_error() {
    let mut s = mockito::Server::new();
    let _m = s
        .mock("GET", "/api/repos/o/r/commits/HEAD")
        .with_body("<html>nope</html>")
        .create();
    assert_eq!(fetcher(&s).pin(&repo()), Err(FetchError::Http(200)));
}

#[test]
fn download_writes_the_body() {
    let mut s = mockito::Server::new();
    let _m = s
        .mock("GET", format!("/codeload/o/r/tar.gz/{SHA}").as_str())
        .with_body("abc")
        .create();
    let d = tempfile::tempdir().unwrap();
    let to = d.path().join("a.tar.gz");
    assert_eq!(fetcher(&s).download(&repo(), SHA, &to).unwrap(), 3);
    assert_eq!(fs::read(&to).unwrap(), b"abc");
}

#[test]
fn download_over_50_mb_is_too_large_and_leaves_no_file() {
    // mockito refuses a Content-Length that disagrees with the body, so a
    // bare loopback listener sends the header alone.
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let t = std::thread::spawn(move || {
        let (mut c, _) = listener.accept().unwrap();
        let mut buf = [0u8; 2048];
        let _ = c.read(&mut buf);
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            MAX_REPO_DOWNLOAD_BYTES + 1
        );
        let _ = c.write_all(head.as_bytes());
    });
    let f = GithubFetcher::new(GithubEndpoints::for_test(&format!(
        "http://127.0.0.1:{port}"
    )))
    .unwrap();
    let d = tempfile::tempdir().unwrap();
    let to = d.path().join("a.tar.gz");
    assert_eq!(f.download(&repo(), SHA, &to), Err(FetchError::TooLarge));
    assert!(!to.exists());
    t.join().unwrap();
}

#[test]
fn download_streamed_past_cap_is_too_large_and_leaves_no_file() {
    let mut s = mockito::Server::new();
    let _m = s
        .mock("GET", format!("/codeload/o/r/tar.gz/{SHA}").as_str())
        .with_chunked_body(|w| {
            let chunk = vec![0u8; 1024 * 1024];
            for _ in 0..52 {
                w.write_all(&chunk)?;
            }
            Ok(())
        })
        .create();
    let d = tempfile::tempdir().unwrap();
    let to = d.path().join("a.tar.gz");
    assert_eq!(
        fetcher(&s).download(&repo(), SHA, &to),
        Err(FetchError::TooLarge)
    );
    assert!(!to.exists());
}

#[test]
fn redirect_off_host_is_refused() {
    let mut s = mockito::Server::new();
    let _m = s
        .mock("GET", format!("/codeload/o/r/tar.gz/{SHA}").as_str())
        .with_status(302)
        .with_header("location", "https://example.com/x")
        .create();
    let d = tempfile::tempdir().unwrap();
    let r = fetcher(&s).download(&repo(), SHA, &d.path().join("a"));
    assert_eq!(r, Err(FetchError::HostNotAllowed("example.com".into())));
}

#[test]
fn github_endpoints_allow_only_two_https_hosts() {
    let ep = GithubEndpoints::github();
    assert!(ep.is_allowed(&"https://api.github.com/repos/o/r".parse().unwrap()));
    assert!(ep.is_allowed(&"https://codeload.github.com/o/r/tar.gz/x".parse().unwrap()));
    for u in [
        "http://api.github.com/x",
        "https://raw.githubusercontent.com/x",
        "https://github.com/x",
        "http://127.0.0.1:1/x",
    ] {
        assert!(!ep.is_allowed(&u.parse().unwrap()), "{u}");
    }
}

#[test]
fn test_origin_must_be_loopback_http() {
    for bad in [
        "http://example.com:80",
        "https://127.0.0.1:4000",
        "http://127.0.0.1",
        "http://127.0.0.1:4000/x",
        "http://127.0.0.1:4000@evil.com",
        "http://localhost:4000",
    ] {
        assert_eq!(
            GithubEndpoints::from_env_value(Some(bad)),
            GithubEndpoints::github(),
            "{bad}"
        );
    }
    assert_eq!(
        GithubEndpoints::from_env_value(None),
        GithubEndpoints::github()
    );
    let ep = GithubEndpoints::from_env_value(Some("http://127.0.0.1:4000"));
    assert!(ep.is_allowed(&"http://127.0.0.1:4000/api/x".parse().unwrap()));
    assert!(!ep.is_allowed(&"http://127.0.0.1:4001/x".parse().unwrap()));
    assert!(!ep.is_allowed(&"http://127.0.0.1/x".parse().unwrap()));
    assert!(ep.is_allowed(&"https://api.github.com/x".parse().unwrap()));
}

#[cfg(not(debug_assertions))]
#[test]
fn release_build_ignores_test_origin() {
    std::env::set_var("SCENERY_MARKET_TEST_ORIGIN", "http://127.0.0.1:4000");
    assert_eq!(GithubEndpoints::from_env(), GithubEndpoints::github());
}
