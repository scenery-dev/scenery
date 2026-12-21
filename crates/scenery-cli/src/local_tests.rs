use super::*;

fn item(id: &str, kind: &str, name: &str, state: &str) -> InvItem {
    InvItem {
        id: id.into(),
        kind: kind.into(),
        name: name.into(),
        path: format!("~/.agents/skills/{name}"),
        content_hash: Some("h".into()),
        state: state.into(),
        protected: false,
        paid_only: kind == "mcp",
    }
}

fn result(outcome: LocalOutcome) -> LocalResult {
    LocalResult::new("x", outcome, "m")
}

fn env_with(presence: RunnerPresence, root: &Path) -> LocalEnv {
    LocalEnv {
        euid: 501,
        home: root.join("home"),
        root: Utf8PathBuf::from_path_buf(root.join("data")).unwrap(),
        presence,
    }
}

#[test]
fn groups_sources_by_slug() {
    let home = Path::new("/h");
    let a1 = item("skill:shared:a", "skill", "a", "unmanaged");
    let mut a2 = item("skill:claude-code:a", "skill", "a", "unmanaged");
    a2.path = "~/.claude/skills/a".into();
    let b = item("skill:shared:b", "skill", "b", "unmanaged");
    let requested = vec![
        (a1.id.clone(), Some(&a1)),
        (b.id.clone(), Some(&b)),
        (a2.id.clone(), Some(&a2)),
    ];
    let plan = plan_manage(&requested, home);
    assert_eq!(plan.groups.len(), 2);
    let a = &plan.groups["a"];
    assert_eq!(a.iter().map(|(slot, _)| *slot).collect::<Vec<_>>(), [0, 2]);
    assert_eq!(a[1].1.path, Path::new("/h/.claude/skills/a"));
    assert_eq!(a[0].1.expected_hash.as_deref(), Some("h"));
    assert_eq!(plan.groups["b"].len(), 1);
    assert!(plan.results.iter().all(Option::is_none));
}

#[test]
fn all_selects_only_unmanaged_unprotected_skills() {
    let mut protected = item("skill:shared:p", "skill", "p", "unmanaged");
    protected.protected = true;
    let inv = InvFile {
        schema: 1,
        items: vec![
            item("skill:shared:a", "skill", "a", "unmanaged"),
            item("skill:shared:m", "skill", "m", "managed"),
            item("skill:shared:d", "skill", "d", "disabled"),
            protected,
            item("plugin:claude-code:x@y", "plugin", "x", "unmanaged"),
            item("mcp:claude-code:fs", "mcp", "fs", "unmanaged"),
        ],
    };
    let args = ManageArgs {
        from: PathBuf::new(),
        all: true,
        id: vec![],
        keep: vec![],
        json: false,
    };
    let ids: Vec<String> = select(&inv, &args).into_iter().map(|(i, _)| i).collect();
    assert_eq!(ids, ["skill:shared:a"]);
}

#[test]
fn mcp_ids_are_paid_only() {
    let tmp = tempfile::tempdir().unwrap();
    let env = env_with(RunnerPresence::FreeMode, tmp.path());
    for on in [false, true] {
        let d = toggle(&["mcp:claude-code:fs".to_string()], on, &env);
        assert_eq!(d.results[0].result, LocalOutcome::PaidOnly);
    }
    let d = remove(&["mcp:claude-code:fs".to_string()], &env);
    assert_eq!(d.results[0].result, LocalOutcome::PaidOnly);
    let m = item("mcp:claude-code:fs", "mcp", "fs", "unmanaged");
    let plan = plan_manage(&[(m.id.clone(), Some(&m))], Path::new("/h"));
    assert_eq!(
        plan.results[0].as_ref().unwrap().result,
        LocalOutcome::PaidOnly
    );
    assert!(!env.root.as_std_path().exists(), "state was created");
}

#[test]
fn plugin_and_unknown_ids_in_manage_and_remove() {
    let tmp = tempfile::tempdir().unwrap();
    let env = env_with(RunnerPresence::FreeMode, tmp.path());
    // A Claude Code plugin Claude Code does not list: nothing to remove, and
    // no state is created to say so.
    let d = remove(&["plugin:claude-code:x@y".into(), "weird".into()], &env);
    assert_eq!(d.results[0].result, LocalOutcome::NotFound);
    assert_eq!(d.results[1].result, LocalOutcome::NotFound);
    assert!(!env.root.as_std_path().exists(), "state was created");
    // Another client's plugin is not removed here.
    let d = remove(&["plugin:codex:x@y".into()], &env);
    assert_eq!(d.results[0].result, LocalOutcome::Unsupported);
    let p = item("plugin:claude-code:x@y", "plugin", "x", "unmanaged");
    let mut prot = item("skill:shared:q", "skill", "q", "unmanaged");
    prot.protected = true;
    let plan = plan_manage(
        &[
            (p.id.clone(), Some(&p)),
            (prot.id.clone(), Some(&prot)),
            ("skill:shared:gone".into(), None),
        ],
        Path::new("/h"),
    );
    let r: Vec<_> = plan
        .results
        .iter()
        .map(|r| r.as_ref().unwrap().result.clone())
        .collect();
    assert_eq!(
        r,
        [
            LocalOutcome::Unsupported,
            LocalOutcome::Protected,
            LocalOutcome::NotFound
        ]
    );
}

