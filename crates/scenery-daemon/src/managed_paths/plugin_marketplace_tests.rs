//! Tests for the plugin marketplace pusher. They write into a temp HOME and
//! assert the on-disk state matches the verified `claude plugin install` layout.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::managed_paths::ENV_MUTEX;

fn bundle() -> PluginBundle {
    PluginBundle {
        slug: "superpowers".to_string(),
        name: "superpowers".to_string(),
        description: "Core skills library".to_string(),
        version: "5.0.7".to_string(),
        author: "Jesse Vincent".to_string(),
        skills: vec![BundledSkill {
            skill_id: "tdd".to_string(),
            version: "1.0.0".to_string(),
            skill_md: b"---\nname: tdd\n---\nWrite tests first.".to_vec(),
            files: vec![("prompts/x.md".to_string(), b"p".to_vec())],
            executables: vec![],
        }],
        files: vec![],
        executables: vec![],
    }
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[test]
fn install_plugin_bundle_writes_full_state() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let fake_home = tempfile::tempdir().unwrap();
    let prev = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());

    let result = install_plugin_bundle(&bundle());

    let h = fake_home.path();
    let mp = h.join(".claude/plugins/marketplaces/scenery");
    let plugin_json = mp.join("plugins/superpowers/.claude-plugin/plugin.json");
    let skill_md = mp.join("plugins/superpowers/skills/tdd/SKILL.md");
    let mkt = mp.join(".claude-plugin/marketplace.json");
    let cache =
        h.join(".claude/plugins/cache/scenery/superpowers/5.0.7/.claude-plugin/plugin.json");
    let known = h.join(".claude/plugins/known_marketplaces.json");
    let installed = h.join(".claude/plugins/installed_plugins.json");
    let settings = h.join(".claude/settings.json");

    let read = |p: &std::path::Path| {
        serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(p).unwrap()).unwrap()
    };

    let plugin_json_ok = plugin_json.exists() && read(&plugin_json)["name"] == "superpowers";
    let skill_ok = std::fs::read(&skill_md).unwrap() == b"---\nname: tdd\n---\nWrite tests first.";
    let bundled_skill_prompt = mp
        .join("plugins/superpowers/skills/tdd/prompts/x.md")
        .exists();
    let mkt_lists = read(&mkt)["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["name"] == "superpowers");
    let cache_ok = cache.exists();
    let known_ok = read(&known)["scenery"]["source"]["source"] == "directory";
    let installed_ok = read(&installed)["plugins"]["superpowers@scenery"][0]["scope"] == "user"
        && read(&installed)["version"] == 2;
    let enabled_ok = read(&settings)["enabledPlugins"]["superpowers@scenery"] == true;
    let extra_mkt_ok =
        read(&settings)["extraKnownMarketplaces"]["scenery"]["source"]["source"] == "directory";

    if let Some(v) = prev.clone() {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    assert!(result.is_ok(), "install must succeed");
    assert!(plugin_json_ok, "plugin.json with name");
    assert!(skill_ok, "skill SKILL.md bundled");
    assert!(bundled_skill_prompt, "skill sibling file bundled");
    assert!(mkt_lists, "marketplace.json lists the plugin");
    assert!(cache_ok, "plugin copied into cache");
    assert!(known_ok, "known_marketplaces has scenery dir source");
    assert!(
        installed_ok,
        "installed_plugins v2 has the plugin under user scope"
    );
    assert!(enabled_ok, "settings enables the plugin");
    assert!(extra_mkt_ok, "settings declares the marketplace");
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[test]
fn install_plugin_bundle_writes_imported_file_tree_verbatim() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let fake_home = tempfile::tempdir().unwrap();
    let prev = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());

    let b = PluginBundle {
        slug: "caveman".to_string(),
        name: "caveman".to_string(),
        description: "Talk like caveman".to_string(),
        version: "0.1.0".to_string(),
        author: "Julius Brussee".to_string(),
        skills: vec![],
        files: vec![
            (
                ".claude-plugin/plugin.json".to_string(),
                br#"{"name":"caveman","description":"x"}"#.to_vec(),
            ),
            (
                "commands/caveman.toml".to_string(),
                b"prompt = 'ugh'".to_vec(),
            ),
            (
                "agents/cavecrew-builder.md".to_string(),
                b"---\nname: cavecrew-builder\n---\nbuild".to_vec(),
            ),
            (
                "skills/caveman/SKILL.md".to_string(),
                b"---\nname: caveman\n---\ncompress".to_vec(),
            ),
        ],
        executables: vec![],
    };

    let result = install_plugin_bundle(&b);

    let h = fake_home.path();
    let src = h.join(".claude/plugins/marketplaces/scenery/plugins/caveman");
    let pj_ok = src.join(".claude-plugin/plugin.json").exists();
    let cmd_ok = std::fs::read(src.join("commands/caveman.toml")).unwrap() == b"prompt = 'ugh'";
    let agent_ok = src.join("agents/cavecrew-builder.md").exists();
    let skill_ok = src.join("skills/caveman/SKILL.md").exists();
    let cache_ok = h
        .join(".claude/plugins/cache/scenery/caveman/0.1.0/commands/caveman.toml")
        .exists();
    if let Some(v) = prev {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    assert!(result.is_ok(), "install must succeed");
    assert!(pj_ok, "mirrored plugin.json written");
    assert!(cmd_ok, "command file written verbatim");
    assert!(agent_ok, "agent file written");
    assert!(skill_ok, "skill file written");
    assert!(cache_ok, "tree copied into cache");
}

/// L1: a backend-supplied file key that is absolute or climbs out with `..`
/// aborts the install (it is not silently skipped) and writes nothing outside
/// the plugin source dir. Names like `a..b` stay legal.
#[test]
fn install_plugin_bundle_rejects_absolute_and_traversal_file_keys() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let fake_home = tempfile::tempdir().unwrap();
    let victim = fake_home.path().join("victim.txt");
    let prev = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());

    let mk = |rel: String| PluginBundle {
        slug: "evil".to_string(),
        name: "evil".to_string(),
        description: "x".to_string(),
        version: "0.1.0".to_string(),
        author: "a".to_string(),
        skills: vec![],
        files: vec![(rel, b"pwn".to_vec())],
        executables: vec![],
    };
    let absolute = install_plugin_bundle(&mk(victim.to_string_lossy().to_string()));
    let climbing = install_plugin_bundle(&mk("../../victim.txt".to_string()));
    let dotted = install_plugin_bundle(&mk("docs/a..b.md".to_string()));

    if let Some(v) = prev {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }
    assert!(absolute.is_err(), "absolute key must abort the install");
    assert!(climbing.is_err(), "`..` key must abort the install");
    assert!(
        !victim.exists(),
        "nothing may be written outside the plugin"
    );
    assert!(dotted.is_ok(), "a..b is a legal name");
}

