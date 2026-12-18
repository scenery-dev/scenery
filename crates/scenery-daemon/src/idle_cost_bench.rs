//! Idle-cost harness: per-tick CPU and memory of the daemon's periodic work
//! at N synthetic skills, against a local mock registry (never dev or prod).
//!
//! Ignored by default. Run it on a release build, one thread:
//!
//! ```text
//! cargo test -p scenery-daemon --release --lib idle_cost -- --ignored --nocapture --test-threads=1
//! SCENERY_BENCH_SIZES=50,100 cargo test ...   # pick the sizes (default 50,100,500,1000)
//! ```
//!
//! Per N it builds a temp HOME (`SCENERY_DISABLE_KEYCHAIN=1`, its own state
//! dir) holding N skills, each a realistic SKILL.md plus three bundled files:
//! 40% real folders in `~/.claude/skills` (Claude Code), 40% in
//! `~/.agents/skills` (the shared root Cursor and others read), 20% installed
//! by Scenery (marker rows, drift-scanned). Two client configs carry six
//! shadow MCP servers; `~/.claude.json` is padded to ~190 KB like a real one.
//! The mock answers the discovery upload with a `skip`/`hold` directive per
//! skill, as prod does for an unchanged machine.
//!
//! It then measures, with `getrusage(RUSAGE_SELF)` (all threads, so the
//! `spawn_blocking` pool and reqwest's blocking-client threads are counted):
//! - the 300 s work: discoveries + auto-manage, drift, the registry sync tick;
//! - the 60 s work: token refresh check + client wiring pass.
//!
//! Each is measured in the steady state (nothing changed, warm caches) and right after
//! one skill's SKILL.md was edited. RSS is sampled with `ps` after each phase.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::managed_paths::ENV_MUTEX;
use base64::Engine;
use mockito::{Matcher, Server, ServerGuard};
use scenery_core::{audit::SqliteAuditBuffer, registry::RegistryClient, state::AppState};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

fn cpu_ms() -> f64 {
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: getrusage writes into the zeroed struct we own.
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
    let tv = |t: libc::timeval| t.tv_sec as f64 * 1000.0 + t.tv_usec as f64 / 1000.0;
    tv(ru.ru_utime) + tv(ru.ru_stime)
}

/// Bytes this process has asked `read(2)` for so far (Linux `/proc/self/io`
/// `rchar`); 0 elsewhere. Includes page-cache hits: it is what the code reads,
/// not what the disk delivers.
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

/// Claude Code's plugin store: `n` third-party plugins of ~30 files each
/// (~1 MB apiece), listed in `installed_plugins.json`, plus the marketplace
/// clone (SCENERY_BENCH_PLUGINS, default 0 = none).
fn write_plugins(home: &Path, n: usize) {
    let plugins = home.join(".claude/plugins");
    fs::create_dir_all(&plugins).unwrap();
    let mut listed = serde_json::Map::new();
    for i in 0..n {
        let dir = plugins.join(format!("cache/acme-market/plug-{i}/1.0.0"));
        fs::create_dir_all(dir.join(".claude-plugin")).unwrap();
        fs::write(
            dir.join(".claude-plugin/plugin.json"),
            format!("{{\"name\":\"plug-{i}\",\"version\":\"1.0.0\"}}"),
        )
        .unwrap();
        for f in 0..30 {
            fs::create_dir_all(dir.join(format!("commands/g{}", f % 3))).unwrap();
            fs::write(
                dir.join(format!("commands/g{}/c{f}.md", f % 3)),
                "A command file. ".repeat(2_000),
            )
            .unwrap();
        }
        listed.insert(
            format!("plug-{i}@acme-market"),
            serde_json::json!([{"scope": "user", "installPath": dir, "version": "1.0.0"}]),
        );
    }
    fs::write(
        plugins.join("installed_plugins.json"),
        serde_json::json!({"version": 2, "plugins": listed}).to_string(),
    )
    .unwrap();
    fs::write(plugins.join("known_marketplaces.json"), "{}").unwrap();
    // A marketplace clone like Claude Code keeps: `external_plugins/<name>`
    // each with a manifest (SCENERY_BENCH_MARKET, default 0 = none).
    let market: usize = std::env::var("SCENERY_BENCH_MARKET")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    for i in 0..market {
        let dir = plugins.join(format!(
            "marketplaces/claude-plugins-official/external_plugins/ext-{i}"
        ));
        fs::create_dir_all(dir.join(".claude-plugin")).unwrap();
        fs::write(
            dir.join(".claude-plugin/plugin.json"),
            format!("{{\"name\":\"ext-{i}\",\"description\":\"third party {i}\"}}"),
        )
        .unwrap();
        fs::write(dir.join("README.md"), "Readme. ".repeat(500)).unwrap();
    }
}

