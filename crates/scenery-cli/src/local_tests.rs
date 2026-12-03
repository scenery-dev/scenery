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
    let d = remove(&["plugin:claude-code:x@y".into(), "weird".into()], &env);
    assert_eq!(d.results[0].result, LocalOutcome::Unsupported);
    assert_eq!(d.results[1].result, LocalOutcome::NotFound);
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