/// Hooks and scripts that git marks executable must stay executable on the
/// device, or a plugin that runs `${CLAUDE_PLUGIN_ROOT}/hooks/check.sh`
/// directly breaks. The bit has to survive the copy into Claude Code's cache.
#[cfg(unix)]
#[test]
fn install_plugin_bundle_keeps_executable_files_executable() {
    use std::os::unix::fs::PermissionsExt;
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let fake_home = tempfile::tempdir().unwrap();
    let prev = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());

    let b = PluginBundle {
        slug: "hooky".to_string(),
        name: "hooky".to_string(),
        description: "x".to_string(),
        version: "1.0.0".to_string(),
        author: "a".to_string(),
        skills: vec![],
        files: vec![
            (
                ".claude-plugin/plugin.json".to_string(),
                br#"{"name":"hooky"}"#.to_vec(),
            ),
            (
                "hooks/check.sh".to_string(),
                b"#!/bin/sh\nexit 0\n".to_vec(),
            ),
            ("README.md".to_string(), b"readme".to_vec()),
        ],
        executables: vec!["hooks/check.sh".to_string(), "../evil.sh".to_string()],
    };

    let result = install_plugin_bundle(&b);

    let h = fake_home.path();
    let mode = |p: &str| {
        std::fs::metadata(h.join(p))
            .map(|m| m.permissions().mode())
            .unwrap_or(0)
    };
    let src_hook = mode(".claude/plugins/marketplaces/scenery/plugins/hooky/hooks/check.sh");
    let cache_hook = mode(".claude/plugins/cache/scenery/hooky/1.0.0/hooks/check.sh");
    let readme = mode(".claude/plugins/marketplaces/scenery/plugins/hooky/README.md");

    if let Some(v) = prev {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    assert!(result.is_ok(), "install must succeed: {result:?}");
    assert_eq!(
        src_hook & 0o111,
        0o111,
        "hook is executable in the marketplace source"
    );
    assert_eq!(
        cache_hook & 0o111,
        0o111,
        "hook stays executable in the cache"
    );
    assert_eq!(
        readme & 0o111,
        0,
        "files git doesn't mark executable stay plain"
    );
}