fn rss_mb() -> f64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    out.parse::<f64>().unwrap_or(0.0) / 1024.0
}

fn skill_md(slug: &str, i: usize) -> String {
    let mut body = format!(
        "---\nname: {slug}\ndescription: Synthetic skill number {i} used to measure the \
         daemon's idle cost. Use when the user asks about topic {i}.\nlicense: MIT\n---\n\n\
         # {slug}\n\n"
    );
    for p in 0..24 {
        body.push_str(&format!(
            "Step {p}: read the relevant files, summarise what changed, and propose the \
             smallest safe edit. Keep the output short and cite file paths.\n"
        ));
    }
    body
}

fn write_skill(dir: &Path, slug: &str, i: usize) {
    fs::create_dir_all(dir.join("scripts")).unwrap();
    fs::create_dir_all(dir.join("references")).unwrap();
    fs::write(dir.join("SKILL.md"), skill_md(slug, i)).unwrap();
    let py: String = (0..60)
        .map(|l| format!("def step_{l}(x):\n    return x + {l}\n"))
        .collect();
    fs::write(dir.join("scripts/helper.py"), py).unwrap();
    // SCENERY_BENCH_BIG_KB: one big reference per skill (memory high-water).
    let big_kb: usize = std::env::var("SCENERY_BENCH_BIG_KB")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let guide = "Reference notes for the skill. ".repeat(160 + big_kb * 33);
    fs::write(dir.join("references/guide.md"), guide).unwrap();
    fs::write(
        dir.join("template.json"),
        format!("{{\"skill\":\"{slug}\",\"fields\":[\"a\",\"b\",\"c\"]}}"),
    )
    .unwrap();
}

/// Backdate every file so nothing reads as "recently modified".
fn backdate(dir: &Path) {
    let old = SystemTime::now() - Duration::from_secs(86_400);
    for e in walk(dir) {
        if let Ok(f) = fs::File::options().write(true).open(&e) {
            let _ = f.set_modified(old);
        }
    }
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.push(p);
            }
        }
    }
    out
}

