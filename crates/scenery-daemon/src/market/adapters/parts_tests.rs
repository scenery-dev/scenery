#![allow(clippy::unwrap_used)]
use super::*;
use crate::market::adapters::translate::parse;
use crate::market::adapters::Loss;
use crate::market::adapters::MarketPluginRecord;
use crate::market::plugin::{HookPart, McpPart};
use std::cell::RefCell;
use std::collections::BTreeMap;

/// A client that copies commands to `~/.fake/cmds/<n>.md` and agents to
/// `~/.fake/agents/<n>.md` (or, for a name starting `dir-`, a folder).
struct Fake;

impl PartsClient for Fake {
    fn client(&self) -> ClientId {
        ClientId::Codex
    }
    fn target_dirs(&self, home: &Path, _plugin: &str) -> Vec<PathBuf> {
        vec![home.join(".fake/cmds"), home.join(".fake/agents")]
    }
    fn command(&self, home: &Path, src: &Source) -> Translation {
        if src.name == "skipme" {
            return Translation::Skip {
                reason: SkipReason::NoMappedTools,
                note: None,
            };
        }
        let p = parse(src.text);
        let mut losses = Vec::new();
        let body = super::super::translate::rewrite_vars(&p.body, src.plugin_root, &mut losses);
        Translation::Write {
            out: Output::File {
                path: home.join(".fake/cmds").join(format!("{}.md", src.name)),
                bytes: body.into_bytes(),
            },
            losses,
        }
    }
    fn agent(&self, home: &Path, src: &Source) -> Translation {
        let path = home.join(".fake/agents").join(src.name);
        if src.name.starts_with("dir-") {
            return Translation::Write {
                out: Output::Dir {
                    path,
                    files: vec![
                        ("AGENT.md".into(), src.text.as_bytes().to_vec()),
                        ("sub/x.txt".into(), b"x".to_vec()),
                    ],
                },
                losses: vec![Loss {
                    code: "other_settings".into(),
                    detail: Some("color".into()),
                }],
            };
        }
        Translation::Write {
            out: Output::File {
                path: home.join(".fake/agents").join(format!("{}.md", src.name)),
                bytes: src.text.as_bytes().to_vec(),
            },
            losses: Vec::new(),
        }
    }
    fn name_taken(&self, _home: &Path, out: &Output, _kind: PartKind, _name: &str) -> bool {
        present(out.path())
    }
}

static FAKE: Fake = Fake;

struct Env {
    home: tempfile::TempDir,
    data: tempfile::TempDir,
    tree: tempfile::TempDir,
}

fn env() -> Env {
    let e = Env {
        home: tempfile::tempdir().unwrap(),
        data: tempfile::tempdir().unwrap(),
        tree: tempfile::tempdir().unwrap(),
    };
    fs::create_dir_all(e.home.path().join(".codex")).unwrap();
    put(
        e.tree.path(),
        "commands/edit.md",
        "Run ${CLAUDE_PLUGIN_ROOT}/a.sh ${CLAUDE_PLUGIN_DATA}\n",
    );
    put(e.tree.path(), "commands/two.md", "Two\n");
    put(e.tree.path(), "commands/skipme.md", "Skip\n");
    put(e.tree.path(), "agents/rev.md", "Review\n");
    e
}