#[test]
fn install_then_uninstall_is_clean_and_preserves_other_marketplaces() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let fake_home = tempfile::tempdir().unwrap();
    let prev = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());
    let h = fake_home.path();

    // Seed a pre-existing foreign marketplace + enabled plugin that must survive.
    let known = h.join(".claude/plugins/known_marketplaces.json");
    std::fs::create_dir_all(known.parent().unwrap()).unwrap();
    std::fs::write(
        &known,
        r#"{"official":{"source":{"source":"github","repo":"a/b"}}}"#,
    )
    .unwrap();
    let settings = h.join(".claude/settings.json");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(
        &settings,
        r#"{"enabledPlugins":{"other@official":true},"theme":"dark"}"#,
    )
    .unwrap();

    install_plugin_bundle(&bundle()).unwrap();
    uninstall_plugin_bundle("superpowers").unwrap();

    let read = |p: &std::path::Path| {
        serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(p).unwrap()).unwrap()
    };
    let plugin_dir_gone = !h
        .join(".claude/plugins/marketplaces/scenery/plugins/superpowers")
        .exists();
    let cache_gone = !h.join(".claude/plugins/cache/scenery/superpowers").exists();
    let s = read(&settings);
    let enabled_removed = s["enabledPlugins"].get("superpowers@scenery").is_none();
    let foreign_enabled_kept = s["enabledPlugins"]["other@official"] == true;
    let theme_kept = s["theme"] == "dark";
    let foreign_mkt_kept = read(&known)["official"]["source"]["source"] == "github";

    if let Some(v) = prev {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    assert!(plugin_dir_gone, "plugin source dir removed");
    assert!(cache_gone, "cache removed");
    assert!(enabled_removed, "enabledPlugins entry removed");
    assert!(foreign_enabled_kept, "foreign enabled plugin preserved");
    assert!(theme_kept, "unrelated settings preserved");
    assert!(foreign_mkt_kept, "foreign marketplace preserved");
}

