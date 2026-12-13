#![allow(clippy::unwrap_used)]

use super::*;
use crate::sync_choose::tests::{
    content, db, fx, hold, home, journal, mixed, names, outcome, skill, tree, Fx,
};
use scenery_core::restore_journal::{JournalEntry, JournalOp, JournalSource, RestoreJournal};
use scenery_core::safe_copy::tree_fingerprint;
use scenery_daemon::managed_paths::inventory::skill_item_id;
use scenery_mcp::ownership::MANAGED_MARKER_FILENAME;
use std::fs;
use std::path::{Path, PathBuf};

type Tree = Vec<(String, String, bool, Vec<u8>)>;

/// A catalog skill `notes` installed by Scenery (an active install row, its
/// marker and push entry, Claude Code's link), then a differing folder the
/// user put where the link was, held for `slug_collision`.
struct Catalog {
    canonical: PathBuf,
    canonical_tree: Tree,
    stray: PathBuf,
    stray_tree: Tree,
}

fn catalog(f: &Fx) -> Catalog {
    let h = home(f).to_path_buf();
    let canonical = skill(&h, ".agents/skills", "notes", "catalog copy");
    scenery_daemon::managed_paths::marker::write_file_marker(
        &canonical,
        Some("inst-1"),
        "deadbeef",
        "2026-12-11T00:00:00Z",
    )
    .unwrap();
    let hash = tree_fingerprint(&canonical, &[MANAGED_MARKER_FILENAME]).unwrap();
    let c = db(f);
    c.execute(
        "INSERT INTO managed_path_markers (path, kind, slug, installation_id, source_sha256, migrated_at) \
         VALUES (?1, 'skill', 'notes', 'inst-1', 'x', 'now')",
        [canonical.to_string_lossy()],
    )
    .unwrap();
    c.execute(
        "INSERT INTO installed_skills(skill_id, active_version, install_root, channel, current_status) \
         VALUES ('notes', '1.0.0', '/r', 'stable', 'active')",
        [],
    )
    .unwrap();
    RestoreJournal::new(f.env.status.root.clone())
        .append(
            JournalEntry::new(
                JournalOp::ArtifactPush,
                JournalSource::Managed,
                canonical.to_string_lossy(),
            )
            .with_slug("notes")
            .with_client("all")
            .with_detail(serde_json::json!({"installation_id": "inst-1", "tree_sha256": hash})),
        )
        .unwrap();
    let stray = skill(&h, ".claude/skills", "notes", "stray copy");
    hold(f, "notes", &stray);
    Catalog {
        canonical_tree: tree(&canonical),
        stray_tree: tree(&stray),
        canonical,
        stray,
    }
}

fn result_of(c: &Chosen, id: &str) -> String {
    c.report
        .results
        .iter()
        .find(|r| r.id == id)
        .unwrap()
        .message
        .clone()
}

#[test]
fn use_the_stray_beside_an_own_synced_copy() {
    let f = fx(true);
    let m = mixed(&f, true);
    let canonical_before = tree(&m.canonical);

    let c = use_copy(&f.env, &m.stray_id);

    assert_eq!(c.exit, 0, "{:?}", c.report.results);
    assert!(c.moved);
    assert_eq!(outcome(&c, &m.stray_id), LocalOutcome::Used);
    assert_eq!(outcome(&c, &m.canonical_id), LocalOutcome::Replaced);
    assert_eq!(c.report.own, Some(true));
    assert_eq!(content(&m.canonical), m.stray_tree, "the stray's files");
    assert!(m.canonical.join(MANAGED_MARKER_FILENAME).is_file());
    assert!(fs::symlink_metadata(&m.stray)
        .unwrap()
        .file_type()
        .is_symlink());
    let used = result_of(&c, &m.stray_id);
    assert!(
        used.contains("Claude Code's link to the synced copy is at ~/.claude/skills/notes again."),
        "{used}"
    );
    assert!(result_of(&c, &m.canonical_id).contains("new private version"));
    assert_eq!(c.report.set_aside.len(), 2);
    assert!(c.report.set_aside.iter().all(|p| p.starts_with("~/")));
    let backups: Vec<Tree> = journal(&f)
        .iter()
        .filter(|e| e.detail.get("reason").and_then(|v| v.as_str()) == Some("sync_use"))
        .map(|e| tree(Path::new(e.backup_path.as_deref().unwrap())))
        .collect();
    assert_eq!(backups, vec![canonical_before, m.stray_tree.clone()]);
    let json = serde_json::to_value(&c.report).unwrap();
    assert_eq!(json["results"][0]["result"], "used");
    assert_eq!(json["results"][1]["result"], "replaced");
    assert_eq!(json["own"], true);
}