fn put(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

fn fp(name: &str, dir: &str) -> FilePart {
    FilePart {
        name: name.into(),
        dest: format!("{dir}/{name}.md"),
    }
}

fn desc() -> PluginDescription {
    PluginDescription {
        item_id: "market:Owner/Repo:plugin:w".into(),
        name: "w".into(),
        description: None,
        version: "1.0.0".into(),
        repo: "Owner/Repo".into(),
        commit: "c".into(),
        folder: "plugins/w".into(),
        skills: Vec::new(),
        commands: vec!["edit".into(), "skipme".into(), "two".into()],
        agents: vec!["rev".into()],
        command_files: vec![
            fp("edit", "commands"),
            fp("skipme", "commands"),
            fp("two", "commands"),
        ],
        agent_files: vec![fp("rev", "agents")],
        command_dupes: Vec::new(),
        agent_dupes: Vec::new(),
        hooks: vec![HookPart {
            event: "SessionStart".into(),
            commands: vec!["x".into()],
        }],
        mcp_servers: vec![McpPart {
            name: "srv".into(),
            command: "npx".into(),
            env_vars: Vec::new(),
        }],
        lsp_servers: vec![McpPart {
            name: "ls".into(),
            command: "gopls".into(),
            env_vars: Vec::new(),
        }],
        also_runs: Vec::new(),
        manifests: vec!["claude".into()],
        entry: Default::default(),
        mcp_defs: Vec::new(),
        hook_sources: Vec::new(),
        unreadable: Vec::new(),
        files: Vec::new(),
    }
}

fn plan_of(e: &Env, d: &PluginDescription, installed: Option<&MarketPluginRecord>) -> ClientPlan {
    let taken = BTreeSet::new();
    let owned = BTreeSet::new();
    PartsPlanner(&FAKE).plan(
        d,
        &PlanCtx {
            home: e.home.path(),
            shared_taken: &taken,
            owned_marketplaces: &owned,
            installed,
            source: Some(e.tree.path()),
            store_root: None,
            other_config: &[],
        },
    )
}

type Saved = RefCell<Option<(ClientRecord, CreatedLedger)>>;

fn apply_with(
    e: &Env,
    d: &PluginDescription,
    plan: &ClientPlan,
    hooks: &PartsHooks,
    saved: &Saved,
) -> Result<(ClientRecord, CreatedLedger), ApplyError> {
    let ledger = CreatedLedger::default();
    let ctx = PartsCtx {
        home: e.home.path(),
        data_root: e.data.path(),
        tree: e.tree.path(),
        ledger: &ledger,
        hooks,
    };
    apply_parts(&ctx, &FAKE, d, plan, &mut |r, l| {
        *saved.borrow_mut() = Some((r.clone(), l.clone()));
        Ok(())
    })
}

fn apply(e: &Env, d: &PluginDescription) -> (ClientRecord, CreatedLedger) {
    let plan = plan_of(e, d, None);
    apply_with(e, d, &plan, &PartsHooks::real(), &RefCell::new(None)).unwrap()
}

/// Every path under `root` with a kind and a content summary.
fn snapshot(root: &Path) -> BTreeMap<String, String> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        for e in fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            let rel = p.strip_prefix(root).unwrap().display().to_string();
            let m = fs::symlink_metadata(&p).unwrap();
            if m.is_dir() {
                out.insert(rel, "dir".into());
                walk(root, &p, out);
            } else if m.file_type().is_symlink() {
                out.insert(rel, "link".into());
            } else {
                out.insert(rel, sha_hex(&fs::read(&p).unwrap()));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn read(e: &Env, rel: &str) -> String {
    fs::read_to_string(e.home.path().join(rel)).unwrap()
}

// Windows: AI-client config locations and files differ on Windows (Clients plan).
#[cfg(unix)]
#[test]
fn plan_lists_translated_parts_with_paths_and_losses() {
    let e = env();
    let p = plan_of(&e, &desc(), None);
    assert_eq!(p.delivery, Delivery::Parts);
    assert_eq!(p.summary, Summary::SomeParts);
    let part = |k, n: &str| p.parts.iter().find(|x| x.kind == k && x.name == n).unwrap();
    let edit = part(PartKind::Command, "edit");
    assert_eq!(edit.delivery, PartDelivery::Translated);
    assert_eq!(edit.path.as_deref(), Some("~/.fake/cmds/edit.md"));
    assert_eq!(
        edit.losses,
        vec![Loss {
            code: "claude_variables".into(),
            detail: Some("CLAUDE_PLUGIN_DATA".into())
        }]
    );
    let skip = part(PartKind::Command, "skipme");
    assert_eq!(skip.delivery, PartDelivery::Skipped);
    assert_eq!(skip.reason, Some(SkipReason::NoMappedTools));
    assert_eq!(
        part(PartKind::Hook, "SessionStart").reason,
        Some(SkipReason::NotYet)
    );
    assert_eq!(
        part(PartKind::McpServer, "srv").reason,
        Some(SkipReason::NotYet)
    );
    assert_eq!(
        part(PartKind::LspServer, "ls").reason,
        Some(SkipReason::NoClientSupport)
    );
    // Planning writes nothing.
    assert!(!e.home.path().join(".fake").exists());

    // Only translated parts and everything delivered: "everything".
    let mut d = desc();
    d.commands = vec!["two".into()];
    d.command_files = vec![fp("two", "commands")];
    d.agents.clear();
    d.agent_files.clear();
    d.hooks.clear();
    d.mcp_servers.clear();
    d.lsp_servers.clear();
    assert_eq!(plan_of(&e, &d, None).summary, Summary::Everything);
    // Nothing to deliver: "nothing_yet".
    d.commands.clear();
    d.command_files.clear();
    let p = plan_of(&e, &d, None);
    assert_eq!(p.summary, Summary::NothingYet);
    assert_eq!(p.delivery, Delivery::None);
    // Without a readable tree the translated parts are skipped unreadable.
    let taken = BTreeSet::new();
    let owned = BTreeSet::new();
    let p = PartsPlanner(&FAKE).plan(
        &desc(),
        &PlanCtx {
            home: e.home.path(),
            shared_taken: &taken,
            owned_marketplaces: &owned,
            installed: None,
            source: None,
            store_root: None,
            other_config: &[],
        },
    );
    let edit = p.parts.iter().find(|x| x.name == "edit").unwrap();
    assert_eq!(edit.reason, Some(SkipReason::Unreadable));
}

// Windows: AI-client config locations and files differ on Windows (Clients plan).
#[cfg(unix)]
#[test]
fn existing_file_is_name_taken_and_untouched() {
    let e = env();
    put(e.home.path(), ".fake/cmds/edit.md", "mine\n");
    let p = plan_of(&e, &desc(), None);
    let edit = p.parts.iter().find(|x| x.name == "edit").unwrap();
    assert_eq!(edit.delivery, PartDelivery::Skipped);
    assert_eq!(edit.reason, Some(SkipReason::NameTaken));
    assert_eq!(edit.path.as_deref(), Some("~/.fake/cmds/edit.md"));
    let (rec, _) = apply_with(&e, &desc(), &p, &PartsHooks::real(), &RefCell::new(None)).unwrap();
    assert_eq!(read(&e, ".fake/cmds/edit.md"), "mine\n");
    assert!(rec.skipped.iter().any(|s| s.name == "edit"));
    assert!(!rec.files.iter().any(|w| w.path.ends_with("edit.md")));
}

#[cfg(unix)]
#[test]
fn symlinked_target_folder_blocks_the_client() {
    let e = env();
    let elsewhere = tempfile::tempdir().unwrap();
    fs::create_dir_all(e.home.path().join(".fake")).unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), e.home.path().join(".fake/cmds")).unwrap();
    let p = plan_of(&e, &desc(), None);
    assert_eq!(p.summary, Summary::Blocked);
    assert_eq!(p.delivery, Delivery::None);
    let b = p.blocked.as_ref().unwrap();
    assert_eq!(b.reason, "folder_unusable");
    assert_eq!(
        b.message,
        "~/.fake/cmds is a link to another folder; Scenery does not write through links."
    );
    let before = snapshot(elsewhere.path());
    let err = apply_with(&e, &desc(), &p, &PartsHooks::real(), &RefCell::new(None)).unwrap_err();
    assert!(matches!(err, ApplyError::Blocked(_)));
    assert_eq!(snapshot(elsewhere.path()), before);
    // The client folder itself.
    let e2 = env();
    fs::remove_dir(e2.home.path().join(".codex")).unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), e2.home.path().join(".codex")).unwrap();
    assert_eq!(plan_of(&e2, &desc(), None).summary, Summary::Blocked);
}

// Windows: AI-client config locations and files differ on Windows (Clients plan).
#[cfg(unix)]
#[test]
fn apply_writes_and_records_every_path_with_hash() {
    let e = env();
    let (rec, ledger) = apply(&e, &desc());
    assert_eq!(rec.delivery, Delivery::Parts);
    assert_eq!(rec.status, "partial"); // skipme, hooks, mcp, lsp are skipped
    assert!(rec.enabled);
    let paths: Vec<&str> = rec.files.iter().map(|w| w.path.as_str()).collect();
    let h = e.home.path().display().to_string();
    assert_eq!(
        paths,
        vec![
            format!("{h}/.fake/cmds/edit.md"),
            format!("{h}/.fake/cmds/two.md"),
            format!("{h}/.fake/agents/rev.md"),
        ]
    );
    for w in &rec.files {
        assert_eq!(w.kind, "file");
        assert_eq!(w.hash, sha_hex(&fs::read(&w.path).unwrap()));
    }
    assert_eq!(rec.files[0].part.as_deref(), Some("command:edit"));
    assert_eq!(rec.files[2].part.as_deref(), Some("agent:rev"));
    assert_eq!(rec.delivered.len(), 3);
    assert!(rec.skipped.iter().any(|s| s.name == "skipme"));
    // ${CLAUDE_PLUGIN_ROOT} became the store path.
    let store = plugin_store(e.data.path(), &marketplace_name("owner/repo"), "w");
    assert_eq!(
        read(&e, ".fake/cmds/edit.md"),
        format!("Run {}/a.sh ${{CLAUDE_PLUGIN_DATA}}\n", store.display())
    );
    assert!(ledger.dirs.contains(&format!("{h}/.fake")));
    assert!(ledger.dirs.contains(&format!("{h}/.fake/cmds")));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&rec.files[0].path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o644);
    }
    // No temp file is left behind.
    let names: Vec<String> = fs::read_dir(e.home.path().join(".fake/cmds"))
        .unwrap()
        .map(|x| x.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(names.iter().all(|n| !n.contains("scn-tmp")), "{names:?}");
    // The scratch folder is gone.
    assert!(!e.data.path().join("market/plugin-tmp").exists());
}

