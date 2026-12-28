//! The revoke-sweep fingerprint on Windows: it sees what a rewrite with its
//! mtime put back, a file renamed over another or a swapped junction leave
//! behind, it holds over an untouched tree, and a sweep the Windows client
//! config gate held is never remembered as done.
//!
//! Every test points the walk at a temp home (`HomeOverride`):
//! `dirs::home_dir` reads the profile folder whatever `HOME` says, and tests
//! never touch the real profile. Nothing here writes outside temp folders.
#![allow(clippy::unwrap_used)]

use crate::sync::revoke_sweep::{
    applied, has_sweep, is_applied, opens_itself, plan, stat_text_for_test, walk_world_for_test,
    world_digests_with, Unseen,
};
use crate::sync::sse_client::{RevocationRecord, SyncEvent};
use scenery_core::revocation::{self, RevocationEntry};
use scenery_core::state::AppState;
use scenery_mcp::aggregator::BackendRegistry;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// A temp home for the walk, put back on drop. Holds the crate's
/// environment lock for its whole life.
struct TempHome {
    _home: scenery_core::home::HomeOverride,
    dir: tempfile::TempDir,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl TempHome {
    fn new() -> Self {
        let lock = crate::managed_paths::ENV_MUTEX
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        TempHome {
            _home: scenery_core::home::HomeOverride::set(dir.path()),
            dir,
            _lock: lock,
        }
    }
    fn path(&self) -> &Path {
        self.dir.path()
    }
}

fn new_state() -> (tempfile::TempDir, Arc<AppState>) {
    let tmp = tempfile::tempdir().unwrap();
    let root = camino::Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
    (tmp, Arc::new(AppState::bootstrap_in(root).unwrap()))
}

fn digests(root: &Path) -> Vec<(String, String)> {
    world_digests_with(root, 100_000, Duration::from_secs(2))
}

fn never_capped(d: &[(String, String)]) {
    assert!(
        d.iter().all(|(k, _)| k != "walk limit"),
        "the walk saw everything (NTFS, nothing unreadable): {d:?}"
    );
}

/// `|attributes|len|last_write|change_time|volume:file_id`, split.
fn fields(p: &Path) -> Vec<String> {
    stat_text_for_test(p)
        .split('|')
        .skip(1)
        .map(str::to_string)
        .collect()
}

fn set_mtime(p: &Path, t: SystemTime) {
    std::fs::File::options()
        .write(true)
        .open(p)
        .unwrap()
        .set_modified(t)
        .unwrap();
}

fn skill_md(root: &Path) -> PathBuf {
    let dir = root.join("skills").join("x");
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("SKILL.md");
    std::fs::write(&f, "aaaa").unwrap();
    f
}

#[test]
fn rewrite_with_restored_mtime_changes_the_digest() {
    let _home = TempHome::new();
    let root = tempfile::tempdir().unwrap();
    let f = skill_md(root.path());
    let old = SystemTime::now() - Duration::from_secs(86_400);
    set_mtime(&f, old);
    let before = fields(&f);
    let d1 = digests(root.path());
    never_capped(&d1);
    std::thread::sleep(Duration::from_millis(50));
    std::fs::write(&f, "bbbb").unwrap();
    set_mtime(&f, old);
    let after = fields(&f);
    assert_eq!(after[1], before[1], "same size");
    assert_eq!(after[2], before[2], "last write put back");
    assert_ne!(after[3], before[3], "ChangeTime moved");
    assert_eq!(after[4], before[4], "same file");
    let d2 = digests(root.path());
    assert_ne!(d2, d1, "the rewrite is seen");
}

#[test]
fn an_untouched_tree_keeps_its_digest() {
    let _home = TempHome::new();
    let root = tempfile::tempdir().unwrap();
    skill_md(root.path());
    let d1 = digests(root.path());
    never_capped(&d1);
    assert_eq!(digests(root.path()), d1);
}

#[test]
fn a_file_renamed_over_another_with_its_mtime_put_back_is_seen() {
    let _home = TempHome::new();
    let root = tempfile::tempdir().unwrap();
    let f = skill_md(root.path());
    let old = SystemTime::now() - Duration::from_secs(86_400);
    set_mtime(&f, old);
    let before = fields(&f);
    let d1 = digests(root.path());
    let tmp = root.path().join("other.md");
    std::fs::write(&tmp, "bbbb").unwrap();
    set_mtime(&tmp, old);
    std::fs::rename(&tmp, &f).unwrap();
    assert_ne!(fields(&f)[4], before[4], "a new file id");
    assert_ne!(digests(root.path()), d1);
}

/// `mklink /J`: a junction needs no privilege (a symlink would).
fn junction(link: &Path, target: &Path) {
    let st = std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(st.success(), "mklink /J");
}

#[test]
fn a_junction_swapped_to_an_identical_tree_is_seen() {
    let home = TempHome::new();
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("skills")).unwrap();
    let old = SystemTime::now() - Duration::from_secs(86_400);
    for side in ["a", "b"] {
        let d = home.path().join("dotfiles").join(side).join("x");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("SKILL.md"), "same").unwrap();
        set_mtime(&d.join("SKILL.md"), old);
    }
    std::fs::create_dir_all(home.path().join(".agents")).unwrap();
    let link = home.path().join(".agents").join("skills");
    junction(&link, &home.path().join("dotfiles").join("a"));
    let d1 = digests(root.path());
    never_capped(&d1);
    assert_eq!(digests(root.path()), d1, "a junction alone is stable");
    std::fs::remove_dir(&link).unwrap();
    junction(&link, &home.path().join("dotfiles").join("b"));
    assert_ne!(digests(root.path()), d1, "the swapped junction is seen");
}