#[test]
fn use_the_stray_beside_a_catalog_install() {
    let f = fx(true);
    let cat = catalog(&f);
    db(&f)
        .execute(
            "INSERT INTO sync_state (key, value) VALUES ('managed_paths_mode', 'quarantine')",
            [],
        )
        .unwrap();
    let stray_id = skill_item_id("claude-code", "notes");

    let c = use_copy(&f.env, &stray_id);

    assert_eq!(c.exit, 0, "{:?}", c.report.results);
    assert_eq!(c.report.own, Some(false));
    let replaced = result_of(&c, &skill_item_id("shared", "notes"));
    assert!(replaced.contains("private branch"), "{replaced}");
    assert!(
        replaced.contains("does not run until IT approves it"),
        "{replaced}"
    );
    assert_eq!(content(&cat.canonical), cat.stray_tree);
}

#[test]
fn use_is_refused_without_a_synced_copy_and_for_unusable_copies() {
    // A plain pair, neither synced: choose a copy to keep instead.
    {
        let f = fx(true);
        let (claude, shared, claude_id, _) = crate::sync_choose::tests::pair(&f);
        let before = (tree(&claude), tree(&shared));
        let c = use_copy(&f.env, &claude_id);
        assert_eq!(c.exit, 2, "{:?}", c.report.results);
        assert!(c.report.results[0]
            .message
            .contains("Choose the copy to keep"));
        assert_eq!((tree(&claude), tree(&shared)), before);
    }
    // The synced copy itself is not a held copy.
    {
        let f = fx(true);
        let m = mixed(&f, true);
        assert_eq!(use_copy(&f.env, &m.canonical_id).exit, 2);
    }
    // Free mode.
    {
        let f = fx(false);
        let m = mixed(&f, true);
        assert_eq!(use_copy(&f.env, &m.stray_id).exit, 2);
    }
    // A link inside the stray, or what looks like a secret: nothing changes.
    for bad in ["link", "secret"] {
        let f = fx(true);
        let m = mixed(&f, true);
        if bad == "link" {
            std::os::unix::fs::symlink("/etc/hosts", m.stray.join("hosts")).unwrap();
        } else {
            fs::write(
                m.stray.join("config.md"),
                "token: ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            )
            .unwrap();
        }
        let before = (tree(&m.canonical), tree(&m.stray), journal(&f).len());
        let c = use_copy(&f.env, &m.stray_id);
        assert_eq!(c.exit, 2, "{bad}: {:?}", c.report.results);
        let want = if bad == "link" {
            "contains a link"
        } else {
            "looks like a password or key"
        };
        assert!(
            c.report.results[0].message.contains(want),
            "{bad}: {:?}",
            c.report.results
        );
        assert_eq!(
            (tree(&m.canonical), tree(&m.stray), journal(&f).len()),
            before,
            "{bad}"
        );
    }
}

/// A swap cut short is settled by the next `sync choose`, before it reads.
#[test]
fn the_next_choose_settles_an_interrupted_use() {
    use scenery_daemon::managed_paths::sync_use::{Step, UseHooks};
    let mut f = fx(true);
    let m = mixed(&f, true);
    let before = tree(&m.canonical);
    f.env.use_hooks = UseHooks {
        crash_at: Some(Step::AfterMoveOld),
        before_relink: None,
        ..Default::default()
    };
    let c = use_copy(&f.env, &m.stray_id);
    assert_eq!(c.exit, 1, "{:?}", c.report.results);
    assert!(c.report.results[0]
        .message
        .contains("Scenery finishes or undoes the change on its next sync."));
    assert!(!m.canonical.exists());
    f.env.use_hooks = UseHooks::default();
    let again = use_copy(&f.env, &m.stray_id);
    assert_eq!(again.exit, 0, "{:?}", again.report.results);
    assert_eq!(content(&m.canonical), m.stray_tree);
    // The rolled-back first try changed nothing; its backups are of the
    // same trees.
    let first = journal(&f)
        .into_iter()
        .find(|e| {
            e.source == JournalSource::Managed
                && e.detail.get("reason").and_then(|v| v.as_str()) == Some("sync_use")
        })
        .unwrap();
    assert_eq!(
        tree(Path::new(first.backup_path.as_deref().unwrap())),
        before
    );
}

// ── Restore original setup ───────────────────────────────────────────────────

fn edited_trees(report_dir: &Path) -> Vec<Tree> {
    let mut v = Vec::new();
    if let Ok(rd) = fs::read_dir(report_dir.join("edited")) {
        for e in rd {
            v.push(tree(&e.unwrap().path()));
        }
    }
    v
}

fn restore(f: &Fx) -> (crate::uninstall::RestoreReport, PathBuf) {
    let report_dir = home(f).join("report");
    let mut report = crate::uninstall::RestoreReport::default();
    crate::uninstall::replay_then_sweep(&journal(f), &mut report, &report_dir);
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    (report, report_dir)
}

/// Own skill, `--use`, then what `uninstall --yes` runs. `original_at_claude`:
/// the pre-Scenery original lived where the stray is now (one path, two
/// copies: the original goes back there and the stray goes to `edited/`, the
/// rule `sync choose` follows); else it lived at the canonical path and each
/// tree goes back to its own path. `edited`: the synced copy had changes not
/// uploaded yet, which end in `edited/`.
fn own_restore(original_at_claude: bool, edited: bool) {
    let f = fx(true);
    let m = mixed(&f, original_at_claude);
    if edited {
        fs::write(m.canonical.join("mine.txt"), "my own edit").unwrap();
    }
    let replaced = content(&m.canonical);
    assert_eq!(use_copy(&f.env, &m.stray_id).exit, 0);

    let (_report, report_dir) = restore(&f);

    assert_eq!(tree(&m.original_at), m.original, "the original is back");
    let kept = edited_trees(&report_dir);
    if original_at_claude {
        assert!(names(&home(&f).join(".agents/skills")).is_empty());
        assert!(kept.contains(&m.stray_tree), "the stray is kept: {kept:?}");
    } else {
        assert_eq!(
            tree(&m.stray),
            m.stray_tree,
            "the stray is back at its path"
        );
        assert_eq!(names(&home(&f).join(".claude/skills")), vec!["notes"]);
    }
    if edited {
        assert!(kept.contains(&replaced), "the replaced edits: {kept:?}");
    } else {
        assert!(
            !kept.contains(&replaced),
            "pristine content is not duplicated"
        );
    }
}

#[test]
fn own_restore_original_at_the_stray_path() {
    own_restore(true, false);
}

#[test]
fn own_restore_original_at_the_stray_path_edited() {
    own_restore(true, true);
}

#[test]
fn own_restore_original_at_canonical() {
    own_restore(false, false);
}

#[test]
fn own_restore_original_at_canonical_edited() {
    own_restore(false, true);
}

/// Catalog skill, `--use`, restore: the stray is back at its own path byte for
/// byte, the catalog copy is gone, and an edited catalog copy's content is
/// kept in `edited/`.
fn catalog_restore(edited: bool) {
    let f = fx(true);
    let cat = catalog(&f);
    if edited {
        fs::write(cat.canonical.join("mine.txt"), "my own edit").unwrap();
    }
    let replaced = content(&cat.canonical);
    assert_eq!(
        use_copy(&f.env, &skill_item_id("claude-code", "notes")).exit,
        0
    );

    let (_report, report_dir) = restore(&f);

    assert_eq!(tree(&cat.stray), cat.stray_tree);
    assert!(!cat.canonical.exists(), "the catalog copy is swept");
    let kept = edited_trees(&report_dir);
    if edited {
        assert_eq!(kept, vec![replaced]);
    } else {
        assert!(kept.is_empty(), "{kept:?}");
        assert_ne!(cat.canonical_tree, cat.stray_tree);
    }
}

#[test]
fn catalog_restore_unedited() {
    catalog_restore(false);
}

#[test]
fn catalog_restore_edited() {
    catalog_restore(true);
}

/// Own skill with an edit not uploaded yet, `--use`, the upload of the used
/// copy (its tree becomes the baseline), `skill uninstall`, then what
/// `uninstall --yes` runs: the unsynced edit ends in `edited/` byte for byte.
#[test]
fn an_unsynced_edit_replaced_by_use_survives_skill_uninstall_and_restore() {
    use scenery_daemon::managed_paths::marker::{set_marker_provenance, Provenance};
    let f = fx(true);
    let m = mixed(&f, true);
    fs::write(m.canonical.join("mine.txt"), "my edit, never uploaded").unwrap();
    let edited = content(&m.canonical);
    assert_eq!(use_copy(&f.env, &m.stray_id).exit, 0);
    // The drift upload made the used copy the baseline.
    set_marker_provenance(
        &db(&f),
        &m.canonical.to_string_lossy(),
        &Provenance {
            origin: Some("auto_managed".into()),
            skill_id: Some("sk-notes".into()),
            tree_hash: Some(
                scenery_core::skill_tree::survey(&m.canonical)
                    .unwrap()
                    .tree_hash,
            ),
            hash_version: Some(2),
            ..Default::default()
        },
    )
    .unwrap();
    let state = scenery_core::state::AppState::bootstrap_in(f.env.status.root.clone()).unwrap();
    let (_, own) = scenery_daemon::managed_paths::own_uninstall::uninstall_projection_detailed(
        &state, "notes",
    )
    .unwrap();
    assert!(own.is_some());
    assert!(!m.canonical.exists());

    let (_report, report_dir) = restore(&f);
    let kept = edited_trees(&report_dir);
    assert!(
        kept.contains(&edited),
        "the unsynced edit is kept: {kept:?}"
    );
}