#[test]
fn crash_after_each_file_is_undone() {
    for crash_at in 0..3usize {
        let e = env();
        let before = snapshot(e.home.path());
        let d = desc();
        let plan = plan_of(&e, &d, None);
        let hooks = PartsHooks {
            after_file: Box::new(move |i| {
                if i == crash_at {
                    StepHook::Crash
                } else {
                    StepHook::Go
                }
            }),
        };
        let saved: Saved = RefCell::new(None);
        let err = apply_with(&e, &d, &plan, &hooks, &saved).unwrap_err();
        assert!(matches!(err, ApplyError::Crash), "{crash_at}");
        let (rec, mut ledger) = saved.borrow().clone().unwrap();
        assert_eq!(rec.files.len(), crash_at + 1);
        remove_parts(
            e.home.path(),
            e.data.path(),
            &rec,
            &mut ledger,
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(snapshot(e.home.path()), before, "crash at {crash_at}");
    }
}

#[test]
fn failure_undoes_only_this_client() {
    let e = env();
    put(e.home.path(), ".fake/cmds/other.md", "someone else's\n");
    put(e.home.path(), ".codex/keep.txt", "keep\n");
    let before = snapshot(e.home.path());
    let d = desc();
    let plan = plan_of(&e, &d, None);
    let hooks = PartsHooks {
        after_file: Box::new(|i| if i == 1 { StepHook::Fail } else { StepHook::Go }),
    };
    let err = apply_with(&e, &d, &plan, &hooks, &RefCell::new(None)).unwrap_err();
    assert!(matches!(err, ApplyError::Failed { .. }), "{err:?}");
    assert_eq!(snapshot(e.home.path()), before);
    assert_eq!(read(&e, ".fake/cmds/other.md"), "someone else's\n");
}

#[test]
fn file_appearing_between_plan_and_write_becomes_name_taken() {
    let e = env();
    let d = desc();
    let plan = plan_of(&e, &d, None);
    // It appears after the plan, before apply.
    put(e.home.path(), ".fake/cmds/two.md", "mine\n");
    let saved: Saved = RefCell::new(None);
    let (rec, _) = apply_with(&e, &d, &plan, &PartsHooks::real(), &saved).unwrap();
    assert_eq!(read(&e, ".fake/cmds/two.md"), "mine\n");
    assert!(rec
        .skipped
        .iter()
        .any(|s| s.name == "two" && s.reason == Some(SkipReason::NameTaken)));
    assert!(!rec.files.iter().any(|w| w.path.ends_with("two.md")));

    // It appears after the record naming it was saved and before the write:
    // the write finds it, the part becomes name_taken and the record is
    // saved again without the path, so removal can never touch the file.
    let e = env();
    let plan = plan_of(&e, &d, None);
    let home = e.home.path().to_path_buf();
    let last: Saved = RefCell::new(None);
    let ledger = CreatedLedger::default();
    let hooks = PartsHooks::real();
    let ctx = PartsCtx {
        home: e.home.path(),
        data_root: e.data.path(),
        tree: e.tree.path(),
        ledger: &ledger,
        hooks: &hooks,
    };
    let (rec, _) = apply_parts(&ctx, &FAKE, &d, &plan, &mut |r, l| {
        *last.borrow_mut() = Some((r.clone(), l.clone()));
        if r.files.last().is_some_and(|w| w.path.ends_with("two.md"))
            && !home.join(".fake/cmds/two.md").exists()
        {
            put(&home, ".fake/cmds/two.md", "late\n");
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(read(&e, ".fake/cmds/two.md"), "late\n");
    assert!(!rec.files.iter().any(|w| w.path.ends_with("two.md")));
    assert!(rec.skipped.iter().any(|s| s.name == "two"));
    let (saved_rec, _) = last.borrow().clone().unwrap();
    assert!(!saved_rec.files.iter().any(|w| w.path.ends_with("two.md")));
}

#[test]
fn placing_a_file_never_replaces_one_that_is_there() {
    let d = tempfile::tempdir().unwrap();
    let tmp = d.path().join("tmp");
    let target = d.path().join("target");
    fs::write(&tmp, "ours").unwrap();
    fs::write(&target, "theirs").unwrap();
    assert!(matches!(place_file(&tmp, &target), Err(WriteErr::Exists)));
    assert_eq!(fs::read_to_string(&target).unwrap(), "theirs");
    fs::remove_file(&target).unwrap();
    place_file(&tmp, &target).unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), "ours");
}

// Windows: AI-client config locations and files differ on Windows (Clients plan).
#[cfg(unix)]
#[test]
fn remove_deletes_unchanged_and_sets_aside_edited() {
    let e = env();
    let (rec, mut ledger) = apply(&e, &desc());
    fs::write(e.home.path().join(".fake/cmds/edit.md"), "my edit\n").unwrap();
    let mut aside = Vec::new();
    remove_parts(e.home.path(), e.data.path(), &rec, &mut ledger, &mut aside).unwrap();
    assert!(!e.home.path().join(".fake/cmds/two.md").exists());
    assert!(!e.home.path().join(".fake/agents/rev.md").exists());
    // Codex stands in for the client.
    let kept = e.home.path().join("Scenery-restored/w-codex-edit/edit.md");
    assert_eq!(fs::read_to_string(&kept).unwrap(), "my edit\n");
    assert_eq!(aside, vec![kept.display().to_string()]);
    assert!(!e.home.path().join(".fake").exists());
    // A second removal has nothing left to do.
    remove_parts(
        e.home.path(),
        e.data.path(),
        &rec,
        &mut ledger,
        &mut Vec::new(),
    )
    .unwrap();
}

// Windows: AI-client config locations and files differ on Windows (Clients plan).
#[cfg(unix)]
#[test]
fn created_folders_are_removed_only_when_empty() {
    let e = env();
    let (rec, mut ledger) = apply(&e, &desc());
    put(e.home.path(), ".fake/cmds/theirs.md", "theirs\n");
    remove_parts(
        e.home.path(),
        e.data.path(),
        &rec,
        &mut ledger,
        &mut Vec::new(),
    )
    .unwrap();
    assert!(e.home.path().join(".fake/cmds/theirs.md").exists());
    assert!(e.home.path().join(".fake/cmds").is_dir());
    // The emptied agents folder (Scenery made it) is gone; the busy ones stay in the ledger.
    assert!(!e.home.path().join(".fake/agents").exists());
    assert!(ledger.dirs.iter().any(|d| d.ends_with("/.fake/cmds")));
}

#[test]
fn turn_off_parks_and_turn_on_restores_edits() {
    let e = env();
    let (mut rec, _) = apply(&e, &desc());
    fs::write(e.home.path().join(".fake/cmds/edit.md"), "my edit\n").unwrap();
    toggle(&e, &mut rec, false).unwrap();
    assert!(!rec.enabled);
    assert!(rec.files.is_empty());
    assert_eq!(rec.parked.len(), 3);
    assert!(!e.home.path().join(".fake/cmds/edit.md").exists());
    assert!(!e.home.path().join(".fake/cmds/two.md").exists());
    assert!(Path::new(&rec.parked[0].at).exists());
    // Off twice changes nothing.
    toggle(&e, &mut rec, false).unwrap();
    toggle(&e, &mut rec, true).unwrap();
    assert!(rec.enabled);
    assert!(rec.parked.is_empty());
    assert_eq!(rec.files.len(), 3);
    assert_eq!(read(&e, ".fake/cmds/edit.md"), "my edit\n");
    assert_eq!(read(&e, ".fake/cmds/two.md"), "Two\n");
    // Removal still sees the edit.
    let mut ledger = CreatedLedger::default();
    let mut aside = Vec::new();
    remove_parts(e.home.path(), e.data.path(), &rec, &mut ledger, &mut aside).unwrap();
    assert_eq!(aside.len(), 1);
}

// Windows: AI-client config locations and files differ on Windows (Clients plan).
#[cfg(unix)]
#[test]
fn turn_on_with_destination_taken_fails_and_keeps_parked() {
    let e = env();
    let (mut rec, _) = apply(&e, &desc());
    toggle(&e, &mut rec, false).unwrap();
    put(e.home.path(), ".fake/cmds/two.md", "taken\n");
    let before = rec.clone();
    let err = toggle(&e, &mut rec, true).unwrap_err();
    assert!(err.contains("~/.fake/cmds/two.md"), "{err}");
    assert_eq!(rec, before);
    assert_eq!(read(&e, ".fake/cmds/two.md"), "taken\n");
    for p in &rec.parked {
        assert!(Path::new(&p.at).exists());
    }
    assert!(!e.home.path().join(".fake/cmds/edit.md").exists());
    // Remove while off deletes the parked copies and keeps the user's file.
    let mut ledger = CreatedLedger::default();
    remove_parts(
        e.home.path(),
        e.data.path(),
        &rec,
        &mut ledger,
        &mut Vec::new(),
    )
    .unwrap();
    for p in &rec.parked {
        assert!(!Path::new(&p.at).exists());
    }
    assert_eq!(read(&e, ".fake/cmds/two.md"), "taken\n");
}

fn toggle(e: &Env, rec: &mut ClientRecord, on: bool) -> Result<(), String> {
    set_parts_enabled(
        e.home.path(),
        e.data.path(),
        "w@scn-owner-repo",
        rec,
        &mut CreatedLedger::default(),
        &mut |_, _| Ok(()),
        on,
    )
}

fn installed_record(client: &ClientRecord) -> MarketPluginRecord {
    MarketPluginRecord {
        provenance: crate::managed_paths::local::MarketProvenance {
            origin: "local_market".into(),
            item_id: "market:Owner/Repo:plugin:w".into(),
            repo: "Owner/Repo".into(),
            commit: "c".into(),
            content_hash: "h".into(),
            accepted_findings: false,
            installed_at: "now".into(),
            update_backups: Vec::new(),
            edited_backups: Vec::new(),
            updating_to: None,
            part_of: None,
        },
        name: "w".into(),
        version: "1.0.0".into(),
        marketplace: "scn-owner-repo".into(),
        shared_skills: Vec::new(),
        clients: vec![client.clone()],
        adding: None,
        parts: None,
        installed_fingerprint: None,
        store: None,
    }
}

fn update_with(
    e: &Env,
    d: &PluginDescription,
    old: &ClientRecord,
    ledger: &CreatedLedger,
    scratch: &Path,
    aside: &mut Vec<String>,
) -> Result<(ClientRecord, CreatedLedger), String> {
    update_full(
        e,
        d,
        old,
        ledger,
        scratch,
        aside,
        &PartsHooks::real(),
        &RefCell::new(None),
    )
}

#[allow(clippy::too_many_arguments)]
fn update_full(
    e: &Env,
    d: &PluginDescription,
    old: &ClientRecord,
    ledger: &CreatedLedger,
    scratch: &Path,
    aside: &mut Vec<String>,
    hooks: &PartsHooks,
    saved: &Saved,
) -> Result<(ClientRecord, CreatedLedger), String> {
    let installed = installed_record(old);
    let plan = plan_of(e, d, Some(&installed));
    let ctx = PartsCtx {
        home: e.home.path(),
        data_root: e.data.path(),
        tree: e.tree.path(),
        ledger,
        hooks,
    };
    update_parts(&ctx, &FAKE, d, &plan, old, scratch, aside, &mut |r, l| {
        *saved.borrow_mut() = Some((r.clone(), l.clone()));
        Ok(())
    })
}

#[test]
fn update_swaps_changed_removes_dropped_adds_new() {
    let e = env();
    let (rec, ledger) = apply(&e, &desc());
    // New version: edit changes, two is dropped, rev stays, extra is new.
    put(e.tree.path(), "commands/edit.md", "Edit v2\n");
    put(e.tree.path(), "commands/extra.md", "Extra\n");
    let mut d = desc();
    d.commands = vec!["edit".into(), "extra".into()];
    d.command_files = vec![fp("edit", "commands"), fp("extra", "commands")];
    let scratch = tempfile::tempdir().unwrap();
    let mut aside = Vec::new();
    let (new, _) = update_with(&e, &d, &rec, &ledger, scratch.path(), &mut aside).unwrap();
    assert_eq!(read(&e, ".fake/cmds/edit.md"), "Edit v2\n");
    assert_eq!(read(&e, ".fake/cmds/extra.md"), "Extra\n");
    assert!(!e.home.path().join(".fake/cmds/two.md").exists());
    assert_eq!(read(&e, ".fake/agents/rev.md"), "Review\n");
    assert!(aside.is_empty());
    let names: Vec<&str> = new.files.iter().filter_map(|w| w.part.as_deref()).collect();
    assert_eq!(names, vec!["command:edit", "command:extra", "agent:rev"]);
    for w in &new.files {
        assert_eq!(w.hash, sha_hex(&fs::read(&w.path).unwrap()));
    }
    assert!(fs::read_dir(scratch.path()).unwrap().next().is_none());

    // A user's file in the way of a new part: that part is skipped.
    let (rec2, ledger2) = (new.clone(), CreatedLedger::default());
    put(e.tree.path(), "commands/fresh.md", "Fresh\n");
    put(e.home.path(), ".fake/cmds/fresh.md", "mine\n");
    d.commands.push("fresh".into());
    d.command_files.push(fp("fresh", "commands"));
    let (new2, _) = update_with(&e, &d, &rec2, &ledger2, scratch.path(), &mut Vec::new()).unwrap();
    assert_eq!(read(&e, ".fake/cmds/fresh.md"), "mine\n");
    assert!(new2
        .skipped
        .iter()
        .any(|s| s.name == "fresh" && s.reason == Some(SkipReason::NameTaken)));
}

// Windows: AI-client config locations and files differ on Windows (Clients plan).
#[cfg(unix)]
#[test]
fn update_with_edited_file_sets_it_aside() {
    let e = env();
    let (rec, ledger) = apply(&e, &desc());
    fs::write(e.home.path().join(".fake/cmds/edit.md"), "my edit\n").unwrap();
    put(e.tree.path(), "commands/edit.md", "Edit v2\n");
    let scratch = tempfile::tempdir().unwrap();
    let mut aside = Vec::new();
    let (new, _) = update_with(&e, &desc(), &rec, &ledger, scratch.path(), &mut aside).unwrap();
    assert_eq!(read(&e, ".fake/cmds/edit.md"), "Edit v2\n");
    let kept = e.home.path().join("Scenery-restored/w-codex-edit/edit.md");
    assert_eq!(fs::read_to_string(&kept).unwrap(), "my edit\n");
    assert_eq!(aside, vec![kept.display().to_string()]);
    assert!(new
        .files
        .iter()
        .any(|w| w.part.as_deref() == Some("command:edit")));

    // A part whose new source cannot be read is skipped; the edit of the
    // dropped file is kept, not lost.
    let e = env();
    let (rec, ledger) = apply(&e, &desc());
    fs::write(e.home.path().join(".fake/cmds/edit.md"), "my edit\n").unwrap();
    let before = snapshot(e.home.path());
    let mut d = desc();
    d.command_files[0] = FilePart {
        name: "edit".into(),
        dest: "commands/gone.md".into(),
    };
    let scratch = tempfile::tempdir().unwrap();
    let (new, _) = update_with(&e, &d, &rec, &ledger, scratch.path(), &mut Vec::new()).unwrap();
    assert!(new
        .skipped
        .iter()
        .any(|s| s.name == "edit" && s.reason == Some(SkipReason::Unreadable)));
    // The edit of the dropped file was kept, not lost.
    assert!(e
        .home
        .path()
        .join("Scenery-restored/w-codex-edit/edit.md")
        .exists());
    assert_ne!(snapshot(e.home.path()), before);
}

#[test]
fn folder_outputs_are_written_hashed_and_removed() {
    let e = env();
    put(e.tree.path(), "agents/dir-a.md", "Agent A\n");
    let mut d = desc();
    d.agents = vec!["dir-a".into()];
    d.agent_files = vec![fp("dir-a", "agents")];
    let (rec, mut ledger) = apply(&e, &d);
    let w = rec.files.iter().find(|w| w.kind == "dir").unwrap();
    let dir = e.home.path().join(".fake/agents/dir-a");
    assert_eq!(
        fs::read_to_string(dir.join("AGENT.md")).unwrap(),
        "Agent A\n"
    );
    assert_eq!(w.hash, tree_fingerprint_clean(&dir).unwrap());
    assert_eq!(w.part.as_deref(), Some("agent:dir-a"));
    let part = rec.delivered.iter().find(|p| p.name == "dir-a").unwrap();
    assert_eq!(part.losses.len(), 1);
    // Edited folder: set aside whole.
    fs::write(dir.join("sub/x.txt"), "changed").unwrap();
    let mut aside = Vec::new();
    remove_parts(e.home.path(), e.data.path(), &rec, &mut ledger, &mut aside).unwrap();
    assert!(!dir.exists());
    assert!(e
        .home
        .path()
        .join("Scenery-restored/w-codex-dir-a/sub/x.txt")
        .exists());
    assert_eq!(aside.len(), 1);
}

#[test]
fn store_is_written_and_removed() {
    let data = tempfile::tempdir().unwrap();
    let staged = tempfile::tempdir().unwrap();
    put(staged.path(), "commands/a.md", "A\n");
    let staged_path = staged.path().join("tree");
    fs::create_dir_all(&staged_path).unwrap();
    put(&staged_path, "commands/a.md", "A\n");
    let w = write_store(data.path(), "scn-o-r", "w", &staged_path).unwrap();
    let dest = plugin_store(data.path(), "scn-o-r", "w");
    assert_eq!(dest, data.path().join("market/plugins/scn-o-r/w"));
    assert_eq!(w.path, dest.display().to_string());
    assert_eq!(w.kind, "dir");
    assert_eq!(w.hash, tree_fingerprint_clean(&dest).unwrap());
    assert!(!staged_path.exists());
    // A second version replaces the first.
    let staged2 = staged.path().join("tree2");
    put(&staged2, "commands/a.md", "B\n");
    let w2 = write_store(data.path(), "scn-o-r", "w", &staged2).unwrap();
    assert_ne!(w2.hash, w.hash);
    assert_eq!(
        fs::read_to_string(dest.join("commands/a.md")).unwrap(),
        "B\n"
    );
    assert_eq!(fs::read_dir(dest.parent().unwrap()).unwrap().count(), 1);
    remove_store(data.path(), &w2).unwrap();
    assert!(!dest.exists());
    assert!(!data.path().join("market/plugins").exists());
    // Never outside the store.
    let bad = WrittenPath {
        path: data.path().display().to_string(),
        kind: "dir".into(),
        hash: String::new(),
        part: None,
        next_hash: None,
    };
    assert!(remove_store(data.path(), &bad).is_err());
    assert!(data.path().exists());
}

#[cfg(unix)]
fn only_commands(name: &str, cmds: &[&str]) -> PluginDescription {
    let mut d = desc();
    d.name = name.into();
    d.commands = cmds.iter().map(|c| c.to_string()).collect();
    d.command_files = cmds.iter().map(|c| fp(c, "commands")).collect();
    d.agents.clear();
    d.agent_files.clear();
    d
}

fn apply_on(
    e: &Env,
    d: &PluginDescription,
    ledger: &CreatedLedger,
) -> (ClientRecord, CreatedLedger) {
    let plan = plan_of(e, d, None);
    let ctx = PartsCtx {
        home: e.home.path(),
        data_root: e.data.path(),
        tree: e.tree.path(),
        ledger,
        hooks: &PartsHooks::real(),
    };
    apply_parts(&ctx, &FAKE, d, &plan, &mut |_, _| Ok(())).unwrap()
}

fn toggle_with(
    e: &Env,
    rec: &mut ClientRecord,
    ledger: &mut CreatedLedger,
    saves: &RefCell<Vec<(ClientRecord, CreatedLedger)>>,
    on: bool,
) {
    set_parts_enabled(
        e.home.path(),
        e.data.path(),
        "w@scn-owner-repo",
        rec,
        ledger,
        &mut |r, l| {
            saves.borrow_mut().push((r.clone(), l.clone()));
            Ok(())
        },
        on,
    )
    .unwrap();
}

#[cfg(unix)]
#[test]
fn turn_on_recreates_a_folder_another_plugin_swept() {
    let e = env();
    put(e.tree.path(), "commands/a1.md", "A\n");
    put(e.tree.path(), "commands/b1.md", "B\n");
    let da = only_commands("wa", &["a1"]);
    let db = only_commands("wb", &["b1"]);
    let (rec_a, ledger) = apply_on(&e, &da, &CreatedLedger::default());
    let (mut rec_b, mut ledger) = apply_on(&e, &db, &ledger);
    toggle_with(
        &e,
        &mut rec_b,
        &mut ledger,
        &RefCell::new(Vec::new()),
        false,
    );
    // A goes: the shared folders are empty and swept.
    remove_parts(
        e.home.path(),
        e.data.path(),
        &rec_a,
        &mut ledger,
        &mut Vec::new(),
    )
    .unwrap();
    assert!(!e.home.path().join(".fake").exists());
    // B comes back: the folders are made again, and noted before they are made.
    let saves = RefCell::new(Vec::new());
    toggle_with(&e, &mut rec_b, &mut ledger, &saves, true);
    assert_eq!(read(&e, ".fake/cmds/b1.md"), "B\n");
    let h = e.home.path().display().to_string();
    assert!(saves.borrow()[0]
        .1
        .dirs
        .contains(&format!("{h}/.fake/cmds")));
    assert!(ledger.dirs.contains(&format!("{h}/.fake")));
    // Removing it sweeps them again.
    remove_parts(
        e.home.path(),
        e.data.path(),
        &rec_b,
        &mut ledger,
        &mut Vec::new(),
    )
    .unwrap();
    assert!(!e.home.path().join(".fake").exists());
    assert!(ledger.dirs.is_empty());
    // Never through a link.
    let e = env();
    let (mut rec, mut ledger) = apply_on(
        &e,
        &only_commands("wa", &["edit"]),
        &CreatedLedger::default(),
    );
    toggle_with(&e, &mut rec, &mut ledger, &RefCell::new(Vec::new()), false);
    let elsewhere = tempfile::tempdir().unwrap();
    scenery_core::fs_retry::remove_dir_all(&e.home.path().join(".fake")).unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), e.home.path().join(".fake")).unwrap();
    let err = set_parts_enabled(
        e.home.path(),
        e.data.path(),
        "w@scn-owner-repo",
        &mut rec,
        &mut ledger,
        &mut |_, _| Ok(()),
        true,
    );
    assert!(err.is_err());
    assert!(fs::read_dir(elsewhere.path()).unwrap().next().is_none());
}

