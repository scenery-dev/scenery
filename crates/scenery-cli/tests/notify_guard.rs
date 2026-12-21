//! A test harness that runs the built `scenery` binary must turn the Mac app's
//! change notification off (`SCENERY_NO_NOTIFY`, read by debug builds), or a
//! test run on a Mac can post a real `dev.scenery.agent.changed`. This fails
//! for any harness that execs the binary and neither sets it nor is listed
//! below as one that cannot post.
//!
//! The binary posts only from a daemon tick or a sign-in change (save, clear
//! or revoke). The harnesses listed here run read-only commands (inventory,
//! status, scan, signing, local and market) and so cannot. The ignored manual
//! m* acceptance tests exec `target/release` binaries, which do not read the
//! variable by design.
#![allow(clippy::unwrap_used)]

const CANNOT_POST: &[&str] = &[
    "inventory_footprint.rs",
    "local_footprint.rs",
    "market_footprint.rs",
    "restore_acceptance.rs",
    "scan_footprint.rs",
    "scan_login_signal.rs",
    "scan_token_cli.rs",
    "signing_cli.rs",
    "status_footprint.rs",
    "sync_status_footprint.rs",
    // Built and run on Windows only (`#![cfg(windows)]`): no Mac app there.
    "windows_not_ready.rs",
];

#[test]
fn every_harness_that_execs_the_binary_silences_the_notification() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut missing = Vec::new();
    let mut seen = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if !name.ends_with(".rs") || name == "notify_guard.rs" {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        if !text.contains("env!(\"CARGO_BIN_EXE_scenery\")") {
            continue;
        }
        seen += 1;
        if !text.contains("SCENERY_NO_NOTIFY") && !CANNOT_POST.contains(&name.as_str()) {
            missing.push(name);
        }
    }
    assert!(seen > 5, "the guard found no harnesses: {seen}");
    assert!(
        missing.is_empty(),
        "these harnesses exec the binary without SCENERY_NO_NOTIFY: {missing:?}"
    );
}