#[test]
fn exit_code_mapping() {
    use LocalOutcome::*;
    let cases: Vec<(Vec<LocalOutcome>, bool, i32)> = vec![
        (vec![], false, 0),
        (
            vec![Managed, Disabled, Enabled, Removed, Off, On, Restored],
            false,
            0,
        ),
        (
            vec![Refused, Protected, PaidOnly, Unsupported, NotFound],
            false,
            0,
        ),
        (vec![Managed, Failed], false, 1),
        (vec![Changed, Failed], false, 1),
        (vec![Managed, Changed], false, 3),
        (vec![Conflict, Managed], false, 3),
        (vec![Refused], true, 2),
        (vec![Failed, Refused], true, 1),
        (vec![Changed, Refused], true, 3),
        (vec![Conflict, Refused], true, 3),
        (vec![Off, Refused], true, 2),
    ];
    for (outcomes, refused, want) in cases {
        let rs: Vec<_> = outcomes.iter().cloned().map(result).collect();
        assert_eq!(exit_code(&rs, refused), want, "{outcomes:?}");
    }
}

#[test]
fn refuses_when_full_runner_without_touching_state() {
    let tmp = tempfile::tempdir().unwrap();
    let env = env_with(RunnerPresence::FullRunner, tmp.path());
    let ids = vec!["skill:shared:a".to_string()];

    let d = toggle(&ids, false, &env);
    assert_eq!(d.results[0].result, LocalOutcome::Refused);
    assert_eq!(d.results[0].message, FULL_RUNNER_MSG);
    assert_eq!(exit_code(&d.results, d.refused), 2);

    let d = remove(&ids, &env);
    assert_eq!(d.results[0].result, LocalOutcome::Refused);
    assert!(d.refused);

    let d = restore(&env);
    assert_eq!(d.results[0].result, LocalOutcome::Refused);
    assert!(d.refused);

    let inv_file = tmp.path().join("inv.json");
    std::fs::write(
        &inv_file,
        r#"{"schema":1,"items":[{"id":"skill:shared:a","kind":"skill","name":"a","path":"~/.agents/skills/a","content_hash":"h","state":"unmanaged"}]}"#,
    )
    .unwrap();
    let args = ManageArgs {
        from: inv_file,
        all: true,
        id: vec![],
        keep: vec![],
        json: false,
    };
    let d = manage(&args, &env).ok().unwrap();
    assert_eq!(d.results.len(), 1);
    assert_eq!(d.results[0].result, LocalOutcome::Refused);
    assert!(d.refused);
    assert!(!env.root.as_std_path().exists(), "state was created");
}

#[test]
fn path_outside_home_fails() {
    let home = Path::new("/h");
    assert_eq!(
        expand_path(home, "~/.agents/skills/a").unwrap(),
        Path::new("/h/.agents/skills/a")
    );
    for bad in [
        "/etc/passwd",
        "~/../x",
        "/hx/a",
        "relative/a",
        "~/a/../../b",
    ] {
        assert!(expand_path(home, bad).is_err(), "{bad}");
    }
    let mut it = item("skill:shared:a", "skill", "a", "unmanaged");
    it.path = "/etc/skills/a".into();
    let plan = plan_manage(&[(it.id.clone(), Some(&it))], home);
    assert_eq!(
        plan.results[0].as_ref().unwrap().result,
        LocalOutcome::Failed
    );
    assert!(plan.groups.is_empty());
}

#[test]
fn restore_with_nothing_is_a_no_op() {
    let tmp = tempfile::tempdir().unwrap();
    let env = env_with(RunnerPresence::None, tmp.path());
    let d = restore(&env);
    assert!(d.results.is_empty() && !d.refused);
    assert!(!env.root.as_std_path().exists());
}

#[test]
fn restore_with_presence_none_forgets_linked_repos() {
    let tmp = tempfile::tempdir().unwrap();
    let env = env_with(RunnerPresence::None, tmp.path());
    let market = env.root.as_std_path().join("market");
    std::fs::create_dir_all(market.join("snapshots")).unwrap();
    std::fs::write(market.join("sources.json"), "{}").unwrap();
    let d = restore(&env);
    assert_eq!(d.results.len(), 1);
    assert_eq!(d.results[0].id, "market");
    assert_eq!(d.results[0].result, LocalOutcome::Removed);
    assert_eq!(d.results[0].message, "Linked repositories forgotten.");
    assert!(
        !env.root.as_std_path().exists(),
        "the empty data dir goes too"
    );
    assert!(d.notes.is_empty());
}

#[test]
fn restore_with_presence_none_keeps_other_data() {
    let tmp = tempfile::tempdir().unwrap();
    let env = env_with(RunnerPresence::None, tmp.path());
    let root = env.root.as_std_path();
    std::fs::create_dir_all(root.join("market")).unwrap();
    std::fs::write(root.join("market/sources.json"), "{}").unwrap();
    std::fs::write(root.join("other"), "x").unwrap();
    let d = restore(&env);
    assert_eq!(d.results[0].id, "market");
    assert!(!root.join("market").exists());
    assert!(root.join("other").exists());
}