/// The home as it was before the install, plus the one kept copy of the edit.
#[cfg(unix)]
fn assert_clean_with_kept_edit(
    e: &Env,
    before: &BTreeMap<String, String>,
    slug: &str,
    name: &str,
    text: &str,
    ctx: &str,
) {
    let mut now = snapshot(e.home.path());
    let kept_dir = format!("Scenery-restored/{slug}");
    let kept = format!("{kept_dir}/{name}");
    assert_eq!(
        fs::read_to_string(e.home.path().join(&kept)).unwrap(),
        text,
        "{ctx}"
    );
    now.remove(&kept);
    now.remove(&kept_dir);
    now.remove("Scenery-restored");
    assert_eq!(&now, before, "{ctx}");
}

// Windows: AI-client config locations and files differ on Windows (Clients plan).
#[cfg(unix)]
#[test]
fn turn_off_and_on_survive_a_crash_after_each_move() {
    let h = |e: &Env| e.home.path().display().to_string();
    // Turn off: crash after k of 3 moves.
    for k in 0..=3usize {
        let e = env();
        let before = snapshot(e.home.path());
        let (mut rec, mut ledger) = apply_on(&e, &desc(), &CreatedLedger::default());
        fs::write(e.home.path().join(".fake/cmds/edit.md"), "my edit\n").unwrap();
        let saves = RefCell::new(Vec::new());
        toggle_with(&e, &mut rec, &mut ledger, &saves, false);
        let (pre, pre_ledger) = saves.borrow()[0].clone();
        // Undo the last (3 - k) moves by hand: that is the state a crash leaves.
        for p in rec.parked.iter().skip(k) {
            move_path(Path::new(&p.at), Path::new(&p.file.path)).unwrap();
        }
        let mut ledger = pre_ledger;
        remove_parts(
            e.home.path(),
            e.data.path(),
            &pre,
            &mut ledger,
            &mut Vec::new(),
        )
        .unwrap();
        assert_clean_with_kept_edit(
            &e,
            &before,
            "w-codex-edit",
            "edit.md",
            "my edit\n",
            &format!("off k={k} {}", h(&e)),
        );
    }
    // Turn on: crash after k of 3 moves.
    for k in 0..=3usize {
        let e = env();
        let before = snapshot(e.home.path());
        let (mut rec, mut ledger) = apply_on(&e, &desc(), &CreatedLedger::default());
        fs::write(e.home.path().join(".fake/cmds/edit.md"), "my edit\n").unwrap();
        toggle_with(&e, &mut rec, &mut ledger, &RefCell::new(Vec::new()), false);
        let parked = rec.parked.clone();
        let saves = RefCell::new(Vec::new());
        toggle_with(&e, &mut rec, &mut ledger, &saves, true);
        let (pre, pre_ledger) = saves.borrow()[0].clone();
        for p in parked.iter().skip(k) {
            move_path(Path::new(&p.file.path), Path::new(&p.at)).unwrap();
        }
        let mut ledger = pre_ledger;
        remove_parts(
            e.home.path(),
            e.data.path(),
            &pre,
            &mut ledger,
            &mut Vec::new(),
        )
        .unwrap();
        assert_clean_with_kept_edit(
            &e,
            &before,
            "w-codex-edit",
            "edit.md",
            "my edit\n",
            &format!("on k={k}"),
        );
    }
}

