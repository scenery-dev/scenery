//! The binary on a platform that is not Windows.

#![allow(clippy::unwrap_used)]

#[cfg(unix)]
#[test]
fn non_windows_main_exits_2() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_scenery-agent"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr).trim(),
        "scenery-agent runs on Windows only"
    );
    assert!(out.stdout.is_empty());
}
