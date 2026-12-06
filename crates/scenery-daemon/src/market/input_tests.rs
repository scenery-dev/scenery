#![allow(clippy::unwrap_used)]
use super::*;

#[test]
fn parses_supported_forms() {
    for raw in [
        "owner/repo",
        "https://github.com/owner/repo",
        "https://github.com/owner/repo/",
        "https://github.com/owner/repo.git",
        "github.com/owner/repo",
        "http://github.com/owner/repo",
        "https://github.com/owner/repo/tree/main/skills/x",
        "git@github.com:owner/repo.git",
        "/plugin marketplace add owner/repo",
        "  /plugin marketplace add https://github.com/owner/repo  ",
    ] {
        assert_eq!(parse_repo_input(raw).unwrap().id(), "owner/repo", "{raw}");
    }
}

#[test]
fn id_is_lowercase_and_url_is_github() {
    let r = parse_repo_input("Owner/Repo").unwrap();
    assert_eq!(
        (r.id(), r.url()),
        ("owner/repo".into(), "https://github.com/owner/repo".into())
    );
}

#[test]
fn rejects_other_hosts_and_junk() {
    assert_eq!(
        parse_repo_input("https://gitlab.com/o/r"),
        Err(InputError::NotGithub)
    );
    assert_eq!(parse_repo_input(""), Err(InputError::Empty));
    for raw in [
        "",
        "owner",
        "owner/repo/extra words",
        "o/..",
        "../r",
        "-o/r",
        "o/r?x=1",
        "owner/repo/extra",
    ] {
        assert!(parse_repo_input(raw).is_err(), "{raw}");
    }
}
