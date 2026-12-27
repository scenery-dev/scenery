#![allow(clippy::unwrap_used)]
use super::*;
use crate::market::adapters::proof_fixture as fx;
use crate::market::plugin::materialise;
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU8, Ordering};

const NOW: &str = "2026-12-06T00:00:00Z";
const M: &str = fx::MARKETPLACE;
const ODD_SETTINGS: &str = "{\n    \"model\" : \"sonnet\" ,\n  \"permissions\": {\"allow\": []}\n}";
const ODD_KNOWN: &str = "{ \"other\" : {\"source\":{\"source\":\"github\",\"repo\":\"a/b\"}} }\n";
const ODD_INSTALLED: &str = "{\n \"version\" : 2,\n \"plugins\" : { }\n}\n";

struct Env {
    _d: tempfile::TempDir,
    home: PathBuf,
    snap: PathBuf,
    ledger: std::cell::RefCell<CreatedLedger>,
    persisted: std::cell::RefCell<Option<ClaudeApplied>>,
}

fn env() -> Env {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let snap = d.path().join("snap");
    fs::create_dir_all(home.join(".claude")).unwrap();
    fs::create_dir_all(&snap).unwrap();
    fx::write(&snap);
    Env {
        _d: d,
        home,
        snap,
        ledger: Default::default(),
        persisted: Default::default(),
    }
}

const REPO: &str = "scenery-proof/proof-repo";

impl Env {
    fn staged(&self, name: &str) -> (PluginDescription, PathBuf) {
        let desc = fx::describe_plugin(&self.snap, name);
        let st = self.snap.parent().unwrap().join(format!("staged-{name}"));
        materialise(&self.snap, &desc, &st).unwrap();
        (desc, st)
    }
    /// The root plugin under another name (a third plugin for one repo).
    fn fake(&self, name: &str) -> (PluginDescription, PathBuf) {
        let (mut desc, _) = self.staged("scn-proof-root");
        desc.name = name.into();
        let st = self.snap.parent().unwrap().join(format!("staged-{name}"));
        materialise(&self.snap, &desc, &st).unwrap();
        (desc, st)
    }
    fn claude(&self, rel: &str) -> PathBuf {
        self.home.join(".claude").join(rel)
    }
    fn apply(
        &self,
        name: &str,
        mk: Option<&MarketplaceRecord>,
        hooks: &ApplyHooks,
    ) -> Result<ClaudeApplied, ApplyError> {
        let (desc, st) = self.staged(name);
        self.apply_desc(&desc, &st, REPO, mk, hooks)
    }
    fn apply_desc(
        &self,
        desc: &PluginDescription,
        st: &Path,
        repo: &str,
        mk: Option<&MarketplaceRecord>,
        hooks: &ApplyHooks,
    ) -> Result<ClaudeApplied, ApplyError> {
        let ledger = self.ledger.borrow().clone();
        let ctx = ApplyCtx {
            home: &self.home,
            now: NOW,
            marketplace: mk,
            ledger: &ledger,
            hooks,
        };
        let r = apply_native(&ctx, desc, st, repo, &mut |a| {
            *self.persisted.borrow_mut() = Some(a.clone());
            Ok(())
        });
        if let Ok(a) = &r {
            *self.ledger.borrow_mut() = a.ledger.clone();
        }
        r
    }
    fn remove(&self, rec: &ClientRecord) -> Vec<String> {
        let mut aside = Vec::new();
        remove_native(&self.home, rec, &mut self.ledger.borrow_mut(), &mut aside).unwrap();
        aside
    }
    fn release(&self, mk: &MarketplaceRecord) -> Vec<String> {
        let mut aside = Vec::new();
        release_marketplace(&self.home, mk, &mut self.ledger.borrow_mut(), &mut aside).unwrap();
        aside
    }
}

fn read(p: &Path) -> Value {
    serde_json::from_slice(&fs::read(p).unwrap()).unwrap()
}

/// Every path under `root` with its bytes (None for a folder).
fn dump(root: &Path) -> BTreeMap<String, Option<Vec<u8>>> {
    fn go(root: &Path, dir: &Path, out: &mut BTreeMap<String, Option<Vec<u8>>>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let rel = p.strip_prefix(root).unwrap().to_string_lossy().to_string();
            if p.is_dir() {
                out.insert(rel, None);
                go(root, &p, out);
            } else {
                out.insert(rel, Some(fs::read(&p).unwrap()));
            }
        }
    }
    let mut out = BTreeMap::new();
    go(root, root, &mut out);
    out
}

