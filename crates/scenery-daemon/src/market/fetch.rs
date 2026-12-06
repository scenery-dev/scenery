//! The only network code of the repo marketplace: two allow-listed GitHub
//! hosts over HTTPS, behind the [`RepoFetcher`] trait so tests use a fake.

use std::fs;
use std::io::{Read, Write};
use std::path::Path;

use reqwest::redirect::Policy;
use reqwest::{StatusCode, Url};
use scenery_core::safe_unpack::MAX_REPO_DOWNLOAD_BYTES;

use super::input::RepoRef;

const API_HOST: &str = "api.github.com";
const CODELOAD_HOST: &str = "codeload.github.com";
const MAX_REDIRECTS: usize = 5;

/// Where requests go and which origins a redirect may reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubEndpoints {
    api: String,
    codeload: String,
    /// `http://127.0.0.1:<port>` (debug builds and tests only).
    test_origin: Option<String>,
}

impl GithubEndpoints {
    pub fn github() -> Self {
        Self {
            api: format!("https://{API_HOST}"),
            codeload: format!("https://{CODELOAD_HOST}"),
            test_origin: None,
        }
    }

    /// Debug builds read `SCENERY_MARKET_TEST_ORIGIN`; release builds never do.
    pub fn from_env() -> Self {
        #[cfg(debug_assertions)]
        {
            Self::from_env_value(std::env::var("SCENERY_MARKET_TEST_ORIGIN").ok().as_deref())
        }
        #[cfg(not(debug_assertions))]
        {
            Self::github()
        }
    }

    /// Pure core of [`Self::from_env`]: only exactly `http://127.0.0.1:<port>`
    /// is honoured, anything else gives the real GitHub endpoints.
    #[cfg_attr(not(any(debug_assertions, test)), allow(dead_code))]
    pub(crate) fn from_env_value(value: Option<&str>) -> Self {
        let Some(v) = value else {
            return Self::github();
        };
        let ok = v.strip_prefix("http://127.0.0.1:").is_some_and(|p| {
            !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit())
        }) && v.parse::<Url>().is_ok_and(|u| u.port().is_some());
        if !ok {
            return Self::github();
        }
        Self {
            api: format!("{v}/api"),
            codeload: format!("{v}/codeload"),
            test_origin: Some(v.to_string()),
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(origin: &str) -> Self {
        Self::from_env_value(Some(origin))
    }

    /// May a request or redirect go to this URL?
    pub fn is_allowed(&self, url: &Url) -> bool {
        if url.scheme() == "https"
            && url.port().is_none()
            && matches!(url.host_str(), Some(API_HOST | CODELOAD_HOST))
        {
            return true;
        }
        match &self.test_origin {
            Some(o) => o.parse::<Url>().is_ok_and(|t| {
                url.scheme() == t.scheme()
                    && url.host_str() == t.host_str()
                    && url.port_or_known_default() == t.port_or_known_default()
            }),
            None => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    RepoNotFound,
    /// `reset_at` is RFC 3339.
    RateLimited {
        reset_at: Option<String>,
    },
    TooLarge,
    Unsafe(String),
    HostNotAllowed(String),
    Http(u16),
    Network(String),
    /// Saving or reading Scenery's own market folder failed.
    Local(String),
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RepoNotFound => write!(f, "repository not found or private"),
            Self::RateLimited { .. } => write!(f, "GitHub rate limit reached"),
            Self::TooLarge => write!(f, "repository too large"),
            Self::Unsafe(m) => write!(f, "unsafe archive: {m}"),
            Self::HostNotAllowed(h) => write!(f, "host not allowed: {h}"),
            Self::Http(c) => write!(f, "unexpected HTTP status {c}"),
            Self::Network(m) => write!(f, "network error: {m}"),
            Self::Local(m) => write!(f, "could not save the repository: {m}"),
        }
    }
}

impl std::error::Error for FetchError {}

pub trait RepoFetcher {
    /// The default branch's head commit, 40 lowercase hex.
    fn pin(&self, repo: &RepoRef) -> Result<String, FetchError>;
    /// Write the commit's `.tar.gz` to `to`; returns its size in bytes.
    fn download(&self, repo: &RepoRef, commit: &str, to: &Path) -> Result<u64, FetchError>;
}

/// Carried through reqwest's redirect error so the refusal can be recognised.
#[derive(Debug)]
struct RedirectRefused(String);

impl std::fmt::Display for RedirectRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "redirect to a host that is not allowed: {}", self.0)
    }
}

impl std::error::Error for RedirectRefused {}

pub struct GithubFetcher {
    endpoints: GithubEndpoints,
    client: reqwest::blocking::Client,
}