// Windows: AI-client config locations and files differ on Windows (Clients plan).
#[cfg(unix)]
#[test]
fn update_survives_a_crash_after_each_step() {
    for crash_at in 0..=2usize {
        let e = env();
        let before = snapshot(e.home.path());
        let (rec, ledger) = apply(&e, &desc());
        fs::write(e.home.path().join(".fake/cmds/two.md"), "my edit\n").unwrap();
        put(e.tree.path(), "commands/edit.md", "Edit v2\n");
        put(e.tree.path(), "commands/extra.md", "Extra\n");
        let mut d = desc();
        d.commands = vec!["edit".into(), "extra".into()];
        d.command_files = vec![fp("edit", "commands"), fp("extra", "commands")];
        let hooks = PartsHooks {
            after_file: Box::new(move |i| {
                if i == crash_at {
                    StepHook::Crash
                } else {
                    StepHook::Go
                }
            }),
        };
        let saved: Saved = RefCell::new(None);
        let scratch = tempfile::tempdir().unwrap();
        let err = update_full(
            &e,
            &d,
            &rec,
            &ledger,
            scratch.path(),
            &mut Vec::new(),
            &hooks,
            &saved,
        )
        .unwrap_err();
        assert_eq!(err, INJECTED_CRASH);
        let (last, mut led) = saved.borrow().clone().unwrap();
        // Writes done so far are visible on disk.
        assert_eq!(
            e.home.path().join(".fake/cmds/edit.md").exists(),
            crash_at >= 1
        );
        remove_parts(
            e.home.path(),
            e.data.path(),
            &last,
            &mut led,
            &mut Vec::new(),
        )
        .unwrap();
        assert_clean_with_kept_edit(
            &e,
            &before,
            "w-codex-two",
            "two.md",
            "my edit\n",
            &format!("update crash {crash_at}"),
        );
    }
}