fn real() -> ApplyHooks {
    ApplyHooks::real()
}

// Windows: AI-client config locations and files differ on Windows (Clients plan).
#[cfg(unix)]
/// The file shapes below are the ones Claude Code accepted in the proof, run on
/// PROVEN_CLAUDE_CODE_VERSION (2.1.337).
#[test]
fn writes_the_proven_file_shapes() {
    let e = env();
    let r = e.apply("scn-proof", None, &real()).unwrap();
    let mk = e.claude(&format!("plugins/marketplaces/{M}"));
    let mk_s = mk.to_string_lossy().to_string();
    let cache = e.claude(&format!("plugins/cache/{M}/scn-proof/1.0.0"));
    let key = format!("scn-proof@{M}");
    assert_eq!(
        read(&mk.join(".claude-plugin/marketplace.json")),
        json!({"name": M, "owner": {"name": "Scenery"}, "plugins": [
            {"name": "scn-proof", "description": "Proof plugin with every part",
             "version": "1.0.0", "source": "./plugins/scn-proof"}]})
    );
    assert_eq!(
        read(&e.claude("plugins/known_marketplaces.json")),
        json!({M: {"source": {"source": "directory", "path": mk_s},
                   "installLocation": mk_s, "lastUpdated": NOW}})
    );
    assert_eq!(
        read(&e.claude("plugins/installed_plugins.json")),
        json!({"version": 2, "plugins": {key.clone(): [{"scope": "user",
            "installPath": cache.to_string_lossy(), "version": "1.0.0",
            "installedAt": NOW, "lastUpdated": NOW}]}})
    );
    assert_eq!(
        read(&e.claude("settings.json")),
        json!({"extraKnownMarketplaces": {M: {"source": {"source": "directory", "path": mk_s}}},
               "enabledPlugins": {key.clone(): true}})
    );
    assert!(mk
        .join("plugins/scn-proof/skills/proof-skill/SKILL.md")
        .is_file());
    assert!(cache.join("hooks/hooks.json").is_file());
    assert!(r.marketplace.is_some());
    assert_eq!(r.record.native.as_ref().unwrap().key, key);
    assert!(r.record.enabled);
}

#[test]
fn settings_bytes_outside_our_members_are_unchanged() {
    let e = env();
    fs::write(e.claude("settings.json"), ODD_SETTINGS).unwrap();
    let r = e.apply("scn-proof", None, &real()).unwrap();
    let s = fs::read_to_string(e.claude("settings.json")).unwrap();
    assert!(s.contains("\"model\" : \"sonnet\" ,"));
    let mut set_aside = e.remove(&r.record);
    set_aside.extend(e.release(r.marketplace.as_ref().unwrap()));
    assert_eq!(
        fs::read_to_string(e.claude("settings.json")).unwrap(),
        ODD_SETTINGS
    );
    assert!(set_aside.is_empty());
}