/// Scenery's own Claude Code entry on Windows is a junction
/// (`links::create_dir_link`) to the real copy in `~/.agents/skills`: over an
/// untouched home the digest holds (the junction is not a refused link and
/// not an unreadable entry, so the sweep stays efficient), and an edit inside
/// the real copy is seen through the junction, hashed once.
#[test]
fn scenerys_own_junctions_keep_the_digest_steady() {
    let home = TempHome::new();
    let (_t, state) = new_state();
    let real = home.path().join(".agents").join("skills").join("x");
    std::fs::create_dir_all(&real).unwrap();
    let md = real.join("SKILL.md");
    std::fs::write(&md, "---\nname: x\n---\n").unwrap();
    let claude = home.path().join(".claude").join("skills");
    std::fs::create_dir_all(&claude).unwrap();
    let link = claude.join("x");
    scenery_core::links::create_dir_link(&real, &link).unwrap();
    assert!(
        scenery_core::links::points_at(&link, &real),
        "a junction to the copy"
    );
    let root = state.root_dir.as_std_path();
    let d1 = digests(root);
    never_capped(&d1);
    assert_eq!(digests(root), d1, "Scenery's own junction keeps the digest");
    let (_, unseen) = walk_world_for_test(root);
    assert!(unseen.is_empty(), "{unseen:?}");
    std::thread::sleep(Duration::from_millis(50));
    std::fs::write(&md, "---\nname: x\n---\nedited\n").unwrap();
    let d2 = digests(root);
    assert_ne!(d2, d1, "an edit in the real copy is seen");
    // In each root's own digest. The junction itself did not change, so the
    // Claude Code root changes only because the walk follows it (a walk that
    // skipped it would keep that root steady). The copy is hashed once per
    // walk (`Walk::visited`, the duplicate guard): the Claude Code root is
    // walked first and reaches it through the junction, so the copy's own
    // root does not hash it a second time and stays steady.
    let of = |d: &[(String, String)], root: &Path| {
        // The watched list joins `.claude/skills` with a forward slash.
        let key = root.display().to_string();
        d.iter()
            .find(|(k, _)| k.replace('/', "\\") == key)
            .map(|(_, v)| v.clone())
            .unwrap_or_else(|| panic!("{key} is not watched: {d:?}"))
    };
    let agents = home.path().join(".agents").join("skills");
    assert_ne!(
        of(&d2, &claude),
        of(&d1, &claude),
        "followed through the junction"
    );
    assert_eq!(of(&d2, &agents), of(&d1, &agents), "hashed once, not twice");
}

fn entry(key: &str) -> RevocationEntry {
    RevocationEntry {
        artifact_type: "skill".into(),
        artifact_key: key.into(),
        version: None,
    }
}

