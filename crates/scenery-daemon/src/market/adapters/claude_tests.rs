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
}

fn env() -> Env {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let snap = d.path().join("snap");
    fs::create_dir_all(home.join(".claude")).unwrap();
    fs::create_dir_all(&snap).unwrap();
    fx::write(&snap);
    Env { _d: d, home, snap }
}

impl Env {
    fn staged(&self, name: &str) -> (PluginDescription, PathBuf) {
        let desc = fx::describe_plugin(&self.snap, name);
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
        let ctx = ApplyCtx {
            home: &self.home,
            now: NOW,
            marketplace: mk,
            hooks,
        };
        apply_native(&ctx, &desc, &st, "scenery-proof/proof-repo")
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
    let mut set_aside = Vec::new();
    remove_native(&e.home, &r.record, &mut set_aside).unwrap();
    release_marketplace(&e.home, r.marketplace.as_ref().unwrap(), &mut set_aside).unwrap();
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
        let EditOp::InsertMember { path, .. } = &ed.op;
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
            let mut set_aside = Vec::new();
            remove_native(&e.home, &b.record, &mut set_aside).unwrap();
            remove_native(&e.home, &a.record, &mut set_aside).unwrap();
            release_marketplace(&e.home, &mk, &mut set_aside).unwrap();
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
    let mut set_aside = Vec::new();
    remove_native(&e.home, &a.record, &mut set_aside).unwrap();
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
fn something_added_to_our_marketplace_is_set_aside_on_release() {
    let e = env();
    let a = e.apply("scn-proof", None, &real()).unwrap();
    let mk = a.marketplace.clone().unwrap();
    let mut set_aside = Vec::new();
    remove_native(&e.home, &a.record, &mut set_aside).unwrap();
    fs::write(
        e.claude(&format!("plugins/marketplaces/{M}/notes.txt")),
        "mine",
    )
    .unwrap();
    release_marketplace(&e.home, &mk, &mut set_aside).unwrap();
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
        tmp.canonicalize().unwrap_or(tmp),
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
    for name in ["scn-proof", "scn-proof-root"] {
        let desc = fx::describe_plugin(&snap, name);
        let st = work.path().join(format!("staged-{name}"));
        materialise(&snap, &desc, &st).unwrap();
        let hooks = ApplyHooks::real();
        let ctx = ApplyCtx {
            home: &home,
            now: &scenery_core::timefmt::now_rfc3339(),
            marketplace: mk.as_ref(),
            hooks: &hooks,
        };
        let applied = apply_native(&ctx, &desc, &st, "scenery-proof/proof-repo").unwrap();
        if applied.marketplace.is_some() {
            mk = applied.marketplace;
        }
    }
    println!("proof plugins written into {}", home.display());
}