#[test]
fn update_of_a_turned_off_client_is_refused_with_the_documented_value() {
    let e = env();
    let (mut rec, ledger) = apply(&e, &desc());
    toggle(&e, &mut rec, false).unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let err = update_with(&e, &desc(), &rec, &ledger, scratch.path(), &mut Vec::new()).unwrap_err();
    assert_eq!(err, UPDATE_TURNED_OFF);
    assert_eq!(UPDATE_TURNED_OFF, "client_turned_off");
}

#[test]
fn deletion_paths_must_be_exactly_inside_their_folders() {
    // remove_store: `..` after the root is refused.
    let data = tempfile::tempdir().unwrap();
    fs::create_dir_all(data.path().join("market/plugins")).unwrap();
    fs::create_dir_all(data.path().join("victim")).unwrap();
    let bad = WrittenPath {
        path: data
            .path()
            .join("market/plugins/../../victim")
            .display()
            .to_string(),
        kind: "dir".into(),
        hash: String::new(),
        part: None,
        next_hash: None,
    };
    assert!(remove_store(data.path(), &bad).is_err());
    assert!(data.path().join("victim").exists());
    // remove_parts: a parked path with `..`, or in another `market/parked`, is left alone.
    let e = env();
    let (mut rec, _) = apply(&e, &desc());
    fs::create_dir_all(e.data.path().join("market/parked")).unwrap();
    let victim = e.data.path().join("victim.md");
    fs::write(&victim, "v").unwrap();
    let w = rec.files[0].clone();
    let wrote = WrittenPath {
        hash: sha_hex(b"v"),
        ..w
    };
    for at in [
        e.data.path().join("market/parked/../../victim.md"),
        e.home.path().join("x/market/parked/victim.md"),
    ] {
        if let Some(p) = at.parent() {
            fs::create_dir_all(p).ok();
        }
        fs::write(e.home.path().join("x-note"), "").ok();
        rec.files.clear();
        rec.parked = vec![Parked {
            at: at.display().to_string(),
            file: wrote.clone(),
        }];
        if at.starts_with(e.home.path()) {
            fs::create_dir_all(at.parent().unwrap()).unwrap();
            fs::write(&at, "v").unwrap();
        }
        let r = remove_parts(
            e.home.path(),
            e.data.path(),
            &rec,
            &mut CreatedLedger::default(),
            &mut Vec::new(),
        );
        assert!(r.is_err(), "{at:?}");
        assert!(at.exists() || victim.exists());
    }
    assert!(victim.exists());
}

