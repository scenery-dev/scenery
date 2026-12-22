//! A snapshot redelivers every revocation each 5 minutes. Over an unchanged
//! home that must neither read much nor keep anything.
#![allow(clippy::unwrap_used)]

use super::revoke_redelivery_tests::{new_state, project, seed_skill, snapshot, FakeHome};
use crate::managed_paths::ManagedPathsPusher;
use crate::sync::revoke_sweep::{applied, plan, plan_at, MAX_SWEEP_AGE};
use crate::sync::sse_client::SyncEvent;
use scenery_core::revocation::{self, RevocationEntry};
use scenery_core::state::AppState;
use scenery_mcp::aggregator::BackendRegistry;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// One dispatch of `event` with every task awaited. No mock server: the
/// shared test helper starts one per call and mockito keeps them all, which
/// would look like growth in the process.
async fn run(event: SyncEvent, state: &Arc<AppState>) -> super::SkillLockMap {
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
        Some(Arc::new(ManagedPathsPusher::new(state))),
    )
    .await;
    while let Some(res) = tasks.join_next().await {
        assert!(res.is_ok(), "reconciler task must not panic");
    }
    locks
}

/// Bytes the allocator has handed out and not got back (glibc only).
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn live_heap_bytes() -> usize {
    crate::malloc_tuning::trim();
    // SAFETY: mallinfo2 only fills a plain struct.
    unsafe { libc::mallinfo2().uordblks }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn live_heap_bytes() -> usize {
    0
}

// Windows: its passes run the teardown through dispatch_event, which Windows holds until the Files plan, and its fixture fakes HOME, which Windows ignores; its heap check is Linux-only anyway (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn many_snapshots_over_an_unchanged_home_keep_nothing() {
    let _home = FakeHome::new();
    let (_t, state) = new_state();
    let mut revs: Vec<(String, String)> = Vec::new();
    for i in 0..90 {
        let id = format!("gone-{i}");
        seed_skill(&state, &id, "1.0.0", i % 2 == 0);
        revs.push(("skill".to_string(), id));
    }
    let list: Vec<(&str, &str, Option<&str>)> = revs
        .iter()
        .map(|(t, k)| (t.as_str(), k.as_str(), None))
        .collect();
    // Warm up: the first passes do the teardown and fill caches.
    for _ in 0..3 {
        run(snapshot(&list), &state).await;
    }
    let before = live_heap_bytes();
    for _ in 0..40 {
        run(snapshot(&list), &state).await;
    }
    let grown = live_heap_bytes().saturating_sub(before);
    assert!(
        grown < 1_000_000,
        "live heap grew by {grown} bytes over 40 redelivered snapshots"
    );
}

fn entry(key: &str) -> RevocationEntry {
    RevocationEntry {
        artifact_type: "skill".into(),
        artifact_key: key.into(),
        version: None,
    }
}

/// One snapshot's plan with every entry already in the cache.
fn pass(state: &AppState, list: &[RevocationEntry]) -> (Vec<bool>, u64) {
    let p = plan(state, list, &vec![true; list.len()]);
    (p.due, p.generation)
}

/// The teardown of the entries at `ok` finished without an error.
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

/// Plan, then record every entry as applied: a clean pass.
fn clean_pass(state: &AppState, list: &[RevocationEntry]) -> Vec<bool> {
    let (due, gen) = pass(state, list);
    let all: Vec<usize> = (0..list.len()).collect();
    finish(state, gen, list, &all);
    due
}

// Windows: run on Windows by its twin in revoke_sweep_windows_tests.rs, which points the walk at a temp home; this copy fakes HOME, which Windows ignores (Files plan).
#[cfg(unix)]
#[test]
fn an_unchanged_home_is_swept_once() {
    let _home = FakeHome::new();
    let (_t, state) = new_state();
    let list = [entry("a"), entry("b")];
    assert_eq!(clean_pass(&state, &list), vec![true, true], "first sweep");
    assert_eq!(clean_pass(&state, &list), vec![false, false]);
    assert_eq!(clean_pass(&state, &list), vec![false, false]);
}

// Windows: run on Windows by its twin in revoke_sweep_windows_tests.rs, which points the walk at a temp home; this copy fakes HOME, which Windows ignores (Files plan).
#[cfg(unix)]
#[test]
fn a_failed_teardown_is_due_on_every_pass_until_it_succeeds() {
    let _home = FakeHome::new();
    let (_t, state) = new_state();
    let old = [entry("a")];
    clean_pass(&state, &old);
    assert_eq!(clean_pass(&state, &old), vec![false]);
    // A new entry arrives with the list; its teardown fails, a's succeeds.
    let list = [entry("a"), entry("b")];
    let (due, gen) = pass(&state, &list);
    assert_eq!(due, vec![false, true], "only the new entry");
    finish(&state, gen, &list, &[0]);
    // Cached now, list and home unchanged: still due, because it never succeeded.
    for _ in 0..3 {
        let (due, gen) = pass(&state, &list);
        assert_eq!(due, vec![false, true], "only the failed entry is retried");
        let _ = gen;
    }
    let (_, gen) = pass(&state, &list);
    finish(&state, gen, &list, &[1]);
    assert_eq!(clean_pass(&state, &list), vec![false, false]);
}