impl GithubFetcher {
    pub fn new(endpoints: GithubEndpoints) -> anyhow::Result<Self> {
        let ep = endpoints.clone();
        let policy = Policy::custom(move |attempt| {
            if attempt.previous().len() >= MAX_REDIRECTS {
                attempt.error("too many redirects")
            } else if ep.is_allowed(attempt.url()) {
                attempt.follow()
            } else {
                let host = attempt.url().host_str().unwrap_or("?").to_string();
                attempt.error(RedirectRefused(host))
            }
        });
        let client = scenery_core::http::blocking_client_builder()
            .user_agent("Scenery")
            .connect_timeout(std::time::Duration::from_secs(10))
            .timeout(std::time::Duration::from_secs(120))
            .redirect(policy)
            .build()?;
        Ok(Self { endpoints, client })
    }

    fn get(
        &self,
        url: &str,
        accept: Option<&str>,
    ) -> Result<reqwest::blocking::Response, FetchError> {
        let parsed = Url::parse(url).map_err(|e| FetchError::Network(e.to_string()))?;
        if !self.endpoints.is_allowed(&parsed) {
            return Err(FetchError::HostNotAllowed(
                parsed.host_str().unwrap_or("?").to_string(),
            ));
        }
        let mut req = self.client.get(parsed);
        if let Some(a) = accept {
            req = req.header(reqwest::header::ACCEPT, a);
        }
        let resp = req.send().map_err(map_send_error)?;
        check_status(&resp)?;
        Ok(resp)
    }
}

fn map_send_error(e: reqwest::Error) -> FetchError {
    let mut src: Option<&(dyn std::error::Error + 'static)> = Some(&e);
    while let Some(s) = src {
        if let Some(r) = s.downcast_ref::<RedirectRefused>() {
            return FetchError::HostNotAllowed(r.0.clone());
        }
        src = s.source();
    }
    FetchError::Network(e.to_string())
}

fn check_status(resp: &reqwest::blocking::Response) -> Result<(), FetchError> {
    let status = resp.status();
    if status == StatusCode::OK {
        return Ok(());
    }
    if status == StatusCode::NOT_FOUND {
        return Err(FetchError::RepoNotFound);
    }
    let header = |name: &str| resp.headers().get(name).and_then(|v| v.to_str().ok());
    let exhausted = header("x-ratelimit-remaining") == Some("0");
    if status == StatusCode::TOO_MANY_REQUESTS || (status == StatusCode::FORBIDDEN && exhausted) {
        let reset_at = header("x-ratelimit-reset")
            .and_then(|v| v.trim().parse::<i64>().ok())
            .and_then(|t| time::OffsetDateTime::from_unix_timestamp(t).ok())
            .and_then(|d| {
                d.format(&time::format_description::well_known::Rfc3339)
                    .ok()
            });
        return Err(FetchError::RateLimited { reset_at });
    }
    Err(FetchError::Http(status.as_u16()))
}

fn is_sha(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl RepoFetcher for GithubFetcher {
    fn pin(&self, repo: &RepoRef) -> Result<String, FetchError> {
        let url = format!(
            "{}/repos/{}/{}/commits/HEAD",
            self.endpoints.api, repo.owner, repo.repo
        );
        let resp = self.get(&url, Some("application/vnd.github.sha"))?;
        let status = resp.status().as_u16();
        let body = resp
            .text()
            .map_err(|e| FetchError::Network(e.to_string()))?;
        let sha = body.trim();
        if is_sha(sha) {
            Ok(sha.to_string())
        } else {
            Err(FetchError::Http(status))
        }
    }

    fn download(&self, repo: &RepoRef, commit: &str, to: &Path) -> Result<u64, FetchError> {
        if !is_sha(commit) {
            return Err(FetchError::Unsafe("commit is not a full sha".into()));
        }
        let url = format!(
            "{}/{}/{}/tar.gz/{}",
            self.endpoints.codeload, repo.owner, repo.repo, commit
        );
        let mut resp = self.get(&url, None)?;
        if resp
            .content_length()
            .is_some_and(|n| n > MAX_REPO_DOWNLOAD_BYTES)
        {
            return Err(FetchError::TooLarge);
        }
        let result = (|| {
            let mut out = fs::File::create(to).map_err(|e| FetchError::Network(e.to_string()))?;
            let mut buf = [0u8; 65536];
            let mut total = 0u64;
            loop {
                let n = resp
                    .read(&mut buf)
                    .map_err(|e| FetchError::Network(e.to_string()))?;
                if n == 0 {
                    break;
                }
                total += n as u64;
                if total > MAX_REPO_DOWNLOAD_BYTES {
                    return Err(FetchError::TooLarge);
                }
                out.write_all(&buf[..n])
                    .map_err(|e| FetchError::Network(e.to_string()))?;
            }
            Ok(total)
        })();
        if result.is_err() {
            let _ = fs::remove_file(to);
        }
        result
    }
}

#[cfg(test)]
#[path = "fetch_tests.rs"]
mod tests;