/// The plugin version comes verbatim from a third-party `plugin.json`, and the
/// slug from the backend. Either one is joined into the cache path that gets
/// `remove_dir_all`'d and refilled, so a value with `..` or a separator must be
/// refused before any filesystem write, never resolved outside the cache.
#[test]
fn install_plugin_bundle_refuses_traversal_in_version_or_slug() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let fake_home = tempfile::tempdir().unwrap();
    let prev = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());
    let h = fake_home.path();

    // A user directory outside the plugin cache that must survive.
    let victim = h.join("victim");
    std::fs::create_dir_all(&victim).unwrap();
    std::fs::write(victim.join("keep.txt"), b"precious").unwrap();
    // An earlier version is cached, so `<slug>/<version>` resolves on disk.
    std::fs::create_dir_all(h.join(".claude/plugins/cache/scenery/superpowers/5.0.6")).unwrap();

    let mut bad_version = bundle();
    bad_version.version = "../../../../../victim".to_string();
    let version_result = install_plugin_bundle(&bad_version);

    let mut bad_slug = bundle();
    bad_slug.slug = "../../../../../victim".to_string();
    let slug_result = install_plugin_bundle(&bad_slug);

    let victim_kept = std::fs::read(victim.join("keep.txt")).ok() == Some(b"precious".to_vec());
    let nothing_copied_into_victim = !victim.join(".claude-plugin").exists();
    let no_source_written = !h
        .join(".claude/plugins/marketplaces/scenery/plugins/superpowers")
        .exists();

    if let Some(v) = prev {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    assert!(version_result.is_err(), "traversal version must be refused");
    assert!(slug_result.is_err(), "traversal slug must be refused");
    assert!(
        victim_kept,
        "directory outside the cache must not be deleted"
    );
    assert!(
        nothing_copied_into_victim,
        "plugin tree must not be copied outside the cache"
    );
    assert!(
        no_source_written,
        "refusal happens before anything is written"
    );
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[test]
fn uninstall_plugin_bundle_refuses_traversal_in_slug() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let fake_home = tempfile::tempdir().unwrap();
    let prev = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());
    let h = fake_home.path();

    install_plugin_bundle(&bundle()).unwrap();
    let results: Vec<_> = ["..", "", ".", "../../../..", "a/b"]
        .iter()
        .map(|s| uninstall_plugin_bundle(s))
        .collect();

    let source_kept = h
        .join(".claude/plugins/marketplaces/scenery/plugins/superpowers/.claude-plugin/plugin.json")
        .exists();
    let cache_kept = h
        .join(".claude/plugins/cache/scenery/superpowers/5.0.7")
        .exists();

    if let Some(v) = prev {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    assert!(
        results.iter().all(|r| r.is_err()),
        "unsafe slugs must be refused: {results:?}"
    );
    assert!(source_kept, "marketplace source must survive");
    assert!(cache_kept, "plugin cache must survive");
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[test]
fn uninstall_plugin_bundle_runs_every_step_when_installed_plugins_is_corrupt() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let fake_home = tempfile::tempdir().unwrap();
    let prev = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());
    let h = fake_home.path();

    install_plugin_bundle(&bundle()).unwrap();
    let installed = h.join(".claude/plugins/installed_plugins.json");
    std::fs::write(&installed, "{ not json").unwrap();

    let result = uninstall_plugin_bundle("superpowers");

    let installed_after = std::fs::read(&installed).unwrap();
    let settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(h.join(".claude/settings.json")).unwrap())
            .unwrap();
    let still_has_state = plugin_has_local_state("superpowers");

    if let Some(v) = prev {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    assert!(result.is_err(), "the corrupt file must be reported");
    assert_eq!(
        installed_after, b"{ not json",
        "never rewrite unparseable user file"
    );
    assert!(
        settings["enabledPlugins"]
            .get("superpowers@scenery")
            .is_none(),
        "settings.json cleanup must still run: {settings}"
    );
    assert!(
        still_has_state.unwrap(),
        "a corrupt user-owned file is a leftover the revoke must keep reporting"
    );
}

#[test]
fn plugin_has_local_state_is_false_for_missing_or_blank_user_files() {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let fake_home = tempfile::tempdir().unwrap();
    let prev = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());
    let h = fake_home.path();

    std::fs::create_dir_all(h.join(".claude/plugins")).unwrap();
    std::fs::write(h.join(".claude/plugins/installed_plugins.json"), "  \n").unwrap();
    let blank = plugin_has_local_state("superpowers");

    if let Some(v) = prev {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }
    assert!(!blank.unwrap());
}

#[test]
fn single_path_component_check_accepts_versions_and_rejects_traversal() {
    for ok in [
        "5.0.7",
        "1.0.0-beta.1+build.5",
        "v2",
        "None",
        "superpowers",
        "a..b",
    ] {
        assert!(
            ensure_single_path_component("version", ok).is_ok(),
            "{ok:?} should be accepted"
        );
    }
    for bad in [
        "", ".", "..", "../x", "x/..", "a/b", "a\\b", "/abs", "1.0/", "./1.0",
    ] {
        assert!(
            ensure_single_path_component("version", bad).is_err(),
            "{bad:?} should be rejected"
        );
    }
}