fn pass(state: &AppState, list: &[RevocationEntry]) -> (Vec<bool>, u64) {
    let p = plan(state, list, &vec![true; list.len()]);
    (p.due, p.generation)
}

fn finish(state: &AppState, gen: u64, list: &[RevocationEntry], ok: &[usize]) {
    for i in ok {
        let e = &list[*i];
        applied(
            state,
            gen,
            &e.artifact_type,
            &e.artifact_key,
            e.version.as_deref(),
        );
    }
}

fn clean_pass(state: &AppState, list: &[RevocationEntry]) -> Vec<bool> {
    let (due, gen) = pass(state, list);
    let all: Vec<usize> = (0..list.len()).collect();
    finish(state, gen, list, &all);
    due
}

#[test]
fn a_change_in_the_home_after_a_clean_sweep_is_swept() {
    let home = TempHome::new();
    let (_t, state) = new_state();
    let list = [entry("a")];
    clean_pass(&state, &list);
    assert_eq!(clean_pass(&state, &list), vec![false]);
    std::fs::create_dir_all(home.path().join(".agents").join("skills").join("a")).unwrap();
    assert_eq!(
        clean_pass(&state, &list),
        vec![true],
        "a revoked name came back"
    );
}

async fn dispatch(event: SyncEvent, state: &Arc<AppState>) {
    let sem = Arc::new(tokio::sync::Semaphore::new(4));
    let locks: super::SkillLockMap =
        Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    let stats = Arc::new(std::sync::Mutex::new(super::ReconcilerStats::default()));
    let mut tasks: tokio::task::JoinSet<bool> = tokio::task::JoinSet::new();
    let (tx, _rx) = tokio::sync::broadcast::channel(16);
    super::dispatch_event(
        event,
        state,
        "http://127.0.0.1:9",
        &sem,
        &locks,
        &stats,
        &mut tasks,
        &Arc::new(BackendRegistry::new()),
        tx,
        None,
    )
    .await;
    while let Some(res) = tasks.join_next().await {
        assert!(res.is_ok(), "reconciler task must not panic");
    }
}

fn snapshot(keys: &[(&str, &str)]) -> SyncEvent {
    SyncEvent::Snapshot {
        installations: vec![],
        mcp_installations: None,
        plugin_installations: vec![],
        revocations: Some(
            keys.iter()
                .map(|(t, k)| RevocationRecord {
                    artifact_type: (*t).to_string(),
                    artifact_key: (*k).to_string(),
                    version: None,
                    signed: None,
                })
                .collect(),
        ),
        org_policy: None,
        org_id: None,
    }
}

/// The real gate: on Windows `dispatch_event` holds an MCP or plugin
/// teardown (`require_client_config_ready`, it edits a client config), so a
/// snapshot only records those revocations and never marks them applied:
/// each stays due on every later sweep until the Clients plan opens the gate.
#[tokio::test(flavor = "current_thread")]
async fn an_mcp_revoke_held_by_the_config_gate_stays_due() {
    let _home = TempHome::new();
    let (_t, state) = new_state();
    assert!(scenery_core::platform::require_client_config_ready("test").is_err());
    let listed = [("mcp_server", "a"), ("mcp_server", "b")];
    dispatch(snapshot(&listed), &state).await;
    dispatch(snapshot(&listed), &state).await;
    let mcp = |k: &str| RevocationEntry {
        artifact_type: "mcp_server".into(),
        artifact_key: k.into(),
        version: None,
    };
    let list = [mcp("a"), mcp("b")];
    for e in &list {
        assert!(
            revocation::is_revoked(&state, &e.artifact_type, &e.artifact_key, None).unwrap(),
            "{} recorded",
            e.artifact_key
        );
        assert!(!is_applied(&state, &e.artifact_key, &e.artifact_type, None));
    }
    assert!(has_sweep(&state), "the snapshot ran the sweep");
    let seen = crate::sync::revoke_gate::entries_already_cached(&state, &list);
    assert_eq!(seen, vec![true, true], "both recorded");
    let p = plan(&state, &list, &seen);
    assert_eq!(p.due, vec![true, true], "a held teardown stays due");
}