#[test]
fn second_plugin_reuses_the_marketplace() {
    let e = env();
    let first = e.apply("scn-proof", None, &real()).unwrap();
    let mk = first.marketplace.unwrap();
    let known_before = fs::read(e.claude("plugins/known_marketplaces.json")).unwrap();
    let second = e.apply("scn-proof-root", Some(&mk), &real()).unwrap();
    assert!(second.marketplace.is_none());
    for ed in &second.record.edits {
        assert!(
            !ed.file.ends_with("known_marketplaces.json"),
            "no known_marketplaces edit"
        );
        let EditOp::InsertMember { path, .. } = &ed.op else {
            panic!("member insert")
        };
        assert_ne!(path[0], "extraKnownMarketplaces");
    }
    assert_eq!(
        fs::read(e.claude("plugins/known_marketplaces.json")).unwrap(),
        known_before
    );
    let listed = read(&e.claude(&format!(
        "plugins/marketplaces/{M}/.claude-plugin/marketplace.json"
    )));
    let names: Vec<&str> = listed["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["scn-proof", "scn-proof-root"]);
    // The root plugin: no plugin.json is written for a `strict: false` entry,
    // and only the listed skill travels.
    let src = e.claude(&format!("plugins/marketplaces/{M}/plugins/scn-proof-root"));
    assert!(!src.join(".claude-plugin/plugin.json").exists());
    assert!(src.join("skills/root-skill/SKILL.md").is_file());
    assert!(!src.join("skills/not-listed").exists());
    let entry = &listed["plugins"][1];
    assert_eq!(entry["strict"], json!(false));
    assert_eq!(entry["skills"], json!(["./skills/root-skill"]));
    assert_eq!(entry["source"], json!("./plugins/scn-proof-root"));
}

fn seed(e: &Env, all: bool) {
    fs::write(e.claude("settings.json"), ODD_SETTINGS).unwrap();
    if all {
        fs::create_dir_all(e.claude("plugins")).unwrap();
        fs::write(e.claude("plugins/known_marketplaces.json"), ODD_KNOWN).unwrap();
        fs::write(e.claude("plugins/installed_plugins.json"), ODD_INSTALLED).unwrap();
    }
}

#[test]
fn failure_at_each_step_leaves_nothing() {
    for all in [false, true] {
        for step in 1..=5u8 {
            let e = env();
            seed(&e, all);
            let before = dump(&e.home);
            let hooks = ApplyHooks {
                after_step: Box::new(move |s| {
                    if s == step {
                        StepHook::Fail
                    } else {
                        StepHook::Go
                    }
                }),
                settings_post_write: Box::new(|_| {}),
            };
            let err = e.apply("scn-proof", None, &hooks).unwrap_err();
            assert!(matches!(err, ApplyError::Failed { .. }), "step {step}");
            assert_eq!(dump(&e.home), before, "all={all} step={step}");
        }
    }
}

#[test]
fn a_crash_stops_with_no_undo() {
    let e = env();
    seed(&e, false);
    let hooks = ApplyHooks {
        after_step: Box::new(|s| {
            if s == 3 {
                StepHook::Crash
            } else {
                StepHook::Go
            }
        }),
        settings_post_write: Box::new(|_| {}),
    };
    assert!(matches!(
        e.apply("scn-proof", None, &hooks).unwrap_err(),
        ApplyError::Crash
    ));
    assert!(e.claude(&format!("plugins/marketplaces/{M}")).exists());
}

#[test]
fn settings_rewritten_after_write_is_failed_and_undone() {
    let e = env();
    seed(&e, true);
    let known = fs::read(e.claude("plugins/known_marketplaces.json")).unwrap();
    let installed = fs::read(e.claude("plugins/installed_plugins.json")).unwrap();
    let theirs = "{\n  \"model\": \"opus\"\n}\n";
    let hooks = ApplyHooks {
        after_step: Box::new(|_| StepHook::Go),
        settings_post_write: Box::new(move |p| fs::write(p, theirs).unwrap()),
    };
    match e.apply("scn-proof", None, &hooks).unwrap_err() {
        ApplyError::Failed { message } => assert_eq!(
            message,
            "Claude Code changed its settings while Scenery was installing. Quit Claude Code and try again; nothing was changed."
        ),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        fs::read(e.claude("plugins/known_marketplaces.json")).unwrap(),
        known
    );
    assert_eq!(
        fs::read(e.claude("plugins/installed_plugins.json")).unwrap(),
        installed
    );
    assert_eq!(
        fs::read_to_string(e.claude("settings.json")).unwrap(),
        theirs
    );
    assert!(!e.claude("plugins/marketplaces").exists());
    assert!(!e.claude("plugins/cache").exists());
}

#[test]
fn remove_native_reverses_every_edit_exactly() {
    for all in [false, true] {
        for settings_exists in [false, true] {
            let e = env();
            if settings_exists || all {
                seed(&e, all);
            }
            if !settings_exists && all {
                fs::remove_file(e.claude("settings.json")).unwrap();
            }
            let before = dump(&e.home);
            let a = e.apply("scn-proof", None, &real()).unwrap();
            let mk = a.marketplace.clone().unwrap();
            let b = e.apply("scn-proof-root", Some(&mk), &real()).unwrap();
            let mut set_aside = e.remove(&b.record);
            set_aside.extend(e.remove(&a.record));
            set_aside.extend(e.release(&mk));
            assert!(set_aside.is_empty(), "{set_aside:?}");
            // Folders Scenery made are gone; folders that were there stay.
            assert_eq!(
                dump(&e.home),
                before,
                "all={all} settings_exists={settings_exists}"
            );
        }
    }
}

#[test]
fn edited_plugin_folder_is_set_aside_on_remove() {
    let e = env();
    let a = e.apply("scn-proof", None, &real()).unwrap();
    let src = e.claude(&format!("plugins/marketplaces/{M}/plugins/scn-proof"));
    fs::write(src.join("commands/proof-cmd.md"), "edited by the user\n").unwrap();
    let set_aside = e.remove(&a.record);
    assert_eq!(set_aside.len(), 1);
    let kept = PathBuf::from(&set_aside[0]);
    assert!(kept.starts_with(e.home.join("Scenery-restored")));
    assert!(kept
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("scn-proof-plugin"));
    assert_eq!(
        fs::read_to_string(kept.join("commands/proof-cmd.md")).unwrap(),
        "edited by the user\n"
    );
    assert!(!src.exists());
}

#[test]
fn cache_folder_that_does_not_match_what_was_written_is_set_aside() {
    let e = env();
    let a = e.apply("scn-proof", None, &real()).unwrap();
    let cache = e.claude(&format!("plugins/cache/{M}/scn-proof/1.0.0"));
    fs::write(
        cache.join("commands/proof-cmd.md"),
        "changed in the cache\n",
    )
    .unwrap();
    let set_aside = e.remove(&a.record);
    assert_eq!(set_aside.len(), 1, "{set_aside:?}");
    let kept = PathBuf::from(&set_aside[0]);
    assert!(kept.starts_with(e.home.join("Scenery-restored")));
    assert!(kept
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("scn-proof-cache"));
    assert_eq!(
        fs::read_to_string(kept.join("commands/proof-cmd.md")).unwrap(),
        "changed in the cache\n"
    );
    assert!(!cache.exists());
    assert!(!e.claude("plugins/cache").exists());
}

#[test]
fn untouched_cache_folder_is_deleted_not_set_aside() {
    let e = env();
    let a = e.apply("scn-proof", None, &real()).unwrap();
    let set_aside = e.remove(&a.record);
    assert!(set_aside.is_empty(), "{set_aside:?}");
    assert!(!e.claude(&format!("plugins/cache/{M}/scn-proof")).exists());
}

#[test]
fn something_added_to_our_marketplace_is_set_aside_on_release() {
    let e = env();
    let a = e.apply("scn-proof", None, &real()).unwrap();
    let mk = a.marketplace.clone().unwrap();
    let mut set_aside = e.remove(&a.record);
    fs::write(
        e.claude(&format!("plugins/marketplaces/{M}/notes.txt")),
        "mine",
    )
    .unwrap();
    set_aside.extend(e.release(&mk));
    assert_eq!(set_aside.len(), 1);
    assert_eq!(
        fs::read_to_string(PathBuf::from(&set_aside[0]).join("notes.txt")).unwrap(),
        "mine"
    );
}

#[test]
fn set_native_enabled_flips_only_the_member() {
    let e = env();
    fs::write(e.claude("settings.json"), ODD_SETTINGS).unwrap();
    let mut a = e.apply("scn-proof", None, &real()).unwrap();
    set_native_enabled(&e.home, &mut a.record, false).unwrap();
    assert!(!a.record.enabled);
    let key = format!("scn-proof@{M}");
    assert_eq!(
        read(&e.claude("settings.json"))["enabledPlugins"][&key],
        json!(false)
    );
    set_native_enabled(&e.home, &mut a.record, true).unwrap();
    assert_eq!(
        read(&e.claude("settings.json"))["enabledPlugins"][&key],
        json!(true)
    );
}

#[test]
fn paid_entry_builders_are_byte_identical() {
    use crate::managed_paths::plugin_marketplace::{
        installed_plugin_entry, known_marketplace_entry, settings_marketplace_entry,
    };
    assert_eq!(
        known_marketplace_entry("/d", "t"),
        json!({"source": {"source": "directory", "path": "/d"}, "installLocation": "/d", "lastUpdated": "t"})
    );
    assert_eq!(
        installed_plugin_entry("/c", "1.0", "t"),
        json!([{"scope": "user", "installPath": "/c", "version": "1.0", "installedAt": "t", "lastUpdated": "t"}])
    );
    assert_eq!(
        settings_marketplace_entry("/d"),
        json!({"source": {"source": "directory", "path": "/d"}})
    );
}

#[test]
fn hooks_are_called_in_order() {
    let e = env();
    let last = std::sync::Arc::new(AtomicU8::new(0));
    let l2 = last.clone();
    let hooks = ApplyHooks {
        after_step: Box::new(move |s| {
            assert_eq!(l2.swap(s, Ordering::SeqCst) + 1, s);
            StepHook::Go
        }),
        settings_post_write: Box::new(|_| {}),
    };
    e.apply("scn-proof", None, &hooks).unwrap();
    assert_eq!(last.load(Ordering::SeqCst), 5);
}

/// The proof writer (brief, Step 4). Refuses unless SCENERY_PROOF_HOME is a
/// throwaway home outside the real one.
#[test]
#[ignore]
fn write_proof_plugins() {
    let raw = std::env::var("SCENERY_PROOF_HOME").expect("SCENERY_PROOF_HOME not set");
    let home = PathBuf::from(&raw);
    assert!(home.is_absolute(), "SCENERY_PROOF_HOME must be absolute");
    let real_home = dirs::home_dir().unwrap();
    assert_ne!(home, real_home, "refusing the real home");
    assert!(
        !real_home.starts_with(&home),
        "refusing a parent of the real home"
    );
    let tmp = std::env::temp_dir();
    let ok = [
        scenery_core::path_key::canonical(&tmp).unwrap_or(tmp),
        PathBuf::from("/tmp"),
        PathBuf::from("/private/tmp"),
        PathBuf::from("/private/var/folders"),
        PathBuf::from("/var/folders"),
    ]
    .iter()
    .any(|p| home.starts_with(p));
    assert!(
        ok,
        "SCENERY_PROOF_HOME must be under TMPDIR, /tmp or /private/var/folders"
    );
    assert!(
        home.join(".claude").is_dir(),
        "the proof home needs a .claude folder"
    );

    let work = tempfile::tempdir().unwrap();
    let snap = work.path().join("snap");
    fs::create_dir_all(&snap).unwrap();
    fx::write(&snap);
    let mut mk: Option<MarketplaceRecord> = None;
    let mut ledger = CreatedLedger::default();
    for name in ["scn-proof", "scn-proof-root"] {
        let desc = fx::describe_plugin(&snap, name);
        let st = work.path().join(format!("staged-{name}"));
        materialise(&snap, &desc, &st).unwrap();
        let hooks = ApplyHooks::real();
        let now = scenery_core::timefmt::now_rfc3339();
        let ctx = ApplyCtx {
            home: &home,
            now: &now,
            marketplace: mk.as_ref(),
            ledger: &ledger,
            hooks: &hooks,
        };
        let applied = apply_native(
            &ctx,
            &desc,
            &st,
            "scenery-proof/proof-repo",
            &mut |_| Ok(()),
        )
        .unwrap();
        ledger = applied.ledger.clone();
        if applied.marketplace.is_some() {
            mk = applied.marketplace;
        }
    }
    println!("proof plugins written into {}", home.display());
}

// ── Fix round 1: ownership survives removal order, blank files, crashes ───────

const USER_SETTINGS: &str = "{\n  \"model\": \"sonnet\"\n}\n";
const USER_ENABLED: &str =
    "{\n  \"model\": \"sonnet\",\n  \"enabledPlugins\": {\n    \"mine@theirs\": true\n  }\n}\n";

/// (name, settings.json before: None = absent)
fn settings_cases() -> [(&'static str, Option<&'static str>); 3] {
    [
        ("absent", None),
        ("user keys", Some(USER_SETTINGS)),
        ("user enabledPlugins", Some(USER_ENABLED)),
    ]
}

fn seed_settings(e: &Env, s: Option<&str>) {
    let _ = fs::remove_file(e.claude("settings.json"));
    if let Some(s) = s {
        fs::write(e.claude("settings.json"), s).unwrap();
    }
}

fn permutations3() -> [[usize; 3]; 6] {
    [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ]
}

#[test]
fn any_install_and_removal_order_leaves_the_home_as_it_was() {
    for (case, settings) in settings_cases() {
        for order in permutations3() {
            let e = env();
            seed_settings(&e, settings);
            let before = dump(&e.home);
            let mut recs = Vec::new();
            let mut mk: Option<MarketplaceRecord> = None;
            for n in ["p0", "p1", "p2"] {
                let (d, st) = e.fake(n);
                let a = e.apply_desc(&d, &st, REPO, mk.as_ref(), &real()).unwrap();
                if a.marketplace.is_some() {
                    mk = a.marketplace.clone();
                }
                recs.push(a.record);
            }
            for (i, idx) in order.iter().enumerate() {
                assert!(e.remove(&recs[*idx]).is_empty());
                // What the others need is still there.
                let settings_now = read(&e.claude("settings.json"));
                for other in &order[i + 1..] {
                    let key = recs[*other].native.as_ref().unwrap().key.clone();
                    assert_eq!(
                        settings_now["enabledPlugins"][&key],
                        json!(true),
                        "{case} {order:?}"
                    );
                    let inst = read(&e.claude("plugins/installed_plugins.json"));
                    assert!(inst["plugins"].get(&key).is_some());
                    assert_eq!(inst["version"], json!(2));
                    assert!(e.claude(&format!("plugins/cache/{M}")).is_dir());
                }
            }
            assert!(e.release(mk.as_ref().unwrap()).is_empty());
            assert_eq!(dump(&e.home), before, "{case} order {order:?}");
        }
    }
}

#[test]
fn two_repos_release_in_either_order() {
    for (case, settings) in settings_cases() {
        for release_first in [0usize, 1] {
            let e = env();
            seed_settings(&e, settings);
            let before = dump(&e.home);
            let repos = ["scenery-proof/proof-repo", "scenery-proof/other-repo"];
            let mut applied = Vec::new();
            for (i, repo) in repos.iter().enumerate() {
                let (d, st) = e.fake(&format!("q{i}"));
                applied.push(e.apply_desc(&d, &st, repo, None, &real()).unwrap());
            }
            let order = [release_first, 1 - release_first];
            for (n, i) in order.iter().enumerate() {
                assert!(e.remove(&applied[*i].record).is_empty());
                assert!(e
                    .release(applied[*i].marketplace.as_ref().unwrap())
                    .is_empty());
                if n == 0 {
                    // The other repo's marketplace is still registered.
                    let other = applied[order[1]].marketplace.as_ref().unwrap();
                    let known = read(&e.claude("plugins/known_marketplaces.json"));
                    assert!(known.get(&other.name).is_some(), "{case}");
                    let s = read(&e.claude("settings.json"));
                    assert!(s["extraKnownMarketplaces"].get(&other.name).is_some());
                }
            }
            assert_eq!(
                dump(&e.home),
                before,
                "{case} release_first={release_first}"
            );
        }
    }
}

#[test]
fn blank_files_are_restored_byte_for_byte() {
    for blank in ["", " \n"] {
        for file in [
            "settings.json",
            "plugins/installed_plugins.json",
            "plugins/known_marketplaces.json",
        ] {
            let e = env();
            fs::create_dir_all(e.claude("plugins")).unwrap();
            fs::write(e.claude(file), blank).unwrap();
            let before = dump(&e.home);
            let a = e.apply("scn-proof", None, &real()).unwrap();
            let mk = a.marketplace.clone().unwrap();
            let b = e.apply("scn-proof-root", Some(&mk), &real()).unwrap();
            // The registry keeps `version` while any plugin is in it.
            e.remove(&a.record);
            let inst = read(&e.claude("plugins/installed_plugins.json"));
            assert_eq!(inst["version"], json!(2), "{file} {blank:?}");
            assert_eq!(inst["plugins"].as_object().unwrap().len(), 1);
            e.remove(&b.record);
            e.release(&mk);
            assert_eq!(dump(&e.home), before, "{file} {blank:?}");
        }
    }
}

#[test]
fn a_crash_at_every_step_is_recoverable_from_the_persisted_record() {
    for all in [false, true] {
        for step in 1..=5u8 {
            let e = env();
            seed(&e, all);
            let before = dump(&e.home);
            let hooks = ApplyHooks {
                after_step: Box::new(move |s| {
                    if s == step {
                        StepHook::Crash
                    } else {
                        StepHook::Go
                    }
                }),
                settings_post_write: Box::new(|_| {}),
            };
            assert!(matches!(
                e.apply("scn-proof", None, &hooks).unwrap_err(),
                ApplyError::Crash
            ));
            assert_ne!(
                dump(&e.home),
                before,
                "the crash left something at step {step}"
            );
            let mut p = e.persisted.borrow().clone().unwrap();
            let mut aside = Vec::new();
            remove_native(&e.home, &p.record, &mut p.ledger, &mut aside).unwrap();
            release_marketplace(
                &e.home,
                p.marketplace.as_ref().unwrap(),
                &mut p.ledger,
                &mut aside,
            )
            .unwrap();
            assert!(aside.is_empty(), "step {step}: {aside:?}");
            assert_eq!(dump(&e.home), before, "all={all} step={step}");
            // Removing again is a no-op.
            remove_native(&e.home, &p.record, &mut p.ledger, &mut aside).unwrap();
            assert_eq!(dump(&e.home), before);
        }
    }
}

#[test]
fn nothing_is_written_when_the_record_cannot_be_saved() {
    let e = env();
    seed(&e, true);
    let before = dump(&e.home);
    let (desc, st) = e.staged("scn-proof");
    let ledger = CreatedLedger::default();
    let ctx = ApplyCtx {
        home: &e.home,
        now: NOW,
        marketplace: None,
        ledger: &ledger,
        hooks: &real(),
    };
    let err =
        apply_native(&ctx, &desc, &st, REPO, &mut |_| anyhow::bail!("disk full")).unwrap_err();
    assert!(matches!(err, ApplyError::Failed { .. }));
    assert_eq!(dump(&e.home), before);
}

#[test]
fn the_record_is_complete_before_the_first_write() {
    let e = env();
    seed(&e, false);
    let home = e.home.clone();
    let before = dump(&home);
    let (desc, st) = e.staged("scn-proof");
    let ledger = CreatedLedger::default();
    let ctx = ApplyCtx {
        home: &home,
        now: NOW,
        marketplace: None,
        ledger: &ledger,
        hooks: &real(),
    };
    let seen = std::cell::RefCell::new(None);
    let a = apply_native(&ctx, &desc, &st, REPO, &mut |a| {
        assert_eq!(dump(&home), before, "persist runs before any write");
        *seen.borrow_mut() = Some(a.clone());
        Ok(())
    })
    .unwrap();
    let seen = seen.borrow().clone().unwrap();
    assert_eq!(seen.record, a.record);
    assert_eq!(seen.marketplace, a.marketplace);
    assert_eq!(seen.ledger, a.ledger);
    // The ledger and records round trip through JSON.
    let back: CreatedLedger =
        serde_json::from_str(&serde_json::to_string(&a.ledger).unwrap()).unwrap();
    assert_eq!(back, a.ledger);
}

#[test]
fn a_hostile_marketplace_name_is_refused() {
    let e = env();
    let a = e.apply("scn-proof", None, &real()).unwrap();
    let mut mk = a.marketplace.clone().unwrap();
    mk.name = "../../evil".into();
    let before = dump(&e.home);
    match e.apply("scn-proof-root", Some(&mk), &real()).unwrap_err() {
        ApplyError::Failed { .. } => {}
        other => panic!("{other:?}"),
    }
    assert_eq!(dump(&e.home), before);
    let mut aside = Vec::new();
    assert!(release_marketplace(&e.home, &mk, &mut CreatedLedger::default(), &mut aside).is_err());
    let mut rec = a.record.clone();
    rec.native.as_mut().unwrap().marketplace = "a/b".into();
    assert!(remove_native(&e.home, &rec, &mut CreatedLedger::default(), &mut aside).is_err());
    assert_eq!(dump(&e.home), before);
}

#[test]
fn a_record_cannot_point_edits_at_other_files() {
    let e = env();
    let a = e.apply("scn-proof", None, &real()).unwrap();
    let mut rec = a.record.clone();
    let victim = e.home.join("victim.json");
    fs::write(&victim, "{\"enabledPlugins\":{\"x\":1}}").unwrap();
    rec.edits[0].file = victim.to_string_lossy().into_owned();
    let mut aside = Vec::new();
    assert!(remove_native(&e.home, &rec, &mut CreatedLedger::default(), &mut aside).is_err());
    assert_eq!(
        fs::read_to_string(&victim).unwrap(),
        "{\"enabledPlugins\":{\"x\":1}}"
    );
}

// Windows: AI-client config locations and files differ on Windows (Clients plan).
#[cfg(unix)]
#[test]
fn a_trailing_slash_home_gives_identical_records() {
    let a = {
        let e = env();
        let r = e.apply("scn-proof", None, &real()).unwrap();
        (e.home.clone(), r)
    };
    let b = {
        let e = env();
        let slash = PathBuf::from(format!("{}/", e.home.display()));
        let (desc, st) = e.staged("scn-proof");
        let ledger = CreatedLedger::default();
        let ctx = ApplyCtx {
            home: &slash,
            now: NOW,
            marketplace: None,
            ledger: &ledger,
            hooks: &real(),
        };
        let r = apply_native(&ctx, &desc, &st, REPO, &mut |_| Ok(())).unwrap();
        (e.home.clone(), r)
    };
    let norm = |home: &Path, r: &ClaudeApplied| {
        serde_json::to_string(&(&r.record, &r.marketplace, &r.ledger))
            .unwrap()
            .replace(&home.to_string_lossy().to_string(), "<H>")
    };
    let (na, nb) = (norm(&a.0, &a.1), norm(&b.0, &b.1));
    assert_eq!(na, nb);
    assert!(!na.contains("//"));
}

#[test]
fn no_empty_description_is_written_to_a_generated_plugin_json() {
    let e = env();
    let (mut desc, st) = e.staged("scn-proof");
    // A dedicated plugin with no manifest and no description.
    fs::remove_file(st.join(".claude-plugin/plugin.json")).unwrap();
    desc.description = None;
    e.apply_desc(&desc, &st, REPO, None, &real()).unwrap();
    let pj = read(&e.claude(&format!(
        "plugins/marketplaces/{M}/plugins/scn-proof/.claude-plugin/plugin.json"
    )));
    assert_eq!(pj, json!({"name": "scn-proof", "version": "1.0.0"}));
}

// ---- B3: only edits this attempt applied are rolled back

// Windows: AI-client config locations and files differ on Windows (Clients plan).
#[cfg(unix)]
#[test]
fn a_failed_install_keeps_an_enabled_plugins_key_it_did_not_write() {
    let e = env();
    let first = e.apply("scn-proof", None, &real()).unwrap();
    let mk = first.marketplace.clone().unwrap();
    let key = format!("scn-proof-root@{M}");
    let settings = e.claude("settings.json");
    let before = dump(&e.home);
    // Between the plan and the write the key appears (set to false): the write
    // of `enabledPlugins` then fails with "already has", and rolling back must
    // not take away what Scenery did not put there.
    let (desc, st) = e.staged("scn-proof-root");
    let ledger = first.ledger.clone();
    let ctx = ApplyCtx {
        home: &e.home,
        now: NOW,
        marketplace: Some(&mk),
        ledger: &ledger,
        hooks: &real(),
    };
    let err = apply_native(&ctx, &desc, &st, REPO, &mut |_| {
        let mut doc = read(&settings);
        doc["enabledPlugins"][&key] = json!(false);
        fs::write(&settings, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
        Ok(())
    })
    .unwrap_err();
    assert!(matches!(err, ApplyError::Failed { .. }), "{err:?}");
    let now = read(&settings);
    assert_eq!(now["enabledPlugins"][&key], json!(false), "{now}");
    // Everything else the attempt wrote is gone again (only that key differs).
    let mut after = dump(&e.home);
    let mut was = before;
    after.remove(".claude/settings.json");
    was.remove(".claude/settings.json");
    assert!(after == was, "the attempt left something behind");
}

// ---- B4: the record follows what the edits really did

#[test]
fn a_settings_file_made_between_the_plan_and_the_write_is_not_claimed() {
    let e = env();
    let (desc, st) = e.staged("scn-proof");
    let ledger = CreatedLedger::default();
    let ctx = ApplyCtx {
        home: &e.home,
        now: NOW,
        marketplace: None,
        ledger: &ledger,
        hooks: &real(),
    };
    let settings = e.claude("settings.json");
    let saved: std::cell::RefCell<Vec<ClaudeApplied>> = Default::default();
    // Claude Code makes an empty settings.json after the plan, before the write.
    let a = apply_native(&ctx, &desc, &st, REPO, &mut |a| {
        saved.borrow_mut().push(a.clone());
        if !settings.exists() {
            fs::write(&settings, "{}").unwrap();
        }
        Ok(())
    })
    .unwrap();
    assert!(!a.ledger.files.contains(&s(&settings)), "{:?}", a.ledger);
    assert!(a
        .record
        .edits
        .iter()
        .chain(a.marketplace.iter().flat_map(|m| m.edits.iter()))
        .filter(|ed| ed.file == s(&settings))
        .all(|ed| !ed.created_file));
    // The record on disk was brought up to date too.
    let last = saved.borrow().last().cloned().unwrap();
    assert_eq!(last.ledger, a.ledger);
    assert_eq!(last.record, a.record);
    // Removing the plugin and its marketplace leaves their empty file alone.
    let mut ledger = a.ledger.clone();
    let mut aside = Vec::new();
    remove_native(&e.home, &a.record, &mut ledger, &mut aside).unwrap();
    release_marketplace(
        &e.home,
        a.marketplace.as_ref().unwrap(),
        &mut ledger,
        &mut aside,
    )
    .unwrap();
    assert_eq!(fs::read_to_string(&settings).unwrap().trim(), "{}");
}