#[test]
fn an_entry_not_in_the_cache_is_always_due() {
    let _home = FakeHome::new();
    let (_t, state) = new_state();
    let list = [entry("a")];
    clean_pass(&state, &list);
    let p = plan(&state, &list, &[false]);
    assert_eq!(p.due, vec![true]);
}

// Windows: the fixture fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it would run against the real profile (Files plan).
#[cfg(unix)]
#[test]
fn a_new_name_in_a_skill_root_or_a_changed_list_is_swept() {
    let home = FakeHome::new();
    let (_t, state) = new_state();
    let list = [entry("a")];
    clean_pass(&state, &list);
    std::fs::create_dir_all(home.agents("a")).unwrap();
    assert_eq!(
        clean_pass(&state, &list),
        vec![true],
        "a revoked name came back"
    );
    // The teardown itself changed the home: one more sweep, then still.
    clean_pass(&state, &list);
    assert_eq!(clean_pass(&state, &list), vec![false]);
    let two = [entry("a"), entry("b")];
    assert_eq!(
        clean_pass(&state, &two),
        vec![false, true],
        "only the new one"
    );
    // `b` is lifted and later revoked again: it may have come back meanwhile.
    clean_pass(&state, &list);
    assert_eq!(clean_pass(&state, &two), vec![false, true]);
}