#[test]
fn restore_with_nothing_still_creates_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let env = env_with(RunnerPresence::None, tmp.path());
    let d = restore(&env);
    assert!(d.results.is_empty());
    assert!(!env.root.as_std_path().exists());
    assert!(!env.home.exists());
}

fn plugin_fixture(settings: &str) -> (tempfile::TempDir, LocalEnv) {
    let tmp = tempfile::tempdir().unwrap();
    let env = env_with(RunnerPresence::None, tmp.path());
    let claude = env.home.join(".claude");
    let dir = claude.join("plugins/cache/acme/helper/1.0.0");
    std::fs::create_dir_all(dir.join(".claude-plugin")).unwrap();
    std::fs::write(
        dir.join(".claude-plugin/plugin.json"),
        r#"{"name":"helper","version":"1.0.0"}"#,
    )
    .unwrap();
    std::fs::write(
        claude.join("plugins/installed_plugins.json"),
        format!(
            r#"{{"version":2,"plugins":{{"helper@acme":[{{"scope":"user","installPath":"{}"}}]}}}}"#,
            dir.display()
        ),
    )
    .unwrap();
    std::fs::write(claude.join("settings.json"), settings).unwrap();
    (tmp, env)
}

#[test]
fn no_op_plugin_and_skill_commands_never_create_state() {
    let (_tmp, env) = plugin_fixture(r#"{"enabledPlugins":{"helper@acme":false}}"#);
    let cases = [
        (
            "plugin:claude-code:x@claude-plugins-official",
            LocalOutcome::Protected,
        ),
        ("plugin:codex:x@y", LocalOutcome::Unsupported),
        ("plugin:claude-code:nope@acme", LocalOutcome::NotFound),
        ("plugin:claude-code:garbled", LocalOutcome::NotFound),
        ("plugin:claude-code:helper@acme", LocalOutcome::Off),
    ];
    for (id, want) in cases {
        let d = toggle(&[id.to_string()], false, &env);
        assert_eq!(d.results[0].result, want, "{id}");
    }
    for on in [false, true] {
        let d = toggle(&["skill:shared:a".to_string()], on, &env);
        assert_eq!(d.results[0].result, LocalOutcome::NotFound);
    }
    let d = toggle(&["plugin:claude-code:helper@acme".to_string()], true, &env);
    assert_eq!(d.results[0].result, LocalOutcome::NotFound);
    let d = remove(&["skill:shared:a".to_string()], &env);
    assert_eq!(d.results[0].result, LocalOutcome::NotFound);
    assert!(!env.root.as_std_path().exists(), "state was created");
}

#[test]
fn unmanaged_form_skill_id_says_to_manage_first() {
    let tmp = tempfile::tempdir().unwrap();
    for presence in [RunnerPresence::None, RunnerPresence::FreeMode] {
        let env = env_with(presence, tmp.path());
        let ids = vec!["skill:claude-code:a".to_string()];
        for d in [
            toggle(&ids, false, &env),
            toggle(&ids, true, &env),
            remove(&ids, &env),
        ] {
            assert_eq!(d.results[0].result, LocalOutcome::NotFound);
            assert!(d.results[0].message.contains("Manage it first"));
        }
    }
    assert!(!tmp.path().join("data").exists());
}

#[test]
fn unreadable_plugin_files_fail_or_refuse_without_state() {
    let id = "plugin:claude-code:helper@acme".to_string();
    let (_t, env) = plugin_fixture("{}");
    let claude = env.home.join(".claude");

    // Malformed installed_plugins.json: failed, exit 1.
    std::fs::write(claude.join("plugins/installed_plugins.json"), "{nope").unwrap();
    let d = toggle(std::slice::from_ref(&id), false, &env);
    assert_eq!(d.results[0].result, LocalOutcome::Failed);
    assert_eq!(exit_code(&d.results, d.refused), 1);
    assert!(!env.root.as_std_path().exists());

    // Malformed settings.json: failed.
    let (_t, env) = plugin_fixture("{nope");
    let d = toggle(std::slice::from_ref(&id), false, &env);
    assert_eq!(d.results[0].result, LocalOutcome::Failed);
    assert_eq!(exit_code(&d.results, d.refused), 1);
    assert!(!env.root.as_std_path().exists());

    // Symlinked settings.json: unsupported.
    let (_t, env) = plugin_fixture("{}");
    let settings = env.home.join(".claude/settings.json");
    let real = env.home.join("real-settings.json");
    std::fs::write(&real, r#"{"enabledPlugins":{"helper@acme":true}}"#).unwrap();
    std::fs::remove_file(&settings).unwrap();
    std::os::unix::fs::symlink(&real, &settings).unwrap();
    let d = toggle(std::slice::from_ref(&id), false, &env);
    assert_eq!(d.results[0].result, LocalOutcome::Unsupported);
    assert!(!env.root.as_std_path().exists());
}

/// `scenery local enable` with a full runner present leaves the daemon's
/// conversion in flight (its intent and staging dir) alone.
#[test]
fn enable_with_full_runner_keeps_conversion_intents() {
    let _lock = crate::HOME_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let env = env_with(RunnerPresence::FullRunner, tmp.path());
    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", &env.home);
    let skill = env.home.join(".claude/skills/a");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(skill.join("SKILL.md"), "---\nname: a\n---\nbody\n").unwrap();
    let state = AppState::bootstrap_in(env.root.clone()).unwrap();
    let r = manage_skill(
        &state,
        &env.home,
        "a",
        &[SkillSource {
            id: "skill:claude:a".into(),
            path: skill,
            expected_hash: None,
        }],
        None,
    );
    assert_eq!(r[0].result, LocalOutcome::Managed, "{}", r[0].message);
    let r = disable_skill(&state, &env.home, "skill:shared:a");
    assert_eq!(r.result, LocalOutcome::Disabled, "{}", r.message);

    let (intent, staging) = daemon_conversion(&env);
    let agents = env.home.join(".agents/skills");

    let d = toggle(&["skill:shared:a".to_string()], true, &env);
    match prev_home {
        Some(v) => std::env::set_var("HOME", v),
        None => std::env::remove_var("HOME"),
    }
    assert_eq!(
        d.results[0].result,
        LocalOutcome::Enabled,
        "{}",
        d.results[0].message
    );
    assert!(
        intent.exists(),
        "the daemon's conversion intent was rolled back"
    );
    assert!(staging.exists(), "the daemon's staging dir was removed");
    assert_eq!(std::fs::read(agents.join("b/SKILL.md")).unwrap(), b"b");
}

/// A conversion the daemon has in flight for `b`: its intent and staging dir.
fn daemon_conversion(env: &LocalEnv) -> (PathBuf, PathBuf) {
    let agents = env.home.join(".agents/skills");
    std::fs::create_dir_all(agents.join("b")).unwrap();
    std::fs::write(agents.join("b/SKILL.md"), "b").unwrap();
    let staging = agents.join(".b.scenery-staging-t1");
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::write(staging.join("SKILL.md"), "b staged").unwrap();
    let intents = env.root.as_std_path().join("conversions-in-progress");
    std::fs::create_dir_all(&intents).unwrap();
    let intent = intents.join("b.json");
    std::fs::write(
        &intent,
        serde_json::json!({
            "slug": "b",
            "target": agents.join("b"),
            "staging": staging,
            "old": agents.join(".b.scenery-old-t1"),
            "phase": "staging",
            "started": "2026-12-02T00:00:00Z",
        })
        .to_string(),
    )
    .unwrap();
    (intent, staging)
}

/// `scenery local` plugin off and on with a full runner present leave the
/// daemon's conversion in flight alone.
#[test]
fn plugin_toggle_with_full_runner_keeps_conversion_intents() {
    let (_tmp, mut env) = plugin_fixture(r#"{"enabledPlugins":{"helper@acme":true}}"#);
    env.presence = RunnerPresence::FullRunner;
    AppState::bootstrap_in(env.root.clone()).unwrap();
    let (intent, staging) = daemon_conversion(&env);
    let id = "plugin:claude-code:helper@acme".to_string();

    let d = toggle(std::slice::from_ref(&id), false, &env);
    assert_eq!(
        d.results[0].result,
        LocalOutcome::Off,
        "{}",
        d.results[0].message
    );
    assert!(
        intent.exists(),
        "turning a plugin off rolled back the daemon's conversion"
    );
    assert!(staging.exists());
    let d = toggle(std::slice::from_ref(&id), true, &env);
    assert_eq!(
        d.results[0].result,
        LocalOutcome::On,
        "{}",
        d.results[0].message
    );
    assert!(
        intent.exists(),
        "turning a plugin on rolled back the daemon's conversion"
    );
    assert!(staging.exists());
}

/// A freshly installed pkg/brew/per-user runner has an agent but no
/// `state.db` yet: presence is FullRunner, so `manage` refuses (exit 2)
/// and creates no `state.db`.
#[test]
fn manage_refuses_on_fresh_full_runner_without_state_db() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let root = tmp.path().join("data");
    #[cfg(target_os = "macos")]
    let agent = home.join("Library/LaunchAgents/dev.scenery.agent.plist");
    #[cfg(not(target_os = "macos"))]
    let agent = home.join(".config/systemd/user/scenery.service");
    std::fs::create_dir_all(agent.parent().unwrap()).unwrap();
    std::fs::write(&agent, "x").unwrap();
    let presence = crate::install::presence::detect_in(
        &root,
        &home,
        &tmp.path().join("no-system-plist"),
        None,
    );
    let mut env = env_with(presence, tmp.path());
    env.home = home;
    let inv_file = tmp.path().join("inv.json");
    std::fs::write(
        &inv_file,
        r#"{"schema":1,"items":[{"id":"skill:shared:a","kind":"skill","name":"a","path":"~/.agents/skills/a","content_hash":"h","state":"unmanaged"}]}"#,
    )
    .unwrap();
    let args = LocalArgs {
        command: LocalCommand::Manage(ManageArgs {
            from: inv_file,
            all: true,
            id: vec![],
            keep: vec![],
            json: true,
        }),
    };
    let mut out = Vec::new();
    let code = run_to(args, &env, &mut out).unwrap();
    assert_eq!(code, 2, "{}", String::from_utf8_lossy(&out));
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["presence"], "full_runner");
    assert!(!root.join("state.db").exists(), "state.db was created");
}

/// An agent with no `state.db` yet (its daemon never ran): `enable` and
/// `disable` of a free-mode skill, and turning a plugin on, answer without
/// creating `state.db`.
#[test]
fn toggle_with_agent_but_no_state_db_creates_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let env = env_with(RunnerPresence::FullRunner, tmp.path());
    let ids = vec!["skill:shared:x".to_string()];
    let d = toggle(&ids, true, &env);
    assert_eq!(
        d.results[0].result,
        LocalOutcome::NotFound,
        "{:?}",
        d.results
    );
    let d = toggle(&["plugin:claude-code:demo@acme".to_string()], true, &env);
    assert_eq!(
        d.results[0].result,
        LocalOutcome::NotFound,
        "{:?}",
        d.results
    );
    assert!(
        !env.root.as_std_path().join("state.db").exists(),
        "state.db was created"
    );
}