/// A client whose `name_taken` records what it was shown.
struct Sniff {
    seen: std::sync::Mutex<Vec<(PartKind, Vec<u8>)>>,
}

impl PartsClient for Sniff {
    fn client(&self) -> ClientId {
        ClientId::Codex
    }
    fn target_dirs(&self, home: &Path, _plugin: &str) -> Vec<PathBuf> {
        vec![home.join(".fake/cmds"), home.join(".fake/agents")]
    }
    fn command(&self, home: &Path, src: &Source) -> Translation {
        Translation::Write {
            out: Output::File {
                path: home.join(".fake/cmds").join(format!("{}.md", src.name)),
                bytes: src.text.as_bytes().to_vec(),
            },
            losses: Vec::new(),
        }
    }
    fn agent(&self, home: &Path, src: &Source) -> Translation {
        Translation::Write {
            out: Output::Dir {
                path: home.join(".fake/agents").join(src.name),
                files: vec![("A.md".into(), src.text.as_bytes().to_vec())],
            },
            losses: Vec::new(),
        }
    }
    fn name_taken(&self, _home: &Path, out: &Output, kind: PartKind, _name: &str) -> bool {
        let bytes = match out {
            Output::File { bytes, .. } => bytes.clone(),
            Output::Dir { files, .. } => files.iter().flat_map(|f| f.1.clone()).collect(),
        };
        self.seen.lock().unwrap().push((kind, bytes));
        false
    }
}

#[test]
fn name_taken_sees_the_same_output_at_plan_and_write_time() {
    let e = env();
    let sniff: &'static Sniff = Box::leak(Box::new(Sniff {
        seen: Default::default(),
    }));
    let mut d = desc();
    d.commands = vec!["two".into()];
    d.command_files = vec![fp("two", "commands")];
    let plan = PartsPlanner(sniff).plan(
        &d,
        &PlanCtx {
            home: e.home.path(),
            shared_taken: &BTreeSet::new(),
            owned_marketplaces: &BTreeSet::new(),
            installed: None,
            source: Some(e.tree.path()),
            store_root: None,
            other_config: &[],
        },
    );
    let ledger = CreatedLedger::default();
    let ctx = PartsCtx {
        home: e.home.path(),
        data_root: e.data.path(),
        tree: e.tree.path(),
        ledger: &ledger,
        hooks: &PartsHooks::real(),
    };
    apply_parts(&ctx, sniff, &d, &plan, &mut |_, _| Ok(())).unwrap();
    let seen = sniff.seen.lock().unwrap();
    for kind in [PartKind::Command, PartKind::Agent] {
        let calls: Vec<&Vec<u8>> = seen.iter().filter(|s| s.0 == kind).map(|s| &s.1).collect();
        // Plan, prepare and the write-time check each ask.
        assert!(calls.len() >= 2, "{kind:?}: {}", calls.len());
        assert!(!calls[0].is_empty(), "{kind:?}");
        assert!(calls.iter().all(|c| *c == calls[0]), "{kind:?}");
    }
}

#[test]
fn outputs_that_differ_only_by_case_or_normalisation_are_one_claim() {
    let e = env();
    put(e.tree.path(), "commands/Edit.md", "Big\n");
    put(e.tree.path(), "commands/\u{e9}.md", "composed\n");
    put(e.tree.path(), "commands/e\u{301}.md", "decomposed\n");
    let mut d = desc();
    d.agents.clear();
    d.agent_files.clear();
    d.commands = vec![
        "Edit".into(),
        "edit".into(),
        "\u{e9}".into(),
        "e\u{301}".into(),
    ];
    d.command_files = d.commands.iter().map(|n| fp(n, "commands")).collect();
    let p = plan_of(&e, &d, None);
    let part = |n: &str| p.parts.iter().find(|x| x.name == n).unwrap();
    assert_eq!(part("Edit").delivery, PartDelivery::Translated);
    assert_eq!(part("edit").reason, Some(SkipReason::NameTaken));
    assert_eq!(
        part("edit").note.as_deref(),
        Some("same file as command:Edit")
    );
    assert_eq!(part("\u{e9}").delivery, PartDelivery::Translated);
    assert_eq!(part("e\u{301}").reason, Some(SkipReason::NameTaken));
    // Apply and update keep one record entry per path.
    let (rec, ledger) = apply_with(&e, &d, &p, &PartsHooks::real(), &RefCell::new(None)).unwrap();
    let paths: Vec<&String> = rec.files.iter().map(|w| &w.path).collect();
    let mut uniq = paths.clone();
    uniq.sort();
    uniq.dedup();
    assert_eq!(paths.len(), uniq.len());
    assert_eq!(rec.files.len(), 2);
    let scratch = tempfile::tempdir().unwrap();
    let (new, _) = update_with(&e, &d, &rec, &ledger, scratch.path(), &mut Vec::new()).unwrap();
    assert_eq!(new.files.len(), 2);
    // Turn off and on still work: no path appears twice.
    let mut rec = new;
    toggle(&e, &mut rec, false).unwrap();
    toggle(&e, &mut rec, true).unwrap();
    assert_eq!(rec.files.len(), 2);
}

#[test]
fn a_retried_toggle_does_not_duplicate_files_in_the_record() {
    let e = env();
    let (mut rec, mut ledger) = apply_on(&e, &desc(), &CreatedLedger::default());
    // The record a crashed turn-off left: files at both places.
    let saves = RefCell::new(Vec::new());
    toggle_with(&e, &mut rec, &mut ledger, &saves, false);
    let mut crashed = saves.borrow()[0].0.clone();
    crashed.enabled = true;
    // Retry from it: every file is already moved, nothing to move, no duplicates.
    let mut led = CreatedLedger::default();
    set_parts_enabled(
        e.home.path(),
        e.data.path(),
        "w@scn-owner-repo",
        &mut crashed,
        &mut led,
        &mut |_, _| Ok(()),
        false,
    )
    .unwrap();
    let mut seen = BTreeSet::new();
    assert!(crashed.files.iter().all(|w| seen.insert(w.path.clone())));
    let mut seen = BTreeSet::new();
    assert!(crashed
        .parked
        .iter()
        .all(|p| seen.insert(p.file.path.clone())));
}

