//! The tree hash is the same on every platform.
//!
//! `fixtures/tree_hash/vectors.json` was generated once on macOS from the
//! Unix tree hash at commit a8fd49f, before the Windows hashing changed, by a
//! throwaway generator that is not kept (so nothing can silently regenerate
//! the expectations). Every platform must reproduce each hash byte for byte:
//! a failure means the hashing changed, not that the vectors are stale.
#![allow(clippy::unwrap_used)]

use base64::Engine;
use scenery_core::{exec_bit, home::HomeOverride, skill_tree};
use std::fs;

static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn golden_tree_hashes_match() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let home = tempfile::tempdir().unwrap();
    let _over = HomeOverride::set(home.path());
    // Windows keeps the bits that differ from the `#!` rule in state.db.
    #[cfg(windows)]
    scenery_core::state::AppState::bootstrap().unwrap();

    let all: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/tree_hash/vectors.json")).unwrap();
    let vectors = all.as_array().unwrap();
    assert_eq!(vectors.len(), 12);
    let mut failures = Vec::new();
    for v in vectors {
        let name = v["name"].as_str().unwrap();
        let root = home.path().join("trees").join(name);
        fs::create_dir_all(&root).unwrap();
        for d in v["dirs"].as_array().unwrap() {
            fs::create_dir_all(root.join(d.as_str().unwrap())).unwrap();
        }
        for f in v["files"].as_array().unwrap() {
            let p = root.join(f["path"].as_str().unwrap());
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(f["content_b64"].as_str().unwrap())
                .unwrap();
            fs::write(&p, bytes).unwrap();
            exec_bit::set_executable(&p, f["exec"].as_bool().unwrap()).unwrap();
        }
        let got = skill_tree::survey(&root).unwrap().tree_hash;
        let got_full = skill_tree::survey_full(&root).unwrap().tree_hash;
        if got != v["expected_tree_hash"].as_str().unwrap() {
            failures.push(format!("{name}: survey {got}"));
        }
        if got_full != v["expected_full_tree_hash"].as_str().unwrap() {
            failures.push(format!("{name}: survey_full {got_full}"));
        }
    }
    exec_bit::before_change(home.path());
    assert!(
        failures.is_empty(),
        "hashes differ:\n{}",
        failures.join("\n")
    );
}