fn restore_json(env: &LocalEnv) -> serde_json::Value {
    let args = LocalArgs {
        command: LocalCommand::Restore(JsonArgs { json: true }),
    };
    let mut out = Vec::new();
    run_to(args, env, &mut out).unwrap();
    serde_json::from_slice(&out).unwrap()
}

#[test]
fn restore_json_always_has_data_kept() {
    let tmp = tempfile::tempdir().unwrap();
    // Nothing to restore: null.
    let v = restore_json(&env_with(RunnerPresence::None, tmp.path()));
    assert!(v.get("data_kept").is_some_and(|k| k.is_null()), "{v}");
    // Refused under a full runner: null.
    let v = restore_json(&env_with(RunnerPresence::FullRunner, tmp.path()));
    assert!(v.get("data_kept").is_some_and(|k| k.is_null()), "{v}");
    // Other commands do not carry it.
    let mut d = Done::new("disable", Vec::new());
    let mut out = Vec::new();
    emit(&d, RunnerPresence::FreeMode, true, &mut out).unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert!(v.get("data_kept").is_none(), "{v}");
    // Something kept: the masked path.
    d.data_kept = Some(Some("~/Library/Application Support/Scenery".into()));
    let mut out = Vec::new();
    emit(&d, RunnerPresence::FreeMode, true, &mut out).unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["data_kept"], "~/Library/Application Support/Scenery");
}

