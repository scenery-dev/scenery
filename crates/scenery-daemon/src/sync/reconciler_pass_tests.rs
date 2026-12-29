//! The snapshot pass reads `state.db` through one connection: its cost does
//! not grow with the number of skills, and a mapping it writes is seen by its
//! own later lookups.
#![allow(clippy::unwrap_used)]

use super::{build_derived_events_blocking, localize_skill_names};
use crate::db_open_counter::OpenCounter;
use crate::sync::sse_client::{InstallationRecord, SyncEvent};
use camino::Utf8PathBuf;
use rusqlite::Connection;
use scenery_core::state::AppState;
use uuid::Uuid;

fn temp_root(label: &str) -> Utf8PathBuf {
    let token = scenery_core::safe_copy::unique_token();
    Utf8PathBuf::from_path_buf(std::env::temp_dir().join(format!("vh-pass-{label}-{token}")))
        .unwrap()
}

fn record(skill_id: &str, local_slug: Option<&str>, iid: Uuid) -> InstallationRecord {
    InstallationRecord {
        installation_id: iid,
        skill_id: skill_id.to_string(),
        version: "1.0.0".to_string(),
        state: "installed".to_string(),
        source: None,
        local_slug: local_slug.map(str::to_string),
        authorship: None,
        branch_state: None,
        base_version: None,
        desired_at: None,
    }
}

/// `n` installed skills, every second one an own private skill kept under
/// another folder name, each with its install row, its `active` link and its
/// marker row; and the snapshot that says all of them are installed as they
/// are (steady state: nothing to do).
fn world(state: &AppState, n: usize) -> Vec<InstallationRecord> {
    let conn = Connection::open(&state.db_path).unwrap();
    let mut records = Vec::new();
    for i in 0..n {
        let iid = Uuid::new_v4();
        let (registry_id, folder) = if i % 2 == 0 {
            (format!("cat-{i}"), format!("cat-{i}"))
        } else {
            (format!("adam~own-{i}"), format!("own-{i}"))
        };
        let install_root = state.root_dir.join("skills").join(&folder);
        let version_dir = install_root.join("versions").join("1.0.0");
        std::fs::create_dir_all(version_dir.as_std_path()).unwrap();
        scenery_core::links::set_active(
            version_dir.as_std_path(),
            install_root.join("active").as_std_path(),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO installed_skills \
             (skill_id, active_version, install_root, current_status, deactivated, installation_id) \
             VALUES (?1, '1.0.0', ?2, 'active', 0, ?3)",
            rusqlite::params![folder, install_root.as_str(), iid.to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO managed_path_markers \
             (path, kind, slug, installation_id, source_sha256, migrated_at) \
             VALUES (?1, 'skill', ?2, ?3, 'h', '0')",
            rusqlite::params![
                state
                    .root_dir
                    .join("home/.agents/skills")
                    .join(&folder)
                    .as_str(),
                folder,
                iid.to_string()
            ],
        )
        .unwrap();
        let slug = (registry_id != folder).then_some(folder.as_str());
        if let Some(f) = slug {
            state.record_skill_local_name(&registry_id, f).unwrap();
        }
        let mut r = record(&registry_id, slug, iid);
        r.authorship = Some(if slug.is_some() { "own" } else { "catalog" }.to_string());
        r.base_version = Some("1.0.0".to_string());
        records.push(r);
    }
    records
}

/// One steady-state snapshot pass (localize the names, then diff), returning
/// how many connections it opened on `state.db` and how many write
/// transactions it committed there.
fn one_pass(n: usize) -> (usize, usize) {
    let root = temp_root(&format!("opens-{n}"));
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    let installations = world(&state, n);
    let snapshot = SyncEvent::Snapshot {
        installations,
        mcp_installations: None,
        plugin_installations: vec![],
        revocations: None,
        org_policy: None,
        org_id: None,
    };
    // A first pass settles anything a first sight writes; the second is the
    // steady state measured.
    let warm = match localize_skill_names(snapshot.clone(), &state) {
        SyncEvent::Snapshot { installations, .. } => installations,
        other => panic!("unexpected {other:?}"),
    };
    let _ = build_derived_events_blocking(warm, &state);

    let counter = OpenCounter::watch(root.as_std_path());
    let installations = match localize_skill_names(snapshot, &state) {
        SyncEvent::Snapshot { installations, .. } => installations,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(installations.len(), n, "every record is kept");
    let events = build_derived_events_blocking(installations, &state);
    assert!(
        events.is_empty(),
        "steady state derives nothing: {events:?}"
    );
    let counted = (counter.count(), counter.commits());
    drop(counter);
    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
    counted
}

#[test]
fn a_snapshot_pass_opens_state_db_a_fixed_number_of_times_whatever_the_skill_count() {
    let (small, _) = one_pass(5);
    let (large, _) = one_pass(25);
    assert_eq!(
        small, large,
        "opens per pass grew with the skill count: {small} for 5 skills, {large} for 25"
    );
    assert!(large <= 4, "a pass opened state.db {large} times");
}

#[test]
fn a_mapping_written_mid_pass_is_seen_by_a_later_lookup_in_the_same_pass() {
    let root = temp_root("mid-pass");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    // The first record carries the mapping; the second (an older install
    // of the same skill, deactivated) names the same registry id without
    // one, so only the mapping written by the first record in this very pass
    // can send it to folder `notes`.
    let iid = Uuid::new_v4();
    let mut older = record("adam~notes", None, Uuid::new_v4());
    older.state = "deactivated".to_string();
    let snapshot = SyncEvent::Snapshot {
        installations: vec![record("adam~notes", Some("notes"), iid), older],
        mcp_installations: None,
        plugin_installations: vec![],
        revocations: None,
        org_policy: None,
        org_id: None,
    };
    match localize_skill_names(snapshot, &state) {
        SyncEvent::Snapshot { installations, .. } => {
            let names: Vec<&str> = installations.iter().map(|r| r.skill_id.as_str()).collect();
            assert_eq!(names, ["notes", "notes"]);
        }
        other => panic!("unexpected {other:?}"),
    }
    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}

#[test]
fn a_steady_state_pass_writes_nothing_to_state_db() {
    let (_, small) = one_pass(5);
    let (_, large) = one_pass(25);
    // The one transaction left is the device-uninstall outbox settle, one per
    // snapshot whatever its size (a kill-switch path: kept as it is).
    assert_eq!(
        (small, large),
        (1, 1),
        "a pass over unchanged records committed {small} writes for 5 skills, {large} for 25"
    );
}

#[test]
fn a_snapshot_that_changes_who_owns_a_skill_is_still_recorded() {
    let root = temp_root("authorship");
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    let mut installations = world(&state, 2);
    let _ = build_derived_events_blocking(installations.clone(), &state);
    let read = |id: &str| -> (Option<String>, Option<String>) {
        Connection::open(&state.db_path)
            .unwrap()
            .query_row(
                "SELECT authorship, base_version FROM skill_local_state WHERE skill_id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
    };
    assert_eq!(
        read("cat-0"),
        (Some("catalog".into()), Some("1.0.0".into()))
    );
    installations[0].authorship = Some("own".to_string());
    installations[0].base_version = Some("1.1.0".to_string());
    let _ = build_derived_events_blocking(installations, &state);
    assert_eq!(read("cat-0"), (Some("own".into()), Some("1.1.0".into())));
    let _ = scenery_core::fs_retry::remove_dir_all(root.as_std_path());
}
