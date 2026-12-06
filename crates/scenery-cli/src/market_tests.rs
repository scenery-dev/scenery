#![allow(clippy::unwrap_used)]
use super::*;
use scenery_daemon::market::fetch::FetchError;
use std::cell::{Cell, RefCell};
use std::io::Write as _;

const C1: &str = "0123456789abcdef0123456789abcdef01234567";

fn tarball(files: &[(&str, &str)]) -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut b = tar::Builder::new(gz);
    for (name, body) in files {
        let mut h = tar::Header::new_gnu();
        h.set_size(body.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        b.append_data(&mut h, format!("r-top/{name}"), body.as_bytes())
            .unwrap();
    }
    b.into_inner().unwrap().finish().unwrap()
}

struct Fake {
    pin: RefCell<Result<String, FetchError>>,
    tar: Vec<u8>,
    pins: Cell<usize>,
}

impl Fake {
    fn ok() -> Self {
        Self {
            pin: RefCell::new(Ok(C1.into())),
            tar: tarball(&[(
                "skills/notes/SKILL.md",
                "---\nname: notes\ndescription: d\n---\nbody\n",
            )]),
            pins: Cell::new(0),
        }
    }
    fn failing(e: FetchError) -> Self {
        let f = Self::ok();
        *f.pin.borrow_mut() = Err(e);
        f
    }
}

impl RepoFetcher for Fake {
    fn pin(&self, _: &RepoRef) -> Result<String, FetchError> {
        self.pins.set(self.pins.get() + 1);
        self.pin.borrow().clone()
    }
    fn download(&self, _: &RepoRef, _: &str, to: &Path) -> Result<u64, FetchError> {
        std::fs::File::create(to)
            .unwrap()
            .write_all(&self.tar)
            .unwrap();
        Ok(self.tar.len() as u64)
    }
}

fn env(presence: RunnerPresence, base: &Path) -> MarketEnv {
    MarketEnv {
        euid: 501,
        home: base.join("home"),
        root: Utf8PathBuf::from_path_buf(base.join("data")).unwrap(),
        presence,
        endpoints: GithubEndpoints::github(),
    }
}

fn add_args(input: &str) -> MarketArgs {
    MarketArgs {
        command: MarketCommand::Add(InputArgs {
            input: input.into(),
            json: true,
        }),
    }
}

fn run(args: MarketArgs, env: &MarketEnv, f: &Fake) -> (i32, serde_json::Value) {
    let mut out = Vec::new();
    let code = run_to(args, env, f, &mut out).unwrap();
    let v = if out.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&out).unwrap()
    };
    (code, v)
}

fn list_args() -> MarketArgs {
    MarketArgs {
        command: MarketCommand::List(JsonArgs { json: true }),
    }
}

#[test]
fn add_json_envelope() {
    let t = tempfile::tempdir().unwrap();
    let e = env(RunnerPresence::None, t.path());
    let (code, v) = run(add_args("o/r"), &e, &Fake::ok());
    assert_eq!(code, 0);
    assert_eq!(v["schema"], 1);
    assert_eq!(v["command"], "add");
    assert_eq!(v["presence"], "none");
    assert_eq!(v["results"][0]["id"], "o/r");
    assert_eq!(v["results"][0]["result"], "added");
    assert_eq!(v["sources"][0]["id"], "o/r");
    assert_eq!(v["sources"][0]["commit"], C1);
    assert!(!v["sources"][0]["items"].as_array().unwrap().is_empty());
    let (code, v) = run(list_args(), &e, &Fake::ok());
    assert_eq!(code, 0);
    assert_eq!(v["command"], "list");
    assert_eq!(v["sources"][0]["id"], "o/r");
}

#[test]
fn bad_input_is_usage_exit_2_with_empty_stdout() {
    let t = tempfile::tempdir().unwrap();
    let e = env(RunnerPresence::None, t.path());
    let (code, v) = run(add_args("not a repo"), &e, &Fake::ok());
    assert_eq!(code, 2);
    assert!(v.is_null());
    assert!(!t.path().join("data").exists());
}

#[test]
fn full_runner_refuses_every_command() {
    let t = tempfile::tempdir().unwrap();
    let e = env(RunnerPresence::FullRunner, t.path());
    let ids = vec!["market:o/r:skill:skills/notes".to_string()];
    let all = [
        add_args("o/r"),
        list_args(),
        MarketArgs {
            command: MarketCommand::Refresh(SourceArgs {
                source: None,
                json: true,
            }),
        },
        MarketArgs {
            command: MarketCommand::Install(ItemArgs {
                ids: ids.clone(),
                accept_findings: false,
                json: true,
            }),
        },
        MarketArgs {
            command: MarketCommand::Update(ItemArgs {
                ids: ids.clone(),
                accept_findings: false,
                json: true,
            }),
        },
        MarketArgs {
            command: MarketCommand::Uninstall(ItemArgs {
                ids,
                accept_findings: false,
                json: true,
            }),
        },
        MarketArgs {
            command: MarketCommand::Remove(SourceArgs {
                source: Some("o/r".into()),
                json: true,
            }),
        },
    ];
    for args in all {
        let (code, v) = run(args, &e, &Fake::ok());
        assert_eq!(code, 2, "{v}");
        assert_eq!(v["results"][0]["result"], "refused", "{v}");
        assert_eq!(v["results"][0]["message"], FULL_RUNNER_MSG);
        assert_eq!(v["sources"], serde_json::json!([]));
        assert_eq!(v["presence"], "full_runner");
    }
    assert!(!t.path().join("data").exists());
}