// Windows: the fixture fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it would run against the real profile (Files plan).
#[cfg(unix)]
#[test]
fn a_rewritten_config_with_its_mtime_set_back_is_still_seen() {
    let home = FakeHome::new();
    let (_t, state) = new_state();
    let json = home.path().join(".claude.json");
    std::fs::write(&json, r#"{"mcpServers":{}}"#).unwrap();
    let old = std::time::SystemTime::now() - Duration::from_secs(86_400);
    let set_back = |f: &std::path::Path| {
        std::fs::File::options()
            .write(true)
            .open(f)
            .unwrap()
            .set_modified(old)
            .unwrap();
    };
    set_back(&json);
    let list = [entry("a")];
    clean_pass(&state, &list);
    assert_eq!(clean_pass(&state, &list), vec![false]);
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&json, r#"{"mcpServers":[]}"#).unwrap();
    set_back(&json);
    assert_eq!(
        clean_pass(&state, &list),
        vec![true],
        "ctime gives the rewrite away"
    );
}

// Windows: the fixture fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it would run against the real profile (Files plan).
#[cfg(unix)]
#[test]
fn a_sweep_older_than_six_hours_runs_again_on_either_clock() {
    let _home = FakeHome::new();
    let (_t, state) = new_state();
    let list = [entry("a")];
    let (m0, w0) = (Instant::now(), std::time::SystemTime::now());
    let at = |m: Duration, w: Duration| {
        let p = plan_at(&state, &list, &[true], m0 + m, w0 + w, MAX_SWEEP_AGE);
        finish(&state, p.generation, &list, &[0]);
        p.due[0]
    };
    let h = |n: u64| Duration::from_secs(n * 3_600);
    assert!(at(h(0), h(0)));
    assert!(!at(h(1), h(1)), "an hour on both clocks");
    // Awake 1 h, asleep 7 h: the monotonic clock stood still.
    assert!(at(h(1), h(8)), "wall clock says 6 h and more");
    assert!(!at(h(2), h(9)));
    assert!(at(h(9), h(9)), "monotonic clock says 6 h and more");
    // A wake from a short sleep: wall ahead of monotonic by more than 10 min.
    assert!(!at(h(10), h(10)));
    assert!(
        at(h(10), h(10) + Duration::from_secs(11 * 60)),
        "woke from sleep"
    );
    // The clock was set back.
    assert!(at(h(11), h(0)), "wall clock went back");
}

/// The fingerprint reads no file contents: a file nobody may read is fine.
#[cfg(unix)]
#[test]
fn the_fingerprint_never_opens_a_file() {
    use std::os::unix::fs::PermissionsExt;
    let home = FakeHome::new();
    let (_t, state) = new_state();
    let json = home.path().join(".claude.json");
    std::fs::write(&json, "secret").unwrap();
    std::fs::set_permissions(&json, std::fs::Permissions::from_mode(0o000)).unwrap();
    let list = [entry("a")];
    clean_pass(&state, &list);
    assert_eq!(clean_pass(&state, &list), vec![false]);
}

#[cfg(unix)]
#[test]
fn a_skill_back_inside_a_symlinked_root_is_seen() {
    let home = FakeHome::new();
    let (_t, state) = new_state();
    let target = home.path().join("dotfiles/agent-skills");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::create_dir_all(home.path().join(".agents")).unwrap();
    std::os::unix::fs::symlink(&target, home.path().join(".agents/skills")).unwrap();
    let list = [entry("a")];
    clean_pass(&state, &list);
    assert_eq!(clean_pass(&state, &list), vec![false]);
    std::fs::create_dir_all(home.path().join(".agents/skills/a")).unwrap();
    std::fs::write(home.path().join(".agents/skills/a/SKILL.md"), "x").unwrap();
    assert_eq!(clean_pass(&state, &list), vec![true]);
}

#[cfg(unix)]
#[test]
fn a_symlink_loop_in_a_watched_root_ends() {
    let home = FakeHome::new();
    let (_t, state) = new_state();
    let root = home.path().join(".agents/skills");
    std::fs::create_dir_all(root.join("x")).unwrap();
    std::os::unix::fs::symlink(&root, root.join("x/back")).unwrap();
    std::os::unix::fs::symlink(root.join("x"), root.join("x/self")).unwrap();
    let list = [entry("a")];
    clean_pass(&state, &list);
    assert_eq!(clean_pass(&state, &list), vec![false]);
}

// Windows: the fixture fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it would run against the real profile (Files plan).
#[cfg(unix)]
#[test]
fn a_same_size_write_deep_in_a_watched_tree_is_seen() {
    let home = FakeHome::new();
    let (_t, state) = new_state();
    let dir = home
        .path()
        .join(".claude/plugins/marketplaces/scenery/.claude-plugin");
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("marketplace.json");
    std::fs::write(&f, r#"{"plugins":[]}"#).unwrap();
    let list = [entry("a")];
    clean_pass(&state, &list);
    assert_eq!(clean_pass(&state, &list), vec![false]);
    std::thread::sleep(Duration::from_millis(20));
    use std::io::Write;
    let mut fh = std::fs::OpenOptions::new().write(true).open(&f).unwrap();
    fh.write_all(br#"{"plugins":[1]}"#).unwrap();
    drop(fh);
    assert_eq!(clean_pass(&state, &list), vec![true]);
}

/// End to end: a revoke whose teardown errors is not filed as applied, and is
/// torn down again by the next snapshot over the same unchanged home.
#[tokio::test]
async fn a_teardown_that_errors_is_retried_by_the_next_snapshot() {
    let _home = FakeHome::new();
    let (_t, state) = new_state();
    // A version-scoped MCP revoke reads mcp_installations: take the table away.
    {
        let conn = rusqlite::Connection::open(&state.db_path).unwrap();
        conn.execute_batch("ALTER TABLE mcp_installations RENAME TO mcp_installations_away")
            .unwrap();
    }
    let list = [("mcp_server", "srv", Some("1.0.0"))];
    run(snapshot(&list), &state).await;
    assert!(!crate::sync::revoke_sweep::is_applied(
        &state,
        "srv",
        "mcp_server",
        Some("1.0.0")
    ));
    run(snapshot(&list), &state).await;
    assert!(!crate::sync::revoke_sweep::is_applied(
        &state,
        "srv",
        "mcp_server",
        Some("1.0.0")
    ));
    {
        let conn = rusqlite::Connection::open(&state.db_path).unwrap();
        conn.execute_batch("ALTER TABLE mcp_installations_away RENAME TO mcp_installations")
            .unwrap();
    }
    // The home did not change, yet the entry is torn down again and now succeeds.
    run(snapshot(&list), &state).await;
    assert!(crate::sync::revoke_sweep::is_applied(
        &state,
        "srv",
        "mcp_server",
        Some("1.0.0")
    ));
}

// Windows: the fixture fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it would run against the real profile (Files plan).
#[cfg(unix)]
#[tokio::test]
async fn a_leftover_that_reappears_is_removed_by_the_next_snapshot() {
    let home = FakeHome::new();
    let (_t, state) = new_state();
    revocation::upsert_revocation(&state, "skill", "ghost", None).unwrap();
    let list = [("skill", "ghost", None)];
    run(snapshot(&list), &state).await;
    run(snapshot(&list), &state).await;
    // The user puts the revoked skill back, with its mtime set far back.
    project(&state, "ghost");
    assert!(home.projected("ghost"));
    run(snapshot(&list), &state).await;
    assert!(!home.projected("ghost"), "the redelivery must finish it");
}

#[tokio::test]
async fn the_lock_table_does_not_grow_with_repeated_passes() {
    let _home = FakeHome::new();
    let (_t, state) = new_state();
    for i in 0..5 {
        revocation::upsert_revocation(&state, "skill", &format!("k{i}"), None).unwrap();
    }
    let list: Vec<(&str, &str, Option<&str>)> = vec![
        ("skill", "k0", None),
        ("skill", "k1", None),
        ("skill", "k2", None),
        ("skill", "k3", None),
        ("skill", "k4", None),
    ];
    let first = run(snapshot(&list), &state).await.lock().unwrap().len();
    for _ in 0..10 {
        let n = run(snapshot(&list), &state).await.lock().unwrap().len();
        assert!(n <= first, "lock table grew: {n} > {first}");
    }
}

#[cfg(unix)]
fn cpu_ms() -> f64 {
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: getrusage fills the struct we own.
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
    let tv = |t: libc::timeval| t.tv_sec as f64 * 1000.0 + t.tv_usec as f64 / 1000.0;
    tv(ru.ru_utime) + tv(ru.ru_stime)
}

fn read_bytes() -> u64 {
    std::fs::read_to_string("/proc/self/io")
        .ok()
        .and_then(|t| {
            t.lines().find_map(|l| {
                l.strip_prefix("rchar: ")
                    .and_then(|v| v.trim().parse().ok())
            })
        })
        .unwrap_or(0)
}

#[cfg(unix)]
/// Cost of one redelivered snapshot of 92 revocations over an unchanged home
/// (the size seen on a real device). Run by hand:
/// `cargo test -p scenery-daemon --release --lib redelivery_cost -- --ignored --nocapture`
#[tokio::test]
#[ignore = "measurement; run explicitly with --release --ignored --nocapture"]
async fn redelivery_cost() {
    let _home = FakeHome::new();
    let (_t, state) = new_state();
    // A home of the size seen on a real device: ~620 files, ~31 MB.
    let big = "x".repeat(50_000);
    for i in 0..620 {
        let root = if i % 3 == 0 {
            ".claude/skills"
        } else {
            ".claude/plugins/marketplaces/m"
        };
        let d = _home
            .path()
            .join(root)
            .join(format!("d{}/sub{}", i % 40, i % 7));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(format!("f{i}.md")), &big).unwrap();
    }
    let t = Instant::now();
    let _ = crate::sync::revoke_sweep::world_digests(state.root_dir.as_std_path());
    println!("FINGERPRINT of 620 files: {:?}", t.elapsed());
    let ids: Vec<String> = (0..92).map(|i| format!("g-{i}")).collect();
    for id in &ids {
        revocation::upsert_revocation(&state, "skill", id, None).unwrap();
    }
    let list: Vec<(&str, &str, Option<&str>)> =
        ids.iter().map(|i| ("skill", i.as_str(), None)).collect();
    for pass in 1..=5 {
        let (c, b) = (cpu_ms(), read_bytes());
        run(snapshot(&list), &state).await;
        println!(
            "PASS {pass}: cpu {:.0} ms, read {:.2} MB",
            cpu_ms() - c,
            read_bytes().saturating_sub(b) as f64 / 1e6
        );
    }
}

/// Prints the per-root digests of the REAL home (read only: stat calls), to
/// compare two runs minutes apart. `SCENERY_SWEEP_ROOT` is the state dir.
#[test]
#[ignore = "diagnostic; run by hand against a real home"]
fn print_real_home_digests() {
    let root = std::env::var("SCENERY_SWEEP_ROOT").unwrap();
    let t = Instant::now();
    let digests = crate::sync::revoke_sweep::world_digests(std::path::Path::new(&root));
    println!("WALK {:?}", t.elapsed());
    let t = Instant::now();
    let _ = crate::sync::revoke_sweep::world_digests(std::path::Path::new(&root));
    println!("WALK again {:?}", t.elapsed());
    for (p, d) in digests {
        println!("DIGEST {d} {p}");
    }
}

/// The real box: 46 revoked MCP servers with no local row, and a
/// `~/.claude.json`. Their teardowns run in parallel and each rewrites
/// `managed-mcp.json`; they raced on one temp file, some failed, and a failed
/// entry stays due on every snapshot. Every one must be filed as applied
/// after one clean pass.
#[tokio::test]
async fn revoked_mcp_servers_with_no_local_row_are_applied_after_one_pass() {
    let home = FakeHome::new();
    let (_t, state) = new_state();
    std::fs::write(
        home.path().join(".claude.json"),
        serde_json::json!({"numStartups": 3, "mcpServers": {"notes": {"type": "http", "url": "https://n.example/mcp"}}}).to_string(),
    )
    .unwrap();
    let ids: Vec<String> = (0..6)
        .map(|i| format!("00000000-0000-0000-0000-00000000000{i}"))
        .collect();
    let list: Vec<(&str, &str, Option<&str>)> = ids
        .iter()
        .map(|i| ("mcp_server", i.as_str(), None))
        .collect();
    run(snapshot(&list), &state).await;
    for id in &ids {
        assert!(
            crate::sync::revoke_sweep::is_applied(&state, id, "mcp_server", None),
            "{id} was not applied"
        );
    }
}

#[test]
fn a_walk_that_hits_its_entry_limit_never_looks_unchanged() {
    use crate::sync::revoke_sweep::world_digests_with;
    let home = FakeHome::new();
    let (_t, state) = new_state();
    let root = home.path().join(".claude/skills");
    for i in 0..30 {
        std::fs::create_dir_all(root.join(format!("s{i}"))).unwrap();
    }
    let big = Duration::from_secs(5);
    let a = world_digests_with(state.root_dir.as_std_path(), 10_000, big);
    let b = world_digests_with(state.root_dir.as_std_path(), 10_000, big);
    assert_eq!(a, b, "within the limit the digests are stable");
    let c = world_digests_with(state.root_dir.as_std_path(), 5, big);
    let d = world_digests_with(state.root_dir.as_std_path(), 5, big);
    assert_ne!(c, d, "over the limit every walk differs");
    assert_eq!(c.last().unwrap().0, "walk limit");
}

#[test]
fn a_walk_past_its_time_limit_never_looks_unchanged() {
    use crate::sync::revoke_sweep::world_digests_with;
    let home = FakeHome::new();
    let (_t, state) = new_state();
    std::fs::create_dir_all(home.path().join(".claude/skills/a")).unwrap();
    let c = world_digests_with(state.root_dir.as_std_path(), 10_000, Duration::ZERO);
    let d = world_digests_with(state.root_dir.as_std_path(), 10_000, Duration::ZERO);
    assert_ne!(c, d);
}

/// A link that is refused (up to `/` or the home folder, or onto another
/// filesystem) can hide a revoked skill coming back, so it must make the
/// fingerprint differ on EVERY pass: a full sweep, never "unchanged".
#[cfg(unix)]
#[test]
fn a_refused_link_counts_as_changed_every_pass() {
    use crate::sync::revoke_sweep::world_digests_with;
    let home = FakeHome::new();
    let (_t, state) = new_state();
    let skills = home.path().join(".agents/skills");
    std::fs::create_dir_all(&skills).unwrap();
    std::os::unix::fs::symlink(home.path(), skills.join("home")).unwrap();
    std::os::unix::fs::symlink("/", skills.join("rootfs")).unwrap();
    let big = Duration::from_secs(5);
    let a = world_digests_with(state.root_dir.as_std_path(), 10_000, big);
    let b = world_digests_with(state.root_dir.as_std_path(), 10_000, big);
    assert_ne!(a, b, "a refused link is never 'unchanged'");
    let list = [entry("a")];
    clean_pass(&state, &list);
    assert_eq!(clean_pass(&state, &list), vec![true], "swept every pass");
}

/// A skill root linked onto another filesystem (second volume, network home).
#[cfg(target_os = "linux")]
#[test]
fn a_skill_root_on_another_filesystem_counts_as_changed_every_pass() {
    use std::os::unix::fs::MetadataExt;
    let shm = std::path::Path::new("/dev/shm");
    let home = FakeHome::new();
    let same = shm.is_dir()
        && std::fs::metadata(shm).unwrap().dev() == std::fs::metadata(home.path()).unwrap().dev();
    if !shm.is_dir() || same {
        return; // no second filesystem to test with here
    }
    let (_t, state) = new_state();
    let other = shm.join(format!("sweep-test-{}", std::process::id()));
    std::fs::create_dir_all(&other).unwrap();
    std::fs::create_dir_all(home.path().join(".agents")).unwrap();
    std::os::unix::fs::symlink(&other, home.path().join(".agents/skills")).unwrap();
    let list = [entry("a")];
    clean_pass(&state, &list);
    let again = clean_pass(&state, &list);
    std::fs::remove_dir_all(&other).unwrap();
    assert_eq!(again, vec![true]);
}

/// `~/.claude` itself is a link (dotfiles): its top-level files are watched
/// through the link.
#[cfg(unix)]
#[test]
fn a_linked_claude_folder_still_has_its_top_level_files_watched() {
    let home = FakeHome::new();
    let (_t, state) = new_state();
    let real = home.path().join("dotfiles/claude");
    std::fs::create_dir_all(real.join("skills")).unwrap();
    let settings = real.join("settings.json");
    std::fs::write(&settings, r#"{"a":1}"#).unwrap();
    std::os::unix::fs::symlink(&real, home.path().join(".claude")).unwrap();
    let old = std::time::SystemTime::now() - Duration::from_secs(86_400);
    let set_back = || {
        std::fs::File::options()
            .write(true)
            .open(&settings)
            .unwrap()
            .set_modified(old)
            .unwrap();
    };
    set_back();
    let list = [entry("a")];
    clean_pass(&state, &list);
    clean_pass(&state, &list);
    assert_eq!(clean_pass(&state, &list), vec![false], "settled");
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&settings, r#"{"a":2}"#).unwrap();
    set_back();
    assert_eq!(clean_pass(&state, &list), vec![true]);
}

// Windows: the fixture fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it would run against the real profile (Files plan).
#[cfg(unix)]
/// A walk still running (a stuck mount) is not started again; meanwhile
/// everything counts as changed and nothing is recorded.
#[test]
fn only_one_walk_runs_at_a_time() {
    let _home = FakeHome::new();
    let (_t, state) = new_state();
    let list = [entry("a")];
    clean_pass(&state, &list);
    assert_eq!(clean_pass(&state, &list), vec![false]);
    let held = crate::sync::revoke_sweep::hold_walk_for_test(&state);
    let p = plan(&state, &list, &[true]);
    assert_eq!(p.due, vec![true]);
    assert_eq!(p.generation, 0, "nothing recorded while a walk is stuck");
    assert!(p
        .new_sweep
        .as_deref()
        .unwrap_or("")
        .contains("still running"));
    drop(held);
    clean_pass(&state, &list);
    assert_eq!(clean_pass(&state, &list), vec![false]);
}
fn tmp_files(state: &AppState) -> Vec<String> {
    std::fs::read_dir(state.root_dir.as_std_path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.starts_with("managed-mcp.json.tmp"))
        .collect()
}

#[test]
fn a_failed_managed_mcp_write_leaves_no_temp_file() {
    let _home = FakeHome::new();
    let (_t, state) = new_state();
    // The destination is a folder: the rename fails after the temp write.
    std::fs::create_dir_all(state.root_dir.as_std_path().join("managed-mcp.json")).unwrap();
    let conn = rusqlite::Connection::open(&state.db_path).unwrap();
    conn.execute(
        "INSERT INTO mcp_installations (mcp_server_id, mcp_server_name, package_source, \
         installed_at, status) VALUES ('x', 'x', 'npm:x', '2026-01-01', 'active')",
        [],
    )
    .ok();
    let _ = crate::sync::reconciler::write_managed_mcp_json(&state);
    assert_eq!(tmp_files(&state), Vec::<String>::new());
}

#[test]
fn stale_managed_mcp_temp_files_are_removed_at_start() {
    let _home = FakeHome::new();
    let (_t, state) = new_state();
    let root = state.root_dir.as_std_path();
    std::fs::write(root.join("managed-mcp.json.tmp"), "x").unwrap();
    std::fs::write(root.join("managed-mcp.json.tmp-123-4"), "x").unwrap();
    std::fs::write(root.join("managed-mcp.json"), "{}").unwrap();
    crate::sync::reconciler::clean_stale_managed_mcp_temp(root);
    assert_eq!(tmp_files(&state), Vec::<String>::new());
    assert!(
        root.join("managed-mcp.json").exists(),
        "the real file stays"
    );
}

#[cfg(unix)]
/// One 5-minute sync pass over a home built like the real device (92 signed
/// revocation statements, ~620 files in the skill and plugin folders): the
/// tick's own `plan_revocations` plus the reconciler's snapshot dispatch.
/// Prints CPU, bytes read and, with `SCENERY_BENCH_PHASE_TRACE`, wall-clock
/// markers for cutting an `strace -f -e openat` log into passes.
/// `cargo test -p scenery-daemon --release --lib real_shape_sync_pass -- --ignored --nocapture`
#[tokio::test]
#[ignore = "measurement; run explicitly with --release --ignored --nocapture"]
async fn real_shape_sync_pass() {
    use crate::sync::sse_client::{RevocationRecord, SyncEvent};
    use scenery_core::signed::testing::{signed_envelope, trusted, TEST_ISS, TEST_KID};
    use scenery_core::signed::{STATUS_REVOKED, TYP_REVOCATION};
    let home = FakeHome::new();
    let (_t, state) = new_state();
    state
        .set_sync_state(scenery_core::verifier::REGISTRY_ORIGIN_KEY, TEST_ISS)
        .unwrap();
    state
        .set_sync_state(scenery_core::verifier::ORG_ID_KEY, "org-1")
        .unwrap();
    scenery_core::trust::pin_key(&state, TEST_ISS, TEST_KID, &trusted(1, TEST_KID).pubkey).unwrap();
    // Folder shapes: ~620 files, ~31 MB, in skills and the plugin store.
    let big = "x".repeat(50_000);
    for i in 0..620 {
        let root = match i % 3 {
            0 => ".claude/skills",
            1 => ".claude/plugins/marketplaces/claude-plugins-official/external_plugins",
            _ => ".claude/plugins/cache/other",
        };
        let d = home
            .path()
            .join(root)
            .join(format!("d{}/sub{}", i % 40, i % 7));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(format!("f{i}.md")), &big).unwrap();
    }
    std::fs::write(
        home.path().join(".claude.json"),
        serde_json::json!({"numStartups": 9, "mcpServers": {}}).to_string(),
    )
    .unwrap();
    // 46 MCP servers, 42 skills, 4 plugins, all revoked and signed.
    let mut revs: Vec<RevocationRecord> = Vec::new();
    for (ty, n) in [("mcp_server", 46), ("skill", 42), ("plugin", 4)] {
        for i in 0..n {
            let key = format!("{ty}-{i:02}");
            let env = signed_envelope(
                TYP_REVOCATION,
                "org-1",
                &format!("revocation:{ty}:{key}:"),
                5,
                STATUS_REVOKED,
                None,
            );
            revs.push(RevocationRecord {
                artifact_type: ty.to_string(),
                artifact_key: key,
                version: None,
                signed: Some(env),
            });
        }
    }
    for pass in 1..=4 {
        super::revoke_sweep_tests::phase("start");
        let (c, b) = (cpu_ms(), read_bytes());
        // The tick's own plan, then the reconciler's snapshot dispatch.
        let t0 = std::time::Instant::now();
        let plan = crate::sync::trust_apply::plan_revocations(&state, &revs);
        println!("plan_revocations took {:?}", t0.elapsed());
        let event = SyncEvent::Snapshot {
            installations: vec![],
            mcp_installations: None,
            plugin_installations: vec![],
            revocations: Some(revs.clone()),
            org_policy: None,
            org_id: None,
        };
        let t1 = std::time::Instant::now();
        run(event, &state).await;
        println!("dispatch took {:?}", t1.elapsed());
        println!(
            "PASS {pass}: active {} cpu {:.0} ms, read {:.2} MB",
            plan.active.len(),
            cpu_ms() - c,
            read_bytes().saturating_sub(b) as f64 / 1e6
        );
        super::revoke_sweep_tests::phase("end");
    }
}

fn phase(what: &str) {
    if std::env::var_os("SCENERY_BENCH_PHASE_TRACE").is_some() {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        println!("PHASE {what} {ms}");
    }
}

/// A config file in a one-level folder that is a link onto another
/// filesystem (`~/.claude/settings.json`) cannot be watched: it counts as
/// changed on every pass.
#[cfg(target_os = "linux")]
#[test]
fn a_config_file_linked_onto_another_filesystem_counts_as_changed_every_pass() {
    use std::os::unix::fs::MetadataExt;
    let shm = std::path::Path::new("/dev/shm");
    let home = FakeHome::new();
    if !shm.is_dir()
        || std::fs::metadata(shm).unwrap().dev() == std::fs::metadata(home.path()).unwrap().dev()
    {
        return; // no second filesystem to test with here
    }
    let (_t, state) = new_state();
    let other = shm.join(format!("sweep-file-{}", std::process::id()));
    std::fs::write(&other, "{}").unwrap();
    std::fs::create_dir_all(home.path().join(".claude")).unwrap();
    std::os::unix::fs::symlink(&other, home.path().join(".claude/settings.json")).unwrap();
    let list = [entry("a")];
    clean_pass(&state, &list);
    let again = clean_pass(&state, &list);
    std::fs::remove_file(&other).unwrap();
    assert_eq!(again, vec![true]);
}

// ── A revoked skill copied back after the teardown (finding 1) ───────────────

fn copy_back(from: &std::path::Path, to: &std::path::Path) {
    scenery_core::safe_copy::copy_tree(from, to).unwrap();
}

fn saved_copy(home: &FakeHome, slug: &str) -> std::path::PathBuf {
    let saved = home.path().join("Saved").join(slug);
    std::fs::create_dir_all(saved.join("scripts")).unwrap();
    std::fs::write(saved.join("SKILL.md"), "---\nname: x\n---\n").unwrap();
    std::fs::write(saved.join("scripts/deploy.sh"), "echo deploy").unwrap();
    // A saved copy of a Scenery install carries the sidecar too.
    std::fs::write(saved.join(".scenery-managed.json"), "{\"skill_id\":\"x\"}").unwrap();
    saved
}

fn journal_reappeared(state: &AppState) -> Vec<scenery_core::restore_journal::JournalEntry> {
    scenery_core::restore_journal::RestoreJournal::for_state(state)
        .read_all()
        .unwrap()
        .into_iter()
        .filter(|e| e.detail["reason"] == "revoked_skill_reappeared")
        .collect()
}

#[tokio::test]
async fn a_revoked_own_skill_copied_back_is_taken_out_on_the_next_snapshot() {
    let home = FakeHome::new();
    let (_t, state) = new_state();
    let id = "adam~deploy-helper";
    state.record_skill_local_name(id, "deploy-helper").unwrap();
    project(&state, "deploy-helper");
    let saved = saved_copy(&home, "deploy-helper");
    let list = [("skill", id, None)];

    // IT revokes: the teardown removes it and the revoke is applied.
    run(snapshot(&list), &state).await;
    assert!(!home.projected("deploy-helper"));
    assert!(crate::sync::revoke_sweep::is_applied(
        &state, id, "skill", None
    ));

    // The user copies the saved copy back into both client folders.
    for round in 1..=2 {
        copy_back(&saved, &home.agents("deploy-helper"));
        copy_back(&saved, &home.link("deploy-helper"));
        run(snapshot(&list), &state).await;
        assert!(
            std::fs::symlink_metadata(home.agents("deploy-helper")).is_err(),
            "round {round}: gone from ~/.agents/skills"
        );
        assert!(
            std::fs::symlink_metadata(home.link("deploy-helper")).is_err(),
            "round {round}: gone from ~/.claude/skills"
        );
        assert!(crate::sync::revoke_sweep::is_applied(
            &state, id, "skill", None
        ));
        assert_eq!(journal_reappeared(&state).len(), 2 * round);
    }
    // Every backup holds what was copied back, and replaying it (what
    // `scenery uninstall` does with an adopted entry) brings it back.
    let want = scenery_core::safe_copy::tree_fingerprint(&saved, &[]).unwrap();
    for e in journal_reappeared(&state) {
        let b = std::path::PathBuf::from(e.backup_path.as_deref().unwrap());
        assert_eq!(
            scenery_core::safe_copy::tree_fingerprint(&b, &[]).unwrap(),
            want
        );
    }
    let last = journal_reappeared(&state).pop().unwrap();
    copy_back(
        std::path::Path::new(last.backup_path.as_deref().unwrap()),
        std::path::Path::new(&last.target_path),
    );
    assert_eq!(
        scenery_core::safe_copy::tree_fingerprint(std::path::Path::new(&last.target_path), &[])
            .unwrap(),
        want
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_revoke_is_not_applied_while_the_copied_back_folder_is_still_there() {
    use std::os::unix::fs::PermissionsExt;
    let home = FakeHome::new();
    let (_t, state) = new_state();
    let id = "adam~deploy-helper";
    state.record_skill_local_name(id, "deploy-helper").unwrap();
    let saved = saved_copy(&home, "deploy-helper");
    let list = [("skill", id, None)];
    run(snapshot(&list), &state).await;
    assert!(crate::sync::revoke_sweep::is_applied(
        &state, id, "skill", None
    ));

    // The backup cannot be written: nothing moves, the revoke is not applied.
    copy_back(&saved, &home.agents("deploy-helper"));
    let backups = state.root_dir.join("restore-backups");
    std::fs::create_dir_all(backups.as_std_path()).unwrap();
    std::fs::set_permissions(
        backups.as_std_path(),
        std::fs::Permissions::from_mode(0o500),
    )
    .unwrap();
    run(snapshot(&list), &state).await;
    assert!(home.agents("deploy-helper").join("SKILL.md").exists());
    assert!(!crate::sync::revoke_sweep::is_applied(
        &state, id, "skill", None
    ));
    // Still due on the next snapshot (nothing changed on disk meanwhile).
    let (due, _) = pass(&state, &[entry(id)]);
    assert_eq!(due, vec![true]);
    run(snapshot(&list), &state).await;
    assert!(!crate::sync::revoke_sweep::is_applied(
        &state, id, "skill", None
    ));

    // The backup works again: out, and applied.
    std::fs::set_permissions(
        backups.as_std_path(),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    run(snapshot(&list), &state).await;
    assert!(std::fs::symlink_metadata(home.agents("deploy-helper")).is_err());
    assert!(crate::sync::revoke_sweep::is_applied(
        &state, id, "skill", None
    ));
}

#[tokio::test]
async fn once_the_copy_back_is_handled_an_idle_snapshot_does_no_work() {
    let home = FakeHome::new();
    let (_t, state) = new_state();
    let id = "adam~deploy-helper";
    state.record_skill_local_name(id, "deploy-helper").unwrap();
    let saved = saved_copy(&home, "deploy-helper");
    let list = [("skill", id, None)];
    run(snapshot(&list), &state).await;
    copy_back(&saved, &home.agents("deploy-helper"));
    run(snapshot(&list), &state).await;
    assert!(!home.agents("deploy-helper").exists());
    // The move itself changed the watched folders: one more pass settles it.
    run(snapshot(&list), &state).await;
    let before = journal_reappeared(&state).len();
    let (due, _) = pass(&state, &[entry(id)]);
    assert_eq!(due, vec![false], "an idle snapshot tears nothing down");
    run(snapshot(&list), &state).await;
    assert_eq!(journal_reappeared(&state).len(), before, "no new backup");
}

#[tokio::test]
async fn a_free_mode_skill_of_the_revoked_name_is_untouched_by_the_sweep() {
    let home = FakeHome::new();
    let (_t, state) = new_state();
    let id = "adam~deploy-helper";
    state.record_skill_local_name(id, "deploy-helper").unwrap();
    let dir = home.agents("deploy-helper");
    copy_back(&saved_copy(&home, "deploy-helper"), &dir);
    let conn = rusqlite::Connection::open(&state.db_path).unwrap();
    conn.execute(
        "INSERT INTO managed_path_markers (path, kind, slug, source_sha256, migrated_at, origin) \
         VALUES (?1, 'skill', 'deploy-helper', 'x', 'now', 'local_managed')",
        [dir.to_string_lossy()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO local_items (id, kind, slug, state, original_paths, changed_at) \
         VALUES ('skill:shared:deploy-helper', 'skill', 'deploy-helper', 'managed', '[]', 'now')",
        [],
    )
    .unwrap();
    let list = [("skill", id, None)];
    run(snapshot(&list), &state).await;
    run(snapshot(&list), &state).await;
    assert!(dir.join("SKILL.md").exists(), "free mode is never touched");
    assert!(journal_reappeared(&state).is_empty());
    assert!(crate::managed_paths::tracked::reappear::present(&state, id)
        .unwrap()
        .is_empty());
}