/// `~/.claude.json` as a file symlink to a dotfiles copy (the build box is
/// elevated, so a symlink needs no developer mode): a same-size rewrite of
/// the target with its mtime put back is seen, because the link's target is
/// folded with the target's own change time and file id, never the link's.
#[test]
fn a_rewrite_behind_a_file_link_with_its_mtime_put_back_is_seen() {
    let home = TempHome::new();
    let (_tmp, state) = new_state();
    let dot = home.path().join("dotfiles");
    std::fs::create_dir_all(&dot).unwrap();
    let target = dot.join("claude.json");
    std::fs::write(&target, "{\"a\":1}").unwrap();
    let link = home.path().join(".claude.json");
    std::os::windows::fs::symlink_file(&target, &link).expect("file symlink (elevated box)");
    let old = SystemTime::now() - Duration::from_secs(86_400);
    set_mtime(&target, old);
    let own = fields(&link);
    assert_ne!(
        own[4],
        fields(&target)[4],
        "the link's own stat is the link"
    );
    let d1 = digests(state.root_dir.as_std_path());
    never_capped(&d1);
    std::thread::sleep(Duration::from_millis(50));
    std::fs::write(&target, "{\"a\":2}").unwrap();
    set_mtime(&target, old);
    assert_eq!(fields(&link), own, "the link itself did not change");
    assert_ne!(
        digests(state.root_dir.as_std_path()),
        d1,
        "the target's rewrite is seen"
    );
}

/// A link up to the home folder is refused: reported with its cause and
/// root, recorded for `scenery doctor`, and the record goes once it is gone.
#[test]
fn a_refused_link_is_reported_with_its_root_and_recorded_until_it_goes() {
    let home = TempHome::new();
    let (_tmp, state) = new_state();
    let skills = home.path().join(".claude").join("skills");
    std::fs::create_dir_all(&skills).unwrap();
    let up = skills.join("up");
    junction(&up, home.path());
    let (_, unseen) = walk_world_for_test(state.root_dir.as_std_path());
    assert_eq!(unseen, vec![(Unseen::RefusedLink, skills.clone())]);
    let list = vec![entry("a")];
    let _ = plan(&state, &list, &[true]);
    let raw = state
        .get_sync_state(crate::sync::REVOKE_SWEEP_MODE_KEY)
        .unwrap()
        .expect("full-sweep mode recorded");
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(v["causes"][0], Unseen::RefusedLink.words());
    assert_eq!(v["roots"], 1);
    std::fs::remove_dir(&up).unwrap();
    let (_, unseen) = walk_world_for_test(state.root_dir.as_std_path());
    assert!(unseen.is_empty(), "{unseen:?}");
    let _ = plan(&state, &list, &[true]);
    let raw = state
        .get_sync_state(crate::sync::REVOKE_SWEEP_MODE_KEY)
        .unwrap()
        .expect("efficient mode recorded");
    assert_eq!(raw, r#"{"causes":[],"roots":0}"#);
}

/// The open flag: a reparse point's own stat opens it itself; a link's
/// followed target never does, even when the target's attributes carry the
/// reparse bit (a cloud or compressed placeholder), so its own times and id
/// are read. Needs no reparse file on disk.
#[test]
fn only_an_own_reparse_point_is_opened_itself() {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_ARCHIVE as ARCHIVE, FILE_ATTRIBUTE_REPARSE_POINT as REPARSE,
    };
    assert!(
        !opens_itself(REPARSE | ARCHIVE, false),
        "a target is followed"
    );
    assert!(opens_itself(REPARSE, true), "a link's own stat");
    assert!(!opens_itself(ARCHIVE, true), "a plain file");
}

/// A snapshot runs the sweep on Windows now (skill teardown is not held), so
/// `scenery doctor` has a record of how the check runs.
#[tokio::test]
async fn a_snapshot_records_how_the_check_runs() {
    let _home = TempHome::new();
    let (_t, state) = new_state();
    assert_eq!(
        state
            .get_sync_state(crate::sync::REVOKE_SWEEP_MODE_KEY)
            .unwrap(),
        None
    );
    dispatch(snapshot(&[("mcp_server", "a")]), &state).await;
    assert!(state
        .get_sync_state(crate::sync::REVOKE_SWEEP_MODE_KEY)
        .unwrap()
        .is_some());
}