/// Two client folders, each with a copy of skill `a`; the inventory lists
/// both (a third client's copy goes in `extra`).
fn two_copy_fixture(
    claude_body: &str,
    shared_body: &str,
    extra: Option<(&str, &str)>,
) -> (tempfile::TempDir, LocalEnv, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let env = env_with(RunnerPresence::None, tmp.path());
    let mut items = vec![];
    let mut dirs = vec![
        ("claude-code", ".claude/skills", claude_body),
        ("shared", ".agents/skills", shared_body),
    ];
    if let Some((client, body)) = extra {
        dirs.push((client, ".pi/skills", body));
    }
    for (client, dir, body) in dirs {
        let p = env.home.join(dir).join("a");
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join("SKILL.md"), format!("---\nname: a\n---\n{body}\n")).unwrap();
        items.push(format!(
            r#"{{"id":"skill:{client}:a","kind":"skill","name":"a","path":"~/{dir}/a","state":"unmanaged"}}"#
        ));
    }
    let inv = tmp.path().join("inv.json");
    std::fs::write(
        &inv,
        format!(r#"{{"schema":1,"items":[{}]}}"#, items.join(",")),
    )
    .unwrap();
    (tmp, env, inv)
}

fn manage_ids(env: &LocalEnv, inv: &Path, id: &str, keep: &[&str]) -> serde_json::Value {
    let args = LocalArgs {
        command: LocalCommand::Manage(ManageArgs {
            from: inv.to_path_buf(),
            all: false,
            id: vec![id.to_string()],
            keep: keep.iter().map(|s| s.to_string()).collect(),
            json: true,
        }),
    };
    let mut out = Vec::new();
    run_to(args, env, &mut out).unwrap();
    serde_json::from_slice(&out).unwrap()
}

