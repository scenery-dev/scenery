//! `put_back` tests that run on Windows: a throwaway home and state dir
//! (`HomeOverride`), never the real ones.

#![allow(clippy::unwrap_used)]

use super::*;
use crate::managed_paths::ENV_MUTEX;

#[test]
fn quarantine_provenance_is_keyed_by_the_stored_form() {
    let _lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let home = scenery_core::path_key::canonical(tmp.path())
        .unwrap()
        .join("home");
    fs::create_dir_all(&home).unwrap();
    let _home = scenery_core::home::HomeOverride::set(&home);
    let root = camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap();
    let state = AppState::bootstrap_in(root).unwrap();
    let skill_dir = home.join(".agents").join("skills").join("x");
    let root = quarantine_root().unwrap();
    let copy = root.join("20261226T000000Z").join("skill").join("x");
    let back = copy.to_string_lossy().to_string();
    let slashed = back.replace('\\', "/");
    let original = skill_dir.to_string_lossy().replace('\\', "/");
    let origin = Origin {
        original_path: original,
        kind: "skill".into(),
        slug: "x".into(),
        current_hash: "h".into(),
        tree_hash: Some("t".into()),
        installation_id: None,
        origin: None,
        skill_id: None,
        skill_uuid: None,
        quarantined_at_ns: 1,
    };
    save_provenance(&state, Path::new(&slashed), &origin).unwrap();

    let rows = load_provenance(&state, "skill", "x").unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0.to_string_lossy(), back, "kept in the stored form");
    assert_eq!(
        rows[0].1.original_path,
        skill_dir.to_string_lossy(),
        "the original path is stored normalised too"
    );

    // Put-back's lookups with '\' (and another case) find the row.
    fs::create_dir_all(&copy).unwrap();
    assert!(!unrecorded_copy_exists(&state, &root, "skill", "x"));
    forget_provenance(&state, Path::new(&back.to_uppercase()));
    assert!(load_provenance(&state, "skill", "x").unwrap().is_empty());
    assert!(unrecorded_copy_exists(&state, &root, "skill", "x"));
}