fn jwt_far_future() -> String {
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let exp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 30 * 86_400;
    format!(
        "{}.{}.sig",
        b64.encode(br#"{"alg":"HS256"}"#),
        b64.encode(format!(r#"{{"sub":"u1","exp":{exp}}}"#))
    )
}

fn write_client_configs(home: &Path) {
    // ~190 KB of project history, like a real ~/.claude.json, plus 4 shadows.
    let mut projects = serde_json::Map::new();
    for p in 0..120 {
        projects.insert(
            format!("/Users/someone/code/project-{p}"),
            serde_json::json!({
                "allowedTools": [], "history": (0..8).map(|h| format!("prompt {h} in project {p} with some text")).collect::<Vec<_>>(),
                "mcpServers": {}, "lastCost": 0.12, "lastSessionId": format!("{p:08}-aaaa-bbbb-cccc-dddddddddddd")
            }),
        );
    }
    let claude = serde_json::json!({
        "numStartups": 400,
        "projects": projects,
        "mcpServers": {
            "github": {"command": "npx", "args": ["-y", "@modelcontextprotocol/server-github"]},
            "fs": {"command": "npx", "args": ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]},
            "notes": {"type": "http", "url": "https://notes.example.com/mcp"},
            "local-py": {"command": "uvx", "args": ["mcp-server-time"]}
        }
    });
    fs::write(
        home.join(".claude.json"),
        serde_json::to_string_pretty(&claude).unwrap(),
    )
    .unwrap();
    fs::create_dir_all(home.join(".claude")).unwrap();
    fs::create_dir_all(home.join(".cursor")).unwrap();
    fs::write(
        home.join(".cursor/mcp.json"),
        serde_json::json!({"mcpServers": {
            "linear": {"url": "https://mcp.linear.app/sse"},
            "pg": {"command": "npx", "args": ["-y", "@modelcontextprotocol/server-postgres", "postgres://localhost/db"]}
        }})
        .to_string(),
    )
    .unwrap();
}

struct World {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    state: Arc<AppState>,
    server: ServerGuard,
    registry: Arc<RegistryClient>,
    audit: SqliteAuditBuffer,
    edit_target: PathBuf,
    prev_home: Option<std::ffi::OsString>,
}

impl Drop for World {
    fn drop(&mut self) {
        match &self.prev_home {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
    }
}

fn build_world(n: usize) -> World {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", &home);
    std::env::set_var("SCENERY_DISABLE_KEYCHAIN", "1");
    let root = camino::Utf8PathBuf::from_path_buf(tmp.path().join("data")).unwrap();
    // SCENERY_BENCH_COPY_STATE: a copy of a real device's state.db (markers,
    // revocation cache, sync state), taken before the schema check runs.
    if let Some(db) = std::env::var_os("SCENERY_BENCH_COPY_STATE") {
        fs::create_dir_all(root.as_std_path()).unwrap();
        fs::copy(db, root.as_std_path().join("state.db")).unwrap();
    }
    let state = Arc::new(AppState::bootstrap_in(root).unwrap());
    write_client_configs(&home);
    // SCENERY_BENCH_COPY_HOME: a folder whose contents (a real device's
    // ~/.claude, ~/.agents, ~/.claude.json...) are copied over the synthetic home.
    if let Some(src) = std::env::var_os("SCENERY_BENCH_COPY_HOME") {
        let st = std::process::Command::new("cp")
            .arg("-a")
            .arg(Path::new(&src).join("."))
            .arg(&home)
            .status()
            .unwrap();
        assert!(st.success());
    }

    let claude_root = home.join(".claude/skills");
    let agents_root = home.join(".agents/skills");
    fs::create_dir_all(&claude_root).unwrap();
    fs::create_dir_all(&agents_root).unwrap();
    let pusher = crate::managed_paths::ManagedPathsPusher::new(&state);
    let mut edit_target = PathBuf::new();
    for i in 0..n {
        let slug = format!("skill-{i:04}");
        match i % 5 {
            0 | 1 => write_skill(&claude_root.join(&slug), &slug, i),
            2 | 3 => write_skill(&agents_root.join(&slug), &slug, i),
            _ => {
                let files = vec![
                    (
                        "scripts/helper.py".to_string(),
                        b"def f():\n    return 1\n".repeat(60),
                    ),
                    (
                        "references/guide.md".to_string(),
                        b"Reference notes. ".repeat(300),
                    ),
                    ("template.json".to_string(), b"{\"a\":1}".to_vec()),
                ];
                pusher
                    .push_skill(&slug, None, skill_md(&slug, i).as_bytes(), &files)
                    .unwrap();
            }
        }
        if i == 2 {
            edit_target = agents_root.join(&slug).join("SKILL.md");
        }
    }
    let plugin_count: usize = std::env::var("SCENERY_BENCH_PLUGINS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    write_plugins(&home, plugin_count);
    backdate(&home);

    let mut server = Server::new();
    let url = server.url();
    crate::test_support::pair_device(&state, &url);
    state.set_sync_state("device_id", "dev-1").unwrap();
    scenery_core::auth::save_tokens(&state, &url, &jwt_far_future(), "refresh").unwrap();

    // One directive per scanned skill: alternate hold / skip, as prod answers
    // an unchanged machine.
    let items = crate::managed_paths::discoveries::collect_discoveries(
        &crate::managed_paths::discoveries::extra_roots(),
        &state,
    );
    let directives: Vec<serde_json::Value> = items
        .iter()
        .enumerate()
        .map(|(k, it)| {
            let (action, reason) = if k % 2 == 0 {
                ("hold", "dev_skill_held")
            } else {
                ("skip", "already_tracked")
            };
            serde_json::json!({"discovery_id": format!("d{k}"), "source_path": it.source_path,
                               "action": action, "reason": reason})
        })
        .collect();
    let body = serde_json::json!({
        "accepted": [], "deduped": [], "rejected": [],
        "directives": directives,
        "policy": {"auto_manage_skills": true, "auto_submit_mcp": true}
    })
    .to_string();
    server
        .mock("POST", "/portal/managed-paths/discoveries")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(body)
        .expect_at_least(0)
        .create();
    for (m, p) in [
        ("GET", "/api/runner/approved-servers"),
        ("POST", "/api/runner/audit"),
        ("POST", "/skills/status"),
        ("POST", "/portal/managed-paths/drift"),
        ("GET", "/api/sync/snapshot"),
    ] {
        let b = match p {
            "/api/runner/approved-servers" => r#"{"servers":[]}"#,
            "/skills/status" => r#"{"statuses":{},"unknown":[]}"#,
            _ => "{}",
        };
        server
            .mock(m, p)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(b)
            .expect_at_least(0)
            .create();
    }
    server
        .mock("GET", Matcher::Any)
        .with_status(404)
        .expect_at_least(0)
        .create();

    let registry = Arc::new(RegistryClient::new(&url));
    let audit = SqliteAuditBuffer::new(Arc::clone(&registry), &state);
    World {
        _tmp: tmp,
        home,
        state,
        server,
        registry,
        audit,
        edit_target,
        prev_home,
    }
}

#[derive(Default, Clone, Copy)]
struct Cost {
    /// Bytes read per phase (Linux): scan, discoveries, drift, sync, 60 s work.
    bytes: [u64; 5],
    /// The local scan alone (part of `discoveries`).
    scan: f64,
    discoveries: f64,
    drift: f64,
    sync: f64,
    poll60: f64,
}

impl Cost {
    fn tick300(&self) -> f64 {
        self.discoveries + self.drift + self.sync
    }
}

fn measure<F: FnOnce()>(f: F) -> f64 {
    let t = cpu_ms();
    f();
    cpu_ms() - t
}

/// [`measure`], also returning the bytes read meanwhile.
fn measure_io<F: FnOnce()>(f: F) -> (f64, u64) {
    phase_mark("start");
    let b = read_bytes();
    let c = measure(f);
    let r = (c, read_bytes().saturating_sub(b));
    phase_mark("end");
    r
}

/// With `SCENERY_BENCH_PHASE_TRACE`, print a wall-clock marker so a
/// `strace -f -ttt` log can be cut into phases.
fn phase_mark(what: &str) {
    if std::env::var_os("SCENERY_BENCH_PHASE_TRACE").is_some() {
        let ms = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        println!("PHASE {what} {ms}");
    }
}

fn one_round(w: &World, rt: &tokio::runtime::Runtime) -> Cost {
    let url = w.server.url();
    let (scan, b_scan) = measure_io(|| {
        let clients = scenery_mcp::setup::detect_ai_clients();
        let _ = crate::managed_paths::discoveries::collect_all_discoveries(
            &crate::managed_paths::discoveries::extra_roots(),
            &clients,
            &w.state,
            &url,
        );
    });
    let (discoveries, b_disc) = measure_io(|| {
        rt.block_on(crate::managed_paths::discoveries::run_once(
            Arc::clone(&w.state),
            url.clone(),
        ))
        .unwrap();
    });
    let (drift, b_drift) = measure_io(|| {
        let d = crate::managed_paths::drift::DriftScanner::new(Arc::clone(&w.state), url.clone())
            .unwrap();
        rt.block_on(d.run_cycle()).unwrap();
    });
    let cache: scenery_mcp::tools::UpdateCheckCache = Arc::new(Mutex::new(HashMap::new()));
    let flag = w.state.block_third_party_handle();
    let (sync, b_sync) = measure_io(|| {
        crate::run_sync_tick(
            &w.registry,
            &w.audit,
            &w.state.db_path,
            &w.state.root_dir,
            &cache,
            None,
            &flag,
        )
        .unwrap();
    });
    let (poll60, b_poll) = measure_io(|| {
        let _ = crate::refresh_tick(&w.state, &url);
        let _ = scenery_mcp::wire::wire_clients_in(
            &w.home,
            Path::new("/"),
            scenery_mcp::wire::WirePolicy::FirstTimeOnly,
            &*w.state,
            Some((39140, "key".to_string())),
        );
    });
    Cost {
        bytes: [b_scan, b_disc, b_drift, b_sync, b_poll],
        scan,
        discoveries,
        drift,
        sync,
        poll60,
    }
}

fn avg(v: &[Cost]) -> Cost {
    let k = v.len() as f64;
    let mut a = Cost::default();
    for c in v {
        for (i, b) in c.bytes.iter().enumerate() {
            a.bytes[i] += (*b as f64 / k) as u64;
        }
        a.scan += c.scan / k;
        a.discoveries += c.discoveries / k;
        a.drift += c.drift / k;
        a.sync += c.sync / k;
        a.poll60 += c.poll60 / k;
    }
    a
}

#[test]
#[ignore = "measurement harness; run explicitly with --release --ignored --nocapture"]
fn idle_cost_scaling() {
    let _lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let sizes: Vec<usize> = std::env::var("SCENERY_BENCH_SIZES")
        .ok()
        .map(|s| s.split(',').filter_map(|x| x.trim().parse().ok()).collect())
        .unwrap_or_else(|| vec![50, 100, 500, 1000]);
    let rounds: usize = std::env::var("SCENERY_BENCH_ROUNDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(5);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    println!(
        "\n{:>5} | {:>9} {:>9} {:>9} {:>9} {:>9} {:>9} | {:>9} {:>9} | {:>7} {:>7}",
        "N",
        "scan ms",
        "disc ms",
        "drift ms",
        "sync ms",
        "300s ms",
        "60s ms",
        "edit300",
        "first",
        "RSS MB",
        "peak"
    );
    for n in sizes {
        let w = build_world(n);
        // The racy-clean guard memoises only trees older than 2 s.
        std::thread::sleep(Duration::from_millis(2_200));
        let rss_before = rss_mb();
        let first = one_round(&w, &rt);
        if std::env::var("SCENERY_BENCH_RSS_TRACE").is_ok() {
            println!(
                "  N={n} RSS before first tick {rss_before:.1} MB, after {:.1} MB",
                rss_mb()
            );
        }
        let mut steady = Vec::new();
        for _ in 0..rounds {
            steady.push(one_round(&w, &rt));
        }
        let s = avg(&steady);
        println!(
            "  N={n} bytes read per phase (MB) first: scan {:.1} disc {:.1} drift {:.1} sync {:.1} poll60 {:.1} | steady: scan {:.1} disc {:.1} drift {:.1} sync {:.1} poll60 {:.1}",
            first.bytes[0] as f64 / 1e6, first.bytes[1] as f64 / 1e6, first.bytes[2] as f64 / 1e6,
            first.bytes[3] as f64 / 1e6, first.bytes[4] as f64 / 1e6,
            s.bytes[0] as f64 / 1e6, s.bytes[1] as f64 / 1e6, s.bytes[2] as f64 / 1e6,
            s.bytes[3] as f64 / 1e6, s.bytes[4] as f64 / 1e6,
        );
        if std::env::var("SCENERY_BENCH_RSS_TRACE").is_ok() {
            // RSS over many steady rounds: growth here would be a leak.
            for r in 0..60 {
                one_round(&w, &rt);
                if r % 10 == 9 {
                    println!("  N={n} round {:>3}: RSS {:.1} MB", r + 1, rss_mb());
                }
            }
        }
        // One edit, then the next tick (the edited tree is re-read).
        if let Ok(mut text) = fs::read_to_string(&w.edit_target) {
            text.push_str("\nAn edit.\n");
            fs::write(&w.edit_target, text).unwrap();
        }
        let e = one_round(&w, &rt);
        let rss = rss_mb();
        let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
        // SAFETY: as in cpu_ms.
        unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
        let peak_mb = if cfg!(target_os = "macos") {
            ru.ru_maxrss as f64 / 1_048_576.0
        } else {
            ru.ru_maxrss as f64 / 1024.0
        };
        println!(
            "{:>5} | {:>9.1} {:>9.1} {:>9.1} {:>9.1} {:>9.1} {:>9.1} | {:>9.1} {:>9.1} | {:>7.1} {:>7.1}",
            n,
            s.scan,
            s.discoveries,
            s.drift,
            s.sync,
            s.tick300(),
            s.poll60,
            e.tick300(),
            first.tick300(),
            rss,
            peak_mb
        );
        drop(w);
    }
}

/// The whole daemon (`run_daemon`) idling in a temp HOME against the local
/// mock registry, paired, with the 300 s scans shortened
/// (`SCENERY_BENCH_SCAN_SECS`, default 5): RSS sampled every 10 s for
/// `SCENERY_BENCH_DAEMON_SECS` (default 180). A leak grows without bound; a
/// warm-up high-water mark plateaus.
#[test]
#[ignore = "measurement harness; run explicitly with --release --ignored --nocapture"]
fn idle_rss_daemon() {
    let _lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let n: usize = std::env::var("SCENERY_BENCH_SIZES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(60);
    let secs: u64 = std::env::var("SCENERY_BENCH_DAEMON_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(180);
    let scan = std::env::var("SCENERY_BENCH_SCAN_SECS").unwrap_or_else(|_| "5".into());
    let w = build_world(n);
    // Hard guard: the daemon's own state dir must be inside the temp HOME.
    let root = AppState::resolve_root_dir().unwrap();
    assert!(
        root.as_std_path().starts_with(&w.home),
        "refusing to run: state dir {root} is not under the temp HOME"
    );
    let state = AppState::bootstrap_in(root).unwrap();
    let url = w.server.url();
    crate::test_support::pair_device(&state, &url);
    state.set_sync_state("device_id", "dev-1").unwrap();
    scenery_core::auth::save_tokens(&state, &url, &jwt_far_future(), "refresh").unwrap();
    std::env::set_var("SCENERY_DISCOVERIES_INTERVAL_SECS", &scan);
    std::env::set_var("SCENERY_DRIFT_SCAN_INTERVAL_SECS", &scan);
    std::env::set_var("SCENERY_REGISTRY_URL", &url);

    let sock = camino::Utf8PathBuf::from_path_buf(w.home.join("bench.sock")).unwrap();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _ = rt.block_on(crate::run_daemon(crate::DaemonOpts {
            registry_url: Some(url),
            socket_path_override: Some(sock),
            ollama_url: Some("http://127.0.0.1:9".into()),
            ollama_model: None,
        }));
    });
    let t0 = std::time::Instant::now();
    let c0 = cpu_ms();
    while t0.elapsed().as_secs() < secs {
        std::thread::sleep(Duration::from_secs(10));
        println!(
            "  t={:>4}s RSS {:>5.1} MB  cpu {:>7.0} ms",
            t0.elapsed().as_secs(),
            rss_mb(),
            cpu_ms() - c0
        );
    }
    // The daemon thread is left running; the test process exits.
    std::process::exit(0);
}

/// CPU of one HTTPS request to the registry host (an unauthenticated GET of
/// its front page): a fresh blocking client each time, as most of the
/// daemon's calls do, against one client reused. `SCENERY_BENCH_TLS_URL`.
#[test]
#[ignore = "measurement harness; needs network; run explicitly"]
fn tls_request_cost() {
    let url = std::env::var("SCENERY_BENCH_TLS_URL")
        .unwrap_or_else(|_| "https://dev.scenery.dev/".into());
    let get = |c: &reqwest::blocking::Client| {
        let _ = c.get(&url).send().and_then(|r| r.bytes());
    };
    let _ = scenery_core::http::blocking_client().map(|c| get(&c)); // warm DNS and caches
    let fresh = measure(|| {
        for _ in 0..5 {
            if let Ok(c) = scenery_core::http::blocking_client() {
                get(&c);
            }
        }
    }) / 5.0;
    let build = measure(|| {
        for _ in 0..5 {
            let _ = scenery_core::http::blocking_client();
        }
    }) / 5.0;
    let reused = scenery_core::http::blocking_client().unwrap();
    get(&reused);
    let again = measure(|| {
        for _ in 0..5 {
            get(&reused);
        }
    }) / 5.0;
    println!("TLS fresh client+request {fresh:.1} ms, client build alone {build:.1} ms, reused client request {again:.1} ms");
}

/// CPU of one run of each periodic job, on a copy of a real device
/// (`SCENERY_BENCH_COPY_HOME` / `_COPY_STATE`), averaged over `SCENERY_BENCH_REPS`
/// (default 200) runs, with its period and so its share of one core.
#[test]
#[ignore = "measurement harness; run explicitly with --release --ignored --nocapture"]
fn timer_costs() {
    let _lock = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let reps: usize = std::env::var("SCENERY_BENCH_REPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(200);
    let w = build_world(0);
    // A real device's config files are old; the entry-check memo only trusts
    // a file untouched for a couple of seconds, so let the copies settle.
    std::thread::sleep(std::time::Duration::from_millis(2_500));
    let url = w.server.url();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut rows: Vec<(&str, f64, f64)> = Vec::new();
    let mut run = |name: &'static str, period_s: f64, mut f: Box<dyn FnMut() + '_>| {
        f(); // warm
        let b = read_bytes();
        let c = measure(|| {
            for _ in 0..reps {
                f();
            }
        }) / reps as f64;
        let kb = read_bytes().saturating_sub(b) as f64 / reps as f64 / 1024.0;
        rows.push((name, period_s, c));
        println!("TIMER {name:<34} period {period_s:>5.0}s  {c:>8.3} ms/run  {kb:>8.1} KB read/run  = {:.4}% of a core", c / 1000.0 / period_s * 100.0);
    };
    run(
        "socket watch (stat)",
        5.0,
        Box::new(|| {
            let p = camino::Utf8PathBuf::from_path_buf(w.home.join("bench.sock")).unwrap();
            let _ = crate::socket_watch::stat_identity(&p);
        }),
    );
    run(
        "own-uninstall retry (2 queries)",
        30.0,
        Box::new(|| {
            let _ = scenery_core::own_uninstall_outbox::due(&w.state);
            let _ = scenery_core::device_uninstall_outbox::due(&w.state);
        }),
    );
    run(
        "binary watch (stat)",
        60.0,
        Box::new(|| {
            if let Ok(p) = crate::binary_watch::resolve_watch_path() {
                let _ = crate::binary_watch::stat_identity(&p);
            }
        }),
    );
    run(
        "token refresher (load_tokens)",
        60.0,
        Box::new(|| {
            let _ = scenery_core::auth::load_tokens(&w.state, &url);
        }),
    );
    run(
        "refresh_tick",
        60.0,
        Box::new(|| {
            let _ = crate::refresh_tick(&w.state, &url);
        }),
    );
    run(
        "wire_tick",
        60.0,
        Box::new(|| {
            let _ = crate::wire_tick(
                &w.home,
                Path::new("/"),
                scenery_mcp::wire::WirePolicy::FirstTimeOnly,
                &w.state,
                Some((39140, "key".to_string())),
            );
        }),
    );
    run(
        "malloc trim",
        300.0,
        Box::new(|| {
            crate::malloc_tuning::trim();
        }),
    );
    run(
        "drift scan",
        300.0,
        Box::new(|| {
            let d =
                crate::managed_paths::drift::DriftScanner::new(Arc::clone(&w.state), url.clone())
                    .unwrap();
            rt.block_on(d.run_cycle()).unwrap();
        }),
    );
    run(
        "discoveries scan + upload",
        300.0,
        Box::new(|| {
            rt.block_on(crate::managed_paths::discoveries::run_once(
                Arc::clone(&w.state),
                url.clone(),
            ))
            .unwrap();
        }),
    );
    let cache: scenery_mcp::tools::UpdateCheckCache = Arc::new(Mutex::new(HashMap::new()));
    let flag = w.state.block_third_party_handle();
    run(
        "sync tick (run_sync_tick)",
        300.0,
        Box::new(|| {
            crate::run_sync_tick(
                &w.registry,
                &w.audit,
                &w.state.db_path,
                &w.state.root_dir,
                &cache,
                None,
                &flag,
            )
            .unwrap();
        }),
    );
    let total: f64 = rows.iter().map(|(_, p, c)| c / 1000.0 / p * 100.0).sum();
    println!("TOTAL of the jobs above: {total:.4}% of a core (HTTP here is plain, local; no TLS)");
}