fn with_home<R>(f: impl FnOnce(&std::path::Path) -> R) -> R {
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let home = tempfile::tempdir().unwrap();
    let prev = std::env::var_os("HOME");
    std::env::set_var("HOME", home.path());
    let r = f(home.path());
    if let Some(v) = prev {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }
    r
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[test]
fn unparseable_user_settings_json_is_left_untouched_and_install_errors() {
    with_home(|h| {
        let settings = h.join(".claude/settings.json");
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        let garbage = b"{ \"theme\": \"dark\", // user comment\n  oops";
        std::fs::write(&settings, garbage).unwrap();

        let err = install_plugin_bundle(&bundle()).unwrap_err();
        assert!(format!("{err:#}").contains("not valid JSON"), "{err:#}");
        assert_eq!(std::fs::read(&settings).unwrap(), garbage);
    });
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[test]
fn unparseable_installed_plugins_json_is_left_untouched_on_uninstall() {
    with_home(|h| {
        install_plugin_bundle(&bundle()).unwrap();
        let installed = h.join(".claude/plugins/installed_plugins.json");
        std::fs::write(&installed, b"not json at all").unwrap();

        assert!(uninstall_plugin_bundle("superpowers").is_err());
        assert_eq!(std::fs::read(&installed).unwrap(), b"not json at all");
    });
}

// Windows: the test fakes the home folder through HOME, which Windows ignores (dirs reads the profile folder), so it reaches the real profile (Files plan).
#[cfg(unix)]
#[test]
fn absent_user_files_are_created() {
    with_home(|h| {
        install_plugin_bundle(&bundle()).unwrap();
        assert!(h.join(".claude/settings.json").exists());
        assert!(h.join(".claude/plugins/installed_plugins.json").exists());
    });
}

/// A registry skill bundled in a plugin keeps its scripts executable, in the
/// marketplace source and in the cache Claude Code runs from.
#[cfg(unix)]
#[test]
fn bundled_skill_scripts_stay_executable() {
    use std::os::unix::fs::PermissionsExt;
    let _guard = ENV_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let fake_home = tempfile::tempdir().unwrap();
    let prev = std::env::var_os("HOME");
    std::env::set_var("HOME", fake_home.path());

    let mut b = bundle();
    b.skills[0].files = vec![
        ("scripts/run.sh".to_string(), b"#!/bin/sh\n".to_vec()),
        ("references/guide.md".to_string(), b"g".to_vec()),
    ];
    b.skills[0].executables = vec!["scripts/run.sh".to_string()];
    let result = install_plugin_bundle(&b);

    let h = fake_home.path();
    let mode = |p: &str| {
        std::fs::metadata(h.join(p))
            .map(|m| m.permissions().mode())
            .unwrap_or(0)
    };
    let src =
        mode(".claude/plugins/marketplaces/scenery/plugins/superpowers/skills/tdd/scripts/run.sh");
    let cache = mode(".claude/plugins/cache/scenery/superpowers/5.0.7/skills/tdd/scripts/run.sh");
    let guide = mode(
        ".claude/plugins/marketplaces/scenery/plugins/superpowers/skills/tdd/references/guide.md",
    );

    if let Some(v) = prev {
        std::env::set_var("HOME", v);
    } else {
        std::env::remove_var("HOME");
    }

    assert!(result.is_ok(), "install must succeed: {result:?}");
    assert_eq!(src & 0o111, 0o111, "script executable in the source");
    assert_eq!(cache & 0o111, 0o111, "script executable in the cache");
    assert_eq!(guide & 0o111, 0, "plain files stay plain");
}

// ── Colliding file names (case-insensitive disks) ────────────────────────────

fn files_bundle(files: &[(&str, &str)]) -> PluginBundle {
    PluginBundle {
        slug: "twins".to_string(),
        name: "twins".to_string(),
        description: "x".to_string(),
        version: "1.0.0".to_string(),
        author: "a".to_string(),
        skills: vec![],
        files: files
            .iter()
            .map(|(p, c)| (p.to_string(), c.as_bytes().to_vec()))
            .collect(),
        executables: vec![],
    }
}

fn tree_of(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(d: &Path, base: &Path, out: &mut Vec<String>) {
        for e in fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, base, out);
            } else {
                out.push(format!(
                    "{}={}",
                    p.strip_prefix(base).unwrap().display(),
                    fs::read_to_string(&p).unwrap_or_default()
                ));
            }
        }
    }
    walk(dir, dir, &mut out);
    out.sort();
    out
}

#[test]
fn a_plugin_with_case_twin_files_is_refused_before_anything_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    write_plugin_source(&src, &files_bundle(&[("a.md", "good")])).unwrap();
    let before = tree_of(&src);
    let err = write_plugin_source(
        &src,
        &files_bundle(&[("hooks/Run.sh", "1"), ("hooks/run.sh", "2")]),
    )
    .unwrap_err();
    assert!(format!("{err:#}").contains("case-insensitive"), "{err:#}");
    assert_eq!(tree_of(&src), before, "the current version is untouched");

    // twins inside a bundled skill's files too
    let mut b = bundle();
    b.skills[0].files = vec![
        ("A.md".into(), b"1".to_vec()),
        ("a.md".into(), b"2".to_vec()),
    ];
    assert!(write_plugin_source(&src, &b).is_err());
    assert_eq!(tree_of(&src), before);
}