#[test]
fn root_is_exit_2() {
    let t = tempfile::tempdir().unwrap();
    let mut e = env(RunnerPresence::None, t.path());
    e.euid = 0;
    let (code, v) = run(add_args("o/r"), &e, &Fake::ok());
    assert_eq!(code, 2);
    assert!(v.is_null());
    assert!(!t.path().join("data").exists());
}

#[test]
fn repo_not_found_exit_1() {
    let t = tempfile::tempdir().unwrap();
    let e = env(RunnerPresence::None, t.path());
    let (code, v) = run(
        add_args("o/r"),
        &e,
        &Fake::failing(FetchError::RepoNotFound),
    );
    assert_eq!(code, 1);
    assert_eq!(v["results"][0]["result"], "repo_not_found");
    assert_eq!(
        v["results"][0]["message"],
        "No public GitHub repository at o/r. It may be private; private repos need Scenery for Teams."
    );
}

#[test]
fn rate_limited_exit_1_names_reset_time() {
    let t = tempfile::tempdir().unwrap();
    let e = env(RunnerPresence::None, t.path());
    let f = Fake::failing(FetchError::RateLimited {
        reset_at: Some("2025-12-06T05:46:40Z".into()),
    });
    let (code, v) = run(add_args("o/r"), &e, &f);
    assert_eq!(code, 1);
    assert_eq!(v["results"][0]["result"], "rate_limited");
    assert_eq!(
        v["results"][0]["message"],
        "GitHub's limit for requests without sign-in is used up. Try again after 05:46 UTC."
    );
    let f = Fake::failing(FetchError::RateLimited { reset_at: None });
    let (_, v) = run(add_args("o/r"), &e, &f);
    assert!(v["results"][0]["message"]
        .as_str()
        .unwrap()
        .ends_with("Try again in an hour."));
}

#[test]
fn too_large_is_failed_with_the_plain_message() {
    let t = tempfile::tempdir().unwrap();
    let e = env(RunnerPresence::None, t.path());
    let (code, v) = run(add_args("o/r"), &e, &Fake::failing(FetchError::TooLarge));
    assert_eq!(code, 1);
    assert_eq!(v["results"][0]["result"], "failed");
    assert_eq!(
        v["results"][0]["message"],
        "This repository is too large for Scenery (over 50 MB, 2000 files or 200 MB unpacked)."
    );
}

#[test]
fn list_with_nothing_creates_nothing() {
    let t = tempfile::tempdir().unwrap();
    let e = env(RunnerPresence::None, t.path());
    let (code, v) = run(list_args(), &e, &Fake::ok());
    assert_eq!(code, 0);
    assert_eq!(v["sources"], serde_json::json!([]));
    assert_eq!(v["results"], serde_json::json!([]));
    assert!(!t.path().join("data").exists());
}

#[test]
fn second_command_while_locked_fails() {
    let t = tempfile::tempdir().unwrap();
    let e = env(RunnerPresence::None, t.path());
    let _held = store::try_lock(e.root.as_std_path()).unwrap().unwrap();
    let (code, v) = run(add_args("o/r"), &e, &Fake::ok());
    assert_eq!(code, 1);
    assert_eq!(v["results"][0]["result"], "failed");
    assert_eq!(
        v["results"][0]["message"],
        "Another Scenery command is running; try again in a moment."
    );
}

#[test]
fn refresh_and_remove_manage_linked_sources() {
    let t = tempfile::tempdir().unwrap();
    let e = env(RunnerPresence::None, t.path());
    let f = Fake::ok();
    run(add_args("o/r"), &e, &f);
    let refresh = |source: Option<&str>| MarketArgs {
        command: MarketCommand::Refresh(SourceArgs {
            source: source.map(String::from),
            json: true,
        }),
    };
    let (code, v) = run(refresh(None), &e, &f);
    assert_eq!(code, 0);
    assert_eq!(v["results"][0]["result"], "up_to_date");
    let (_, v) = run(refresh(Some("x/y")), &e, &f);
    assert_eq!(v["results"][0]["result"], "not_found");
    let remove = |s: &str| MarketArgs {
        command: MarketCommand::Remove(SourceArgs {
            source: Some(s.into()),
            json: true,
        }),
    };
    let pins = f.pins.get();
    let (code, v) = run(remove("o/r"), &e, &f);
    assert_eq!(code, 0);
    assert_eq!(v["results"][0]["result"], "removed");
    assert_eq!(v["sources"], serde_json::json!([]));
    assert_eq!(f.pins.get(), pins, "remove makes no request");
    let (_, v) = run(remove("o/r"), &e, &f);
    assert_eq!(v["results"][0]["result"], "not_found");
}

#[test]
fn installing_an_unknown_item_is_not_found() {
    let t = tempfile::tempdir().unwrap();
    let e = env(RunnerPresence::None, t.path());
    let args = MarketArgs {
        command: MarketCommand::Install(ItemArgs {
            ids: vec!["market:o/r:skill:x".into()],
            accept_findings: false,
            json: true,
        }),
    };
    let (code, v) = run(args, &e, &Fake::ok());
    assert_eq!(code, 0);
    assert_eq!(v["results"][0]["result"], "not_found");
    assert!(!t.path().join("data").exists());
}
