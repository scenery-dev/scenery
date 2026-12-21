//! Guard: outside `scenery-ipc`, production code reaches the daemon only
//! through this crate. No `src` file of another crate names a Unix socket
//! type or module (see [`FORBIDDEN`]); test-only files `*_tests.rs` and
//! `tests.rs` are exempt.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

/// Names that mean a direct Unix socket (std or tokio).
const FORBIDDEN: &[&str] = &[
    "UnixStream",
    "UnixListener",
    "UnixSocket",
    "UnixDatagram",
    "os::unix::net",
];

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

fn is_test_file(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    name == "tests.rs" || name.ends_with("_tests.rs")
}

#[test]
fn no_crate_but_scenery_ipc_names_unix_sockets() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut offenders = Vec::new();
    for entry in std::fs::read_dir(crates).unwrap() {
        let krate = entry.unwrap().path();
        if krate.file_name().is_some_and(|n| n == "scenery-ipc") {
            continue;
        }
        let src = krate.join("src");
        if !src.is_dir() {
            continue;
        }
        let mut files = Vec::new();
        rust_files(&src, &mut files);
        for file in files {
            if is_test_file(&file) {
                continue;
            }
            let text = std::fs::read_to_string(&file).unwrap();
            for (n, line) in text.lines().enumerate() {
                if FORBIDDEN.iter().any(|name| line.contains(name)) {
                    offenders.push(format!("{}:{}: {}", file.display(), n + 1, line.trim()));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "use scenery-ipc instead of Unix sockets directly:\n{}",
        offenders.join("\n")
    );
}