#[test]
fn a_toggle_whose_undo_also_fails_keeps_the_pre_record() {
    let mut saved = 0;
    let rec = ClientRecord {
        client: ClientId::Codex,
        delivery: Delivery::Parts,
        status: "installed".into(),
        enabled: true,
        files: Vec::new(),
        edits: Vec::new(),
        skipped: Vec::new(),
        delivered: Vec::new(),
        plugin: None,
        parked: Vec::new(),
        native: None,
    };
    let ledger = CreatedLedger::default();
    // Everything went back: the unchanged record is saved.
    let m = toggle_failed("boom".into(), Vec::new(), &rec, &ledger, &mut |_, _| {
        saved += 1;
        Ok(())
    });
    assert_eq!((m.as_str(), saved), ("boom", 1));
    // Something did not: nothing is saved (the pre-record names both places),
    // and the message says which.
    let m = toggle_failed(
        "boom".into(),
        vec!["~/.fake/cmds/edit.md (denied)".into()],
        &rec,
        &ledger,
        &mut |_, _| {
            saved += 1;
            Ok(())
        },
    );
    assert_eq!(saved, 1);
    assert!(m.contains("~/.fake/cmds/edit.md (denied)"), "{m}");
    assert!(m.contains("still recorded"), "{m}");
}

#[cfg(unix)]
#[test]
fn a_rollback_that_cannot_put_a_file_back_keeps_the_parked_copy() {
    use std::os::unix::fs::PermissionsExt;
    let e = env();
    let (rec, ledger) = apply(&e, &desc());
    put(e.tree.path(), "commands/edit.md", "Edit v2\n");
    let installed = installed_record(&rec);
    let plan = plan_of(&e, &desc(), Some(&installed));
    let hooks = PartsHooks::real();
    let ctx = PartsCtx {
        home: e.home.path(),
        data_root: e.data.path(),
        tree: e.tree.path(),
        ledger: &ledger,
        hooks: &hooks,
    };
    let scratch = tempfile::tempdir().unwrap();
    let (_, _, undo) = update_parts_deferred(
        &ctx,
        &FAKE,
        &desc(),
        &plan,
        &rec,
        scratch.path(),
        &mut |_, _| Ok(()),
    )
    .unwrap();
    assert_eq!(read(&e, ".fake/cmds/edit.md"), "Edit v2\n");
    // The folder turns read-only: the new file cannot go and the old one
    // cannot come back.
    let cmds = e.home.path().join(".fake/cmds");
    fs::set_permissions(&cmds, fs::Permissions::from_mode(0o555)).unwrap();
    let stuck = undo.rollback();
    fs::set_permissions(&cmds, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!stuck.is_empty(), "{stuck:?}");
    // The scratch copy is swept by the next recovery, so it is not promised.
    assert!(stuck.iter().all(|m| !m.contains("kept at")), "{stuck:?}");
    let m = with_stuck("boom.".into(), &stuck);
    assert!(!m.contains("kept") && !m.contains("old-codex"), "{m}");
    assert!(
        m.contains("takes the plugin out of these clients") && m.contains("Finish install"),
        "{m}"
    );
    // The parked old copy was not deleted.
    let kept: Vec<_> = fs::read_dir(scratch.path().join("old-codex"))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(kept.len(), 1);
    assert_eq!(
        fs::read_to_string(kept[0].path()).unwrap(),
        "Run {ROOT}/a.sh ${CLAUDE_PLUGIN_DATA}\n".replace(
            "{ROOT}",
            &plugin_store(e.data.path(), &marketplace_name("owner/repo"), "w")
                .display()
                .to_string()
        )
    );
}

#[test]
fn a_changed_store_is_set_aside_not_deleted() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let staged = data.path().join("stage");
    put(&staged, "commands/a.md", "A\n");
    let w = write_store(data.path(), "scn-o-r", "w", &staged).unwrap();
    // Unchanged: deleted, nothing kept.
    let dest = plugin_store(data.path(), "scn-o-r", "w");
    fs::write(dest.join("commands/a.md"), "A\n").unwrap();
    assert_eq!(
        remove_store_checked(home.path(), data.path(), &w).unwrap(),
        None
    );
    assert!(!dest.exists());
    // Edited: moved to ~/Scenery-restored and reported.
    let staged = data.path().join("stage2");
    put(&staged, "commands/a.md", "A\n");
    let w = write_store(data.path(), "scn-o-r", "w", &staged).unwrap();
    fs::write(dest.join("commands/a.md"), "mine\n").unwrap();
    let kept = remove_store_checked(home.path(), data.path(), &w)
        .unwrap()
        .unwrap();
    assert!(kept.starts_with(home.path().join("Scenery-restored")));
    assert_eq!(
        fs::read_to_string(kept.join("commands/a.md")).unwrap(),
        "mine\n"
    );
    assert!(!dest.exists());
    // Never outside the store.
    let bad = WrittenPath {
        path: data
            .path()
            .join("market/plugins/../../x")
            .display()
            .to_string(),
        kind: "dir".into(),
        hash: String::new(),
        part: None,
        next_hash: None,
    };
    assert!(remove_store_checked(home.path(), data.path(), &bad).is_err());
}

#[test]
fn removal_requires_a_plain_path_under_home() {
    let e = env();
    let (rec, mut ledger) = apply(&e, &desc());
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("victim.md"), "x").unwrap();
    // `home/../<outside>/victim.md` starts with home but climbs out of it.
    let sneaky = format!(
        "{}/../{}/victim.md",
        e.home.path().display(),
        outside.path().file_name().unwrap().to_string_lossy()
    );
    assert!(Path::new(&sneaky).exists());
    let mut r2 = rec.clone();
    r2.files = vec![WrittenPath {
        path: sneaky,
        kind: "file".into(),
        hash: sha_hex(b"x"),
        part: None,
        next_hash: None,
    }];
    let err = remove_parts(
        e.home.path(),
        e.data.path(),
        &r2,
        &mut ledger,
        &mut Vec::new(),
    );
    assert!(err.is_err());
    assert!(outside.path().join("victim.md").exists());
}

#[test]
fn matches_written_hashes_a_large_file_by_streaming() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("big");
    let bytes = vec![7u8; 3 * 1024 * 1024 + 5];
    fs::write(&p, &bytes).unwrap();
    assert_eq!(sha_file(&p).as_deref(), Some(sha_hex(&bytes).as_str()));
    let w = WrittenPath {
        path: s(&p),
        kind: "file".into(),
        hash: sha_hex(&bytes),
        part: None,
        next_hash: None,
    };
    assert!(matches_written(&p, &w));
    fs::write(&p, b"other").unwrap();
    assert!(!matches_written(&p, &w));
}

#[test]
fn a_second_markdown_file_with_the_same_name_is_listed_as_skipped() {
    let e = env();
    let mut d = desc();
    d.agents.clear();
    d.agent_files.clear();
    d.command_dupes = vec!["edit".into()];
    let p = plan_of(&e, &d, None);
    let dup = p
        .parts
        .iter()
        .find(|x| x.name == "edit" && x.reason == Some(SkipReason::NameTaken))
        .unwrap();
    assert_eq!(
        dup.note.as_deref(),
        Some("another file in this plugin has the same name")
    );
}