fn outcomes(v: &serde_json::Value) -> Vec<(String, String)> {
    v["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["id"].as_str().unwrap().to_string(),
                r["result"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[test]
fn single_id_manage_pulls_in_identical_siblings() {
    let (_t, env, inv) = two_copy_fixture("same", "same", Some(("pi", "same")));
    let v = manage_ids(&env, &inv, "skill:shared:a", &[]);
    assert_eq!(
        outcomes(&v),
        [
            ("skill:shared:a".to_string(), "managed".to_string()),
            ("skill:claude-code:a".to_string(), "managed".to_string()),
            // A client Scenery does not manage yet is left as it is, as with `--all`.
            ("skill:pi:a".to_string(), "unsupported".to_string()),
        ],
        "{v}"
    );
}

#[test]
fn single_id_manage_with_differing_sibling_conflicts_listing_every_copy() {
    let (_t, env, inv) = two_copy_fixture("one", "two", Some(("pi", "three")));
    let v = manage_ids(&env, &inv, "skill:claude-code:a", &[]);
    let rs: Vec<_> = v["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["result"] == "conflict")
        .collect();
    assert_eq!(rs.len(), 2, "{v}");
    for r in rs {
        assert_eq!(r["candidates"].as_array().unwrap().len(), 2, "{v}");
    }
    // Nothing changed.
    assert!(!env
        .home
        .join(".agents/skills/a/.scenery-managed.json")
        .exists());
}

#[test]
fn single_id_manage_with_keep_keeps_that_copy_and_backs_up_the_rest() {
    let (_t, env, inv) = two_copy_fixture("one", "two", None);
    let v = manage_ids(&env, &inv, "skill:claude-code:a", &["skill:claude-code:a"]);
    assert!(outcomes(&v).iter().all(|(_, r)| r == "managed"), "{v}");
    let kept = std::fs::read_to_string(env.home.join(".agents/skills/a/SKILL.md")).unwrap();
    assert!(kept.contains("one"), "{kept}");
    let msgs = v.to_string();
    assert!(msgs.contains("backed up"), "{msgs}");
}

#[test]
fn single_id_manage_does_not_pull_in_protected_or_paid_only_copies() {
    let (_t, env, inv) = two_copy_fixture("same", "same", None);
    // The inventory also lists a protected and a paid-only copy of the same name.
    let mut file: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&inv).unwrap()).unwrap();
    let items = file["items"].as_array_mut().unwrap();
    items.push(serde_json::json!({
        "id": "skill:cursor:a", "kind": "skill", "name": "a", "path": "~/.cursor/skills/a",
        "state": "unmanaged", "protected": true
    }));
    items.push(serde_json::json!({
        "id": "skill:windsurf:a", "kind": "skill", "name": "a", "path": "~/.windsurf/skills/a",
        "state": "unmanaged", "paid_only": true
    }));
    std::fs::write(&inv, file.to_string()).unwrap();
    let v = manage_ids(&env, &inv, "skill:shared:a", &[]);
    assert_eq!(
        outcomes(&v),
        [
            ("skill:shared:a".to_string(), "managed".to_string()),
            ("skill:claude-code:a".to_string(), "managed".to_string()),
        ],
        "{v}"
    );
}

/// A plugin from a repo `o/r` installed through the daemon, in `env`'s home.
/// Returns its `market_plugin` row id.
fn install_plugin_fixture(env: &LocalEnv) -> String {
    use scenery_daemon::managed_paths::local::{install_market_plugin, PluginRequest};
    use scenery_daemon::market::catalog::build_catalog;
    use scenery_daemon::market::input::RepoRef;
    use scenery_daemon::market::plugin::{describe, plugin_hash};
    use scenery_daemon::market::store::StoredSource;
    let snap = env.root.as_std_path().parent().unwrap().join("snap");
    let put = |rel: &str, body: &str| {
        let p = snap.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    };
    put(
        ".claude-plugin/marketplace.json",
        r#"{"plugins":[{"name":"w","source":"./plugins/w"}]}"#,
    );
    put(
        "plugins/w/.claude-plugin/plugin.json",
        r#"{"name":"w","version":"1.2.0"}"#,
    );
    put(
        "plugins/w/skills/proofread/SKILL.md",
        "---\nname: proofread\ndescription: d\n---\nbody\n",
    );
    std::fs::create_dir_all(env.home.join(".claude")).unwrap();
    std::fs::create_dir_all(env.home.join(".codex")).unwrap();
    let repo = RepoRef {
        owner: "o".into(),
        repo: "r".into(),
    };
    let c = build_catalog(&repo, &snap, &[]);
    let src = StoredSource {
        id: "o/r".into(),
        url: "https://github.com/o/r".into(),
        commit: "c1".into(),
        fetched_at: "t".into(),
        truncated: false,
        skills_found: c.skills_found,
        plugins_found: c.plugins_found,
        warnings: c.warnings,
        items: c.items,
    };
    let item = src.items.iter().find(|i| i.kind == "plugin").unwrap();
    let desc = describe(&snap, &src, item).unwrap();
    let hash = plugin_hash(&snap, &desc).unwrap();
    let state = AppState::bootstrap_in(env.root.clone()).unwrap();
    let r = install_market_plugin(
        &state,
        &env.home,
        &PluginRequest {
            desc: &desc,
            snapshot: &snap,
            expected_hash: &hash,
            accept_findings: false,
        },
    );
    assert_eq!(
        serde_json::to_value(r.result).unwrap(),
        "installed",
        "{}",
        r.message
    );
    "plugin:shared:w@scn-o-r-964584196b5c".to_string()
}

fn settings_value(env: &LocalEnv) -> serde_json::Value {
    let text = std::fs::read_to_string(env.home.join(".claude/settings.json")).unwrap();
    serde_json::from_str::<serde_json::Value>(&text).unwrap()["enabledPlugins"]
        ["w@scn-o-r-964584196b5c"]
        .clone()
}

#[test]
fn local_disable_market_plugin_id_routes_to_plugin() {
    let tmp = tempfile::tempdir().unwrap();
    let env = env_with(RunnerPresence::FreeMode, tmp.path());
    let id = install_plugin_fixture(&env);
    let d = toggle(std::slice::from_ref(&id), false, &env);
    assert_eq!(
        d.results[0].result,
        LocalOutcome::Off,
        "{}",
        d.results[0].message
    );
    assert_eq!(settings_value(&env), false);
    assert!(!env.home.join(".agents/skills/proofread").exists());
    let d = toggle(std::slice::from_ref(&id), true, &env);
    assert_eq!(
        d.results[0].result,
        LocalOutcome::On,
        "{}",
        d.results[0].message
    );
    assert_eq!(settings_value(&env), true);
    assert!(env.home.join(".agents/skills/proofread").is_dir());
    assert!(!d.results[0].message.contains(env.home.to_str().unwrap()));
}

#[test]
fn claude_code_alias_id_routes_too() {
    let tmp = tempfile::tempdir().unwrap();
    let env = env_with(RunnerPresence::FreeMode, tmp.path());
    install_plugin_fixture(&env);
    let alias = "plugin:claude-code:w@scn-o-r-964584196b5c".to_string();
    let d = toggle(std::slice::from_ref(&alias), false, &env);
    assert_eq!(
        d.results[0].result,
        LocalOutcome::Off,
        "{}",
        d.results[0].message
    );
    // The skill moved with it: the whole plugin is off.
    assert!(!env.home.join(".agents/skills/proofread").exists());
    let d = toggle(std::slice::from_ref(&alias), true, &env);
    assert_eq!(
        d.results[0].result,
        LocalOutcome::On,
        "{}",
        d.results[0].message
    );
    // Remove by the alias, too.
    let d = remove(std::slice::from_ref(&alias), &env);
    assert_eq!(
        d.results[0].result,
        LocalOutcome::Removed,
        "{}",
        d.results[0].message
    );
}

#[test]
fn local_remove_market_plugin_uninstalls() {
    let tmp = tempfile::tempdir().unwrap();
    let env = env_with(RunnerPresence::FreeMode, tmp.path());
    let id = install_plugin_fixture(&env);
    let d = remove(std::slice::from_ref(&id), &env);
    assert_eq!(
        d.results[0].result,
        LocalOutcome::Removed,
        "{}",
        d.results[0].message
    );
    assert!(!env.home.join(".agents").exists());
    assert!(!env.home.join(".claude/plugins").exists());
    assert_eq!(exit_code(&d.results, d.refused), 0);
    // A second time there is nothing to remove.
    let d = remove(std::slice::from_ref(&id), &env);
    assert_eq!(d.results[0].result, LocalOutcome::NotFound);
}

#[test]
fn local_remove_claude_code_plugin_archives_it_and_restore_one_adds_it_back() {
    let (_tmp, env) = plugin_fixture(r#"{"enabledPlugins":{"helper@acme":true}}"#);
    let claude = env.home.join(".claude");
    let cache = claude.join("plugins/cache/acme/helper/1.0.0");
    let id = "plugin:claude-code:helper@acme".to_string();
    // Refusals answered from the files alone create no state.
    for (refused, want) in [
        (
            "plugin:claude-code:x@claude-plugins-official",
            LocalOutcome::Protected,
        ),
        ("plugin:claude-code:nope@acme", LocalOutcome::NotFound),
    ] {
        let d = remove(&[refused.to_string()], &env);
        assert_eq!(d.results[0].result, want, "{refused}");
    }
    assert!(!env.root.as_std_path().exists(), "state was created");
    let d = remove(std::slice::from_ref(&id), &env);
    assert_eq!(
        d.results[0].result,
        LocalOutcome::Removed,
        "{}",
        d.results[0].message
    );
    assert_eq!(exit_code(&d.results, d.refused), 0);
    assert!(!d.kick);
    assert!(!cache.exists());
    let installed: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(claude.join("plugins/installed_plugins.json")).unwrap(),
    )
    .unwrap();
    assert!(installed["plugins"].get("helper@acme").is_none());
    // The Archive lists it; restore-one takes its id.
    let conn =
        scenery_core::state::open_read_only_no_new_files(&env.root.as_std_path().join("state.db"))
            .unwrap();
    let items = archive_items(&conn, env.root.as_std_path(), &env.home).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(
        (items[0].kind.as_str(), items[0].name.as_str()),
        ("plugin", "helper")
    );
    let d = restore_ids(std::slice::from_ref(&items[0].id), &env);
    assert_eq!(
        d.results[0].result,
        LocalOutcome::Restored,
        "{}",
        d.results[0].message
    );
    assert!(cache.join(".claude-plugin/plugin.json").exists());
    let settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(claude.join("settings.json")).unwrap())
            .unwrap();
    assert_eq!(
        settings["enabledPlugins"]["helper@acme"],
        serde_json::json!(true)
    );
}

#[test]
fn a_full_runner_still_refuses_a_plugin_scenery_did_not_install() {
    let (_tmp, mut env) = plugin_fixture(r#"{"enabledPlugins":{"helper@acme":true}}"#);
    env.presence = RunnerPresence::FullRunner;
    let installed = std::fs::read(env.home.join(".claude/plugins/installed_plugins.json")).unwrap();
    let d = remove(&["plugin:claude-code:helper@acme".to_string()], &env);
    assert_eq!(d.results[0].result, LocalOutcome::Refused);
    assert_eq!(d.results[0].message, PLUGIN_NOT_GOVERNED);
    assert!(d.refused);
    assert_eq!(
        std::fs::read(env.home.join(".claude/plugins/installed_plugins.json")).unwrap(),
        installed
    );
    assert!(env
        .home
        .join(".claude/plugins/cache/acme/helper/1.0.0")
        .exists());
}

#[test]
fn market_plugin_ids_are_refused_with_a_full_runner() {
    let tmp = tempfile::tempdir().unwrap();
    let env = env_with(RunnerPresence::FullRunner, tmp.path());
    let id = "plugin:shared:w@scn-o-r".to_string();
    let d = toggle(std::slice::from_ref(&id), false, &env);
    assert_eq!(d.results[0].result, LocalOutcome::Refused);
    let d = remove(std::slice::from_ref(&id), &env);
    assert_eq!(d.results[0].result, LocalOutcome::Refused);
    assert!(!env.root.as_std_path().exists(), "state was created");
}

/// A fixture home with one skill `a` in the shared folder, linked for Claude
/// Code. `own`: Scenery's auto-managed marker row says it is the user's own.
fn runner_skill(env: &LocalEnv, own: bool) -> (PathBuf, AppState) {
    use scenery_daemon::managed_paths::marker::{
        insert_db_marker, set_marker_provenance, ManagedPathMarker, Provenance,
    };
    let dir = env.home.join(".agents/skills/a");
    std::fs::create_dir_all(dir.join("scripts")).unwrap();
    std::fs::write(dir.join("SKILL.md"), "---\nname: a\n---\nbody\n").unwrap();
    std::fs::write(dir.join("scripts/run.sh"), "#!/bin/sh\n").unwrap();
    std::fs::create_dir_all(env.home.join(".claude/skills")).unwrap();
    std::os::unix::fs::symlink(&dir, env.home.join(".claude/skills/a")).unwrap();
    let state = AppState::bootstrap_in(env.root.clone()).unwrap();
    let c = rusqlite::Connection::open(state.db_path.as_std_path()).unwrap();
    let key = dir.to_string_lossy().to_string();
    insert_db_marker(
        &c,
        &ManagedPathMarker {
            path: key.clone(),
            kind: "skill".into(),
            slug: "a".into(),
            installation_id: Some("i".into()),
            source_sha256: "x".into(),
            migrated_at: "t".into(),
        },
    )
    .unwrap();
    set_marker_provenance(
        &c,
        &key,
        &Provenance {
            origin: own.then(|| "auto_managed".to_string()),
            skill_id: Some("sk-a".into()),
            ..Default::default()
        },
    )
    .unwrap();
    // The registry still stands behind an own skill.
    c.execute(
        "INSERT INTO installed_skills(skill_id, active_version, install_root, channel, current_status) \
         VALUES ('sk-a','1.0.0','/nowhere','stable','active')",
        [],
    )
    .unwrap();
    (dir, state)
}

#[test]
fn an_own_skill_is_turned_off_and_on_under_a_runner() {
    let _lock = crate::HOME_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let env = env_with(RunnerPresence::FullRunner, tmp.path());
    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", &env.home);
    let (dir, _state) = runner_skill(&env, true);
    let ids = vec!["skill:shared:a".to_string()];

    let off = toggle(&ids, false, &env);
    let off_exit = exit_code(&off.results, off.refused);
    let on = toggle(&ids, true, &env);
    let on_exit = exit_code(&on.results, on.refused);
    match prev_home {
        Some(v) => std::env::set_var("HOME", v),
        None => std::env::remove_var("HOME"),
    }

    assert_eq!(
        off.results[0].result,
        LocalOutcome::Disabled,
        "{}",
        off.results[0].message
    );
    assert_eq!((off_exit, off.kick), (0, true));
    assert!(!off.results[0].message.contains(env.home.to_str().unwrap()));
    assert_eq!(on.results[0].result, LocalOutcome::Enabled);
    assert_eq!((on_exit, on.kick), (0, true));
    assert!(dir.join("scripts/run.sh").exists());
    assert!(env.home.join(".claude/skills/a").exists());
}

#[test]
fn a_skill_that_is_not_the_users_own_stays_refused_under_a_runner() {
    let _lock = crate::HOME_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let env = env_with(RunnerPresence::FullRunner, tmp.path());
    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", &env.home);
    let (dir, _state) = runner_skill(&env, false);

    let d = toggle(&["skill:shared:a".to_string()], false, &env);
    match prev_home {
        Some(v) => std::env::set_var("HOME", v),
        None => std::env::remove_var("HOME"),
    }

    assert_eq!(d.results[0].result, LocalOutcome::Refused);
    assert_eq!(d.results[0].message, FULL_RUNNER_MSG);
    assert!(d.refused && !d.kick);
    assert_eq!(exit_code(&d.results, d.refused), 2);
    assert!(dir.join("SKILL.md").exists());
    assert!(env.home.join(".claude/skills/a").exists());
}
