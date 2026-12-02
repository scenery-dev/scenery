//! Free mode (`scenery local`): manage a user's own skill with no daemon and
//! no backend.
//!
//! Managing a skill leaves exactly this behind:
//!
//! - one real copy at `~/.agents/skills/<slug>` (read natively by Cursor,
//!   Codex and Gemini CLI), byte for byte the winning source plus ONE added
//!   file, the `.scenery-managed.json` sidecar;
//! - a symlink at `~/.claude/skills/<slug>` for Claude Code;
//! - a `managed_path_markers` row (origin `local_managed`) saying Scenery owns
//!   the canonical copy;
//! - a full backup of every original under `restore-backups/` with a
//!   restore-journal entry, taken BEFORE anything is written or moved;
//! - a `local_items` row (`skill:shared:<slug>`, state `managed`).
//!
//! # Order of work (see [`manage_skill`])
//!
//! lock, recover interrupted conversions, classify and hash the sources, back
//! every source up, build the new tree in a staging directory beside the
//! canonical path (copy plus sidecar), swap it in under the conversion
//! protocol ([`super::conversion`]), commit, write the marker row, move the
//! other sources aside, link Claude Code, write the `local_items` row, delete
//! the aside copies.
//!
//! The marker row is written AFTER the conversion commits, as the pusher does:
//! a crash before the commit rolls the canonical path back, and a row written
//! earlier would then vouch for a directory Scenery never converted.
//!
//! # Failure
//!
//! Anything that fails after the backups were taken is undone for this slug
//! (aside directories moved back, link removed, canonical path restored from
//! its backup or removed, rows deleted). Backups are always left in place and
//! the `Failed` message names where they are. If the undo itself fails the
//! message says so.
//!
//! # Locking
//!
//! `manage_skill` holds the existing `skill-removal.lock` file lock
//! ([`super::marker::try_lock_skill_removal`]) for the whole run, so two
//! `scenery local` processes cannot convert at once. A second one gets
//! `Failed` ("another Scenery command is running") instead of waiting.
//!
//! `SCENERY_DISABLE_FILESYSTEM_RECONCILER` is deliberately ignored: this code
//! never calls the pusher.

use super::{
    conversion::{recover_interrupted, Conversion},
    links::{link_dir, link_is_intact, LinkMode},
    marker::{
        db_ownership, delete_marker_row, insert_db_marker, is_already_marked,
        set_marker_provenance, try_lock_skill_removal, write_file_marker_with, DbOwnership,
        ManagedPathMarker, Provenance, HASH_VERSION_TREE, ORIGIN_LOCAL_MANAGED,
    },
};
use anyhow::{Context, Result};
use rusqlite::Connection;
use scenery_core::{
    local_state::{self, LocalItem},
    restore_journal::{sha256_hex, RestoreJournal},
    safe_copy::{copy_tree, unique_token},
    safe_path::validate_single_component,
    skill_tree::survey,
    state::AppState,
};
use serde::Serialize;
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use tracing::warn;

/// What happened to one item. Later free-mode commands use the variants this
/// task does not itself produce.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalOutcome {
    Managed,
    Disabled,
    Enabled,
    Removed,
    Off,
    On,
    Restored,
    Changed,
    Conflict,
    Refused,
    Protected,
    PaidOnly,
    Unsupported,
    NotFound,
    Failed,
}

/// One result line per item the caller asked about.
#[derive(Debug, Clone, Serialize)]
pub struct LocalResult {
    pub id: String,
    pub result: LocalOutcome,
    pub message: String,
    /// Source ids to choose between, for `Conflict`.
    pub candidates: Vec<String>,
}

impl LocalResult {
    pub fn new(id: &str, result: LocalOutcome, message: impl Into<String>) -> Self {
        Self {
            id: id.to_string(),
            result,
            message: message.into(),
            candidates: Vec::new(),
        }
    }
}

/// One copy of a skill found on this machine.
pub struct SkillSource {
    pub id: String,
    pub path: PathBuf,
    /// The tree hash the scan saw; a mismatch means the skill changed since.
    pub expected_hash: Option<String>,
}

/// Name of the sidecar Scenery writes into a managed skill.
const SIDECAR: &str = ".scenery-managed.json";

/// Manage the copies of skill `slug` in `sources`. See the module docs.
///
/// All `sources` share one slug. `keep` names the source whose content wins
/// when they differ. One result per source, in input order. Never panics and
/// never touches anything outside `home` and the state directory.
pub fn manage_skill(
    state: &AppState,
    home: &Path,
    slug: &str,
    sources: &[SkillSource],
    keep: Option<&str>,
) -> Vec<LocalResult> {
    manage_skill_with(state, home, slug, sources, keep, &Hooks::real())
}

// ── Injection points (tests only replace these) ─────────────────────────────────

type RenameFn = fn(&Path, &Path) -> io::Result<()>;
type LinkFn = fn(&Path, &Path) -> Result<LinkMode>;
type StepFn = fn() -> Result<()>;

struct Hooks {
    /// Moves a source directory aside (and back on undo).
    rename: RenameFn,
    /// Makes the Claude Code link.
    link: LinkFn,
    /// Runs just before the staged tree is swapped in.
    before_swap: StepFn,
}

impl Hooks {
    fn real() -> Self {
        Self {
            rename: |from, to| fs::rename(from, to),
            link: |canonical, link| link_dir(canonical, link, false),
            before_swap: || Ok(()),
        }
    }
}

// ── Entry ───────────────────────────────────────────────────────────────────────

fn manage_skill_with(
    state: &AppState,
    home: &Path,
    slug: &str,
    sources: &[SkillSource],
    keep: Option<&str>,
    hooks: &Hooks,
) -> Vec<LocalResult> {
    let mut out: Vec<Option<LocalResult>> = vec![None; sources.len()];
    run(state, home, slug, sources, keep, hooks, &mut out);
    out.into_iter()
        .enumerate()
        .map(|(i, r)| {
            r.unwrap_or_else(|| {
                LocalResult::new(
                    &sources[i].id,
                    LocalOutcome::Failed,
                    "Internal error: no result was produced. Nothing was changed.",
                )
            })
        })
        .collect()
}

type Out = [Option<LocalResult>];

fn set(out: &mut Out, i: usize, sources: &[SkillSource], r: LocalOutcome, msg: impl Into<String>) {
    out[i] = Some(LocalResult::new(&sources[i].id, r, msg));
}

fn fill_unset(out: &mut Out, sources: &[SkillSource], r: LocalOutcome, msg: &str) {
    for i in 0..out.len() {
        if out[i].is_none() {
            set(out, i, sources, r.clone(), msg);
        }
    }
}

fn fill_idx(
    out: &mut Out,
    idx: &[usize],
    sources: &[SkillSource],
    r: LocalOutcome,
    msg: &str,
    candidates: Vec<String>,
) {
    for &i in idx {
        let mut res = LocalResult::new(&sources[i].id, r.clone(), msg);
        res.candidates = candidates.clone();
        out[i] = Some(res);
    }
}

/// Show `p` with the home directory written as `~`.
fn tilde(home: &Path, p: &Path) -> String {
    match p.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

/// Error text with every occurrence of the home path masked.
fn mask(home: &Path, text: &str) -> String {
    let h = home.display().to_string();
    if h.is_empty() || h == "/" {
        return text.to_string();
    }
    text.replace(&h, "~")
}

fn same_path(a: &Path, b: &Path) -> bool {
    a == b || matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
}

fn exists_no_follow(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

fn remove_any(p: &Path) -> io::Result<()> {
    match fs::symlink_metadata(p) {
        Ok(m) if m.file_type().is_dir() => fs::remove_dir_all(p),
        Ok(_) => fs::remove_file(p),
        Err(_) => Ok(()),
    }
}

enum Plan {
    /// The canonical copy is already Scenery's; only the other copies fold in.
    Existing,
    /// The canonical path holds one of the sources (the user's own copy).
    InPlace,
    /// Nothing at the canonical path yet.
    Create,
}

// ── The work ────────────────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments, clippy::cognitive_complexity)]
fn run(
    state: &AppState,
    home: &Path,
    slug: &str,
    sources: &[SkillSource],
    keep: Option<&str>,
    hooks: &Hooks,
    out: &mut Out,
) {
    if let Err(e) = validate_single_component("skill name", slug) {
        fill_unset(out, sources, LocalOutcome::Unsupported, &format!("{e}"));
        return;
    }
    // One `scenery local` at a time (the existing skill-removal file lock).
    let _lock = match try_lock_skill_removal(state.db_path.as_std_path()) {
        Ok(Some(f)) => f,
        Ok(None) => {
            fill_unset(
                out,
                sources,
                LocalOutcome::Failed,
                "Another Scenery command is changing skills right now. Nothing was changed; try again in a moment.",
            );
            return;
        }
        Err(e) => {
            fill_unset(
                out,
                sources,
                LocalOutcome::Failed,
                &format!(
                    "Could not take the Scenery lock: {}. Nothing was changed.",
                    mask(home, &format!("{e:#}"))
                ),
            );
            return;
        }
    };
    // Step 1: finish or undo any conversion a crash left half done.
    recover_interrupted(state);

    let canonical = home.join(".agents").join("skills").join(slug);
    let claude_link = home.join(".claude").join("skills").join(slug);

    let conn = match Connection::open(&state.db_path) {
        Ok(c) => c,
        Err(e) => {
            fill_unset(
                out,
                sources,
                LocalOutcome::Failed,
                &format!(
                    "Could not open Scenery's state: {}. Nothing was changed.",
                    mask(home, &e.to_string())
                ),
            );
            return;
        }
    };

    let canon_is_dir = fs::symlink_metadata(&canonical)
        .map(|m| m.is_dir())
        .unwrap_or(false);
    let own = if canon_is_dir {
        db_ownership(&conn, "skill", &canonical)
    } else {
        DbOwnership::Untracked
    };
    let ours = matches!(own, DbOwnership::Verified | DbOwnership::EditedOwn);

    // Classify each source. A symlink is checked before anything else (R2).
    let mut live: Vec<usize> = Vec::new();
    for (i, s) in sources.iter().enumerate() {
        match fs::symlink_metadata(&s.path) {
            Err(_) => set(
                out,
                i,
                sources,
                LocalOutcome::NotFound,
                "Not found; nothing was changed.",
            ),
            Ok(m) if m.file_type().is_symlink() => {
                if ours && link_is_intact(&canonical, &s.path).unwrap_or(false) {
                    set(out, i, sources, LocalOutcome::Managed, "already managed");
                } else {
                    set(
                        out,
                        i,
                        sources,
                        LocalOutcome::Unsupported,
                        "linked from elsewhere; left as it is",
                    );
                }
            }
            Ok(m) if !m.is_dir() => set(
                out,
                i,
                sources,
                LocalOutcome::Unsupported,
                "Not a skill folder; left as it is.",
            ),
            Ok(_) => {
                let md = fs::symlink_metadata(s.path.join("SKILL.md"));
                if md.map(|m| m.is_file()).unwrap_or(false) {
                    live.push(i);
                } else {
                    set(
                        out,
                        i,
                        sources,
                        LocalOutcome::Unsupported,
                        "No SKILL.md in this folder; left as it is.",
                    );
                }
            }
        }
    }
    if live.is_empty() {
        return;
    }

    // Step 2: every source must still be what the scan saw.
    let mut hashes: Vec<String> = Vec::new();
    let mut changed = false;
    for &i in &live {
        match survey(&sources[i].path) {
            Ok(sv) => {
                if sources[i]
                    .expected_hash
                    .as_deref()
                    .is_some_and(|h| h != sv.tree_hash)
                {
                    changed = true;
                }
                hashes.push(sv.tree_hash);
            }
            Err(e) => {
                fill_unset(
                    out,
                    sources,
                    LocalOutcome::Failed,
                    &format!(
                        "Could not read {}: {}. Nothing was changed.",
                        tilde(home, &sources[i].path),
                        mask(home, &format!("{e:#}"))
                    ),
                );
                return;
            }
        }
    }
    if changed {
        fill_unset(
            out,
            sources,
            LocalOutcome::Changed,
            "This skill changed after it was scanned. Nothing was touched; scan again.",
        );
        return;
    }
    let hash_of = |i: usize| -> &String { &hashes[live.iter().position(|&x| x == i).unwrap_or(0)] };

    // Sources that are already the managed canonical copy are a no-op.
    let mut todo: Vec<usize> = Vec::new();
    for &i in &live {
        if ours && same_path(&sources[i].path, &canonical) {
            set(out, i, sources, LocalOutcome::Managed, "already managed");
        } else {
            todo.push(i);
        }
    }
    if todo.is_empty() {
        return;
    }
    let todo_ids: Vec<String> = todo.iter().map(|&i| sources[i].id.clone()).collect();

    if own == DbOwnership::HashMismatch {
        fill_idx(
            out,
            &todo,
            sources,
            LocalOutcome::Unsupported,
            "This skill is tracked by another Scenery mode; left as it is.",
            vec![],
        );
        return;
    }

    // Step 3: decide what wins and where it goes.
    let canonical_in_todo = todo
        .iter()
        .any(|&i| same_path(&sources[i].path, &canonical));
    let plan;
    let mut winner: Option<usize> = None;
    if ours {
        let canon_hash = match survey(&canonical) {
            Ok(sv) => sv.tree_hash,
            Err(e) => {
                fill_idx(
                    out,
                    &todo,
                    sources,
                    LocalOutcome::Failed,
                    &format!(
                        "Could not read the managed copy: {}. Nothing was changed.",
                        mask(home, &format!("{e:#}"))
                    ),
                    vec![],
                );
                return;
            }
        };
        if todo.iter().any(|&i| *hash_of(i) != canon_hash) {
            fill_idx(
                out,
                &todo,
                sources,
                LocalOutcome::Conflict,
                &format!(
                    "{} is already managed and differs from this copy. Nothing was changed.",
                    tilde(home, &canonical)
                ),
                todo_ids,
            );
            return;
        }
        plan = Plan::Existing;
    } else {
        if exists_no_follow(&canonical) && !canonical_in_todo {
            fill_idx(
                out,
                &todo,
                sources,
                LocalOutcome::Conflict,
                &format!(
                    "Something else is already at {}. Nothing was changed.",
                    tilde(home, &canonical)
                ),
                vec![],
            );
            return;
        }
        let first = hash_of(todo[0]);
        let differ = todo.iter().any(|&i| hash_of(i) != first);
        winner = if differ {
            match keep.and_then(|k| todo.iter().copied().find(|&i| sources[i].id == k)) {
                Some(i) => Some(i),
                None => {
                    fill_idx(
                        out,
                        &todo,
                        sources,
                        LocalOutcome::Conflict,
                        "These copies differ. Choose which one to keep; nothing was changed.",
                        todo_ids,
                    );
                    return;
                }
            }
        } else {
            todo.iter()
                .copied()
                .find(|&i| same_path(&sources[i].path, &canonical))
                .or(Some(todo[0]))
        };
        plan = if canonical_in_todo {
            Plan::InPlace
        } else {
            Plan::Create
        };
    }

    // The Claude Code path must be free, one of our sources, or already our link.
    if let Ok(m) = fs::symlink_metadata(&claude_link) {
        let ok = if m.file_type().is_symlink() {
            link_is_intact(&canonical, &claude_link).unwrap_or(false)
                || fs::read_link(&claude_link)
                    .map(|t| t == canonical)
                    .unwrap_or(false)
        } else {
            todo.iter()
                .any(|&i| same_path(&sources[i].path, &claude_link))
        };
        if !ok {
            fill_idx(
                out,
                &todo,
                sources,
                LocalOutcome::Conflict,
                &format!(
                    "Something else is already at {}. Nothing was changed.",
                    tilde(home, &claude_link)
                ),
                vec![],
            );
            return;
        }
    }

    // Step 4: back every source up, recording each before the next step.
    let journal = RestoreJournal::for_state(state);
    let mut backups: Vec<(PathBuf, camino::Utf8PathBuf)> = Vec::new();
    for &i in &todo {
        match super::takeover::back_up_before_delete(&journal, slug, &sources[i].path) {
            Ok(dest) => backups.push((sources[i].path.clone(), dest)),
            Err(e) => {
                let kept = backup_locations(home, &backups);
                let tail = if backups.is_empty() {
                    String::new()
                } else {
                    format!(" Backups already taken are kept at {kept}.")
                };
                fill_idx(
                    out,
                    &todo,
                    sources,
                    LocalOutcome::Failed,
                    &format!(
                        "Could not back up {}: {}. Nothing was changed.{tail}",
                        tilde(home, &sources[i].path),
                        mask(home, &format!("{e:#}"))
                    ),
                    vec![],
                );
                return;
            }
        }
    }
    let kept = backup_locations(home, &backups);

    let mut prog = Progress::default();
    let mut notes: Vec<String> = Vec::new();
    let result = execute(
        state,
        home,
        slug,
        sources,
        &todo,
        winner,
        &plan,
        &canonical,
        &claude_link,
        &conn,
        &journal,
        &backups,
        hooks,
        &mut prog,
        &mut notes,
        |i| hash_of(i).clone(),
    );
    match result {
        Ok(()) => {
            let extra = if notes.is_empty() {
                String::new()
            } else {
                format!(" {}", notes.join(" "))
            };
            let msg = format!(
                "Managed. The shared copy is now {}; Claude Code links to it. Originals are backed up at {kept}.{extra}",
                tilde(home, &canonical)
            );
            fill_idx(out, &todo, sources, LocalOutcome::Managed, &msg, vec![]);
        }
        Err(Fail::Changed) => {
            let undone = undo(&mut prog, home, &canonical, &claude_link, &conn, hooks);
            let msg = format!(
                "This skill changed while it was being copied. {}",
                finish_undo(undone, &kept)
            );
            fill_idx(out, &todo, sources, LocalOutcome::Changed, &msg, vec![]);
        }
        Err(Fail::Other(reason)) => {
            let undone = undo(&mut prog, home, &canonical, &claude_link, &conn, hooks);
            let msg = format!(
                "Could not manage {slug}: {}. {}",
                mask(home, &reason),
                finish_undo(undone, &kept)
            );
            fill_idx(out, &todo, sources, LocalOutcome::Failed, &msg, vec![]);
        }
    }
}

fn backup_locations(home: &Path, backups: &[(PathBuf, camino::Utf8PathBuf)]) -> String {
    backups
        .iter()
        .map(|(_, d)| tilde(home, d.as_std_path()))
        .collect::<Vec<_>>()
        .join(", ")
}

fn finish_undo(undone: Vec<String>, kept: &str) -> String {
    if undone.is_empty() {
        format!("Everything was put back as it was. Your backup is at {kept}.")
    } else {
        format!(
            "Putting things back did not fully work ({}). Your originals are safe in the backup at {kept}.",
            undone.join("; ")
        )
    }
}

// ── Execution and undo ──────────────────────────────────────────────────────────

enum Fail {
    /// The source changed while it was being copied.
    Changed,
    Other(String),
}

impl From<anyhow::Error> for Fail {
    fn from(e: anyhow::Error) -> Self {
        Fail::Other(format!("{e:#}"))
    }
}

/// What has been done so far, so a failure can undo exactly that.
#[derive(Default)]
struct Progress {
    /// The new tree is live at the canonical path (conversion committed).
    swapped: bool,
    /// The canonical path did not exist before.
    created: bool,
    /// Backup of what was at the canonical path before, if anything.
    canonical_backup: Option<camino::Utf8PathBuf>,
    row_inserted: bool,
    /// (original path, where it was moved to).
    asides: Vec<(PathBuf, PathBuf)>,
    link_made: bool,
    /// The `local_items` row before we wrote it (`Some(None)` = there was none).
    prev_item: Option<Option<LocalItem>>,
    item_id: String,
}

#[allow(clippy::too_many_arguments)]
fn execute(
    state: &AppState,
    home: &Path,
    slug: &str,
    sources: &[SkillSource],
    todo: &[usize],
    winner: Option<usize>,
    plan: &Plan,
    canonical: &Path,
    claude_link: &Path,
    conn: &Connection,
    _journal: &RestoreJournal,
    backups: &[(PathBuf, camino::Utf8PathBuf)],
    hooks: &Hooks,
    prog: &mut Progress,
    notes: &mut Vec<String>,
    hash_of: impl Fn(usize) -> String,
) -> Result<(), Fail> {
    let now = scenery_core::timefmt::now_rfc3339();
    let mut tree_hash: Option<String> = None;
    let mut skill_sha = String::new();

    // Step 5: build the new tree beside the canonical path and swap it in.
    if let (Some(w), false) = (winner, matches!(plan, Plan::Existing)) {
        let src = &sources[w].path;
        let winner_hash = hash_of(w);
        if let Some(parent) = canonical.parent() {
            fs::create_dir_all(parent).with_context(|| "could not create ~/.agents/skills")?;
        }
        let mut conv = Conversion::begin(state.root_dir.as_std_path(), slug, canonical)
            .context("could not start the conversion")?;

        let built = (|| -> Result<Option<(String, bool)>, Fail> {
            let stats = copy_tree(src, conv.staging())
                .with_context(|| format!("could not copy {}", tilde(home, src)))?;
            if !stats.skipped_special.is_empty() {
                return Err(Fail::Other(
                    "the skill contains a special file (pipe, socket or device) that cannot be copied"
                        .into(),
                ));
            }
            // A sidecar the user's own copy carries is not Scenery's: the
            // backup keeps it, the real sidecar replaces it.
            let theirs = conv.staging().join(SIDECAR);
            let had_sidecar = exists_no_follow(&theirs);
            if had_sidecar {
                remove_any(&theirs).context("could not clear the skill's own marker file")?;
            }
            let sv = survey(conv.staging()).context("could not read the copied skill")?;
            if sv.tree_hash != winner_hash {
                return Ok(None);
            }
            let sha = sha256_hex(
                &fs::read(conv.staging().join("SKILL.md")).context("could not read SKILL.md")?,
            );
            let prov = Provenance {
                origin: Some(ORIGIN_LOCAL_MANAGED.to_string()),
                tree_hash: Some(sv.tree_hash.clone()),
                hash_version: Some(HASH_VERSION_TREE),
                ..Default::default()
            };
            write_file_marker_with(conv.staging(), None, &sha, &now, &prov)
                .context("could not write the marker file")?;
            sync_dir_modes(src, conv.staging());
            tree_hash = Some(sv.tree_hash);
            skill_sha = sha;
            Ok(Some((String::new(), had_sidecar)))
        })();
        match built {
            Ok(Some((_, had_sidecar))) => {
                if had_sidecar {
                    notes.push(
                        "A file named .scenery-managed.json that was in the skill was replaced by Scenery's own marker; the original file is in the backup."
                            .into(),
                    );
                }
            }
            Ok(None) => {
                conv.rollback();
                return Err(Fail::Changed);
            }
            Err(e) => {
                conv.rollback();
                return Err(e);
            }
        }

        if let Err(e) = (hooks.before_swap)() {
            conv.rollback();
            return Err(e.into());
        }
        if let Err(e) = conv.swap_prebacked() {
            conv.rollback();
            return Err(e.into());
        }
        prog.swapped = true;
        prog.created = matches!(plan, Plan::Create);
        prog.canonical_backup = backups
            .iter()
            .find(|(p, _)| same_path(p, canonical))
            .map(|(_, d)| d.clone());
        conv.commit();

        // Step 6: the marker row, after the commit.
        let key = canonical.to_string_lossy().to_string();
        if is_already_marked(conn, &key).unwrap_or(false) {
            // A leftover row without ownership proof (legacy): replace it.
            delete_marker_row(conn, &key)?;
        }
        insert_db_marker(
            conn,
            &ManagedPathMarker {
                path: key.clone(),
                kind: "skill".into(),
                slug: slug.to_string(),
                installation_id: None,
                source_sha256: skill_sha.clone(),
                migrated_at: now.clone(),
            },
        )?;
        prog.row_inserted = true;
        set_marker_provenance(
            conn,
            &key,
            &Provenance {
                origin: Some(ORIGIN_LOCAL_MANAGED.to_string()),
                tree_hash,
                hash_version: Some(HASH_VERSION_TREE),
                ..Default::default()
            },
        )?;
    }

    // Step 7: move the other sources aside, then link Claude Code.
    for &i in todo {
        let p = &sources[i].path;
        if same_path(p, canonical) {
            continue;
        }
        let parent = p.parent().unwrap_or(Path::new("."));
        let aside = parent.join(format!(".{slug}.scenery-aside-{}", unique_token()));
        move_dir(hooks.rename, p, &aside)
            .with_context(|| format!("could not move {} aside", tilde(home, p)))?;
        prog.asides.push((p.clone(), aside));
    }
    let mode = (hooks.link)(canonical, claude_link);
    // Whatever link_dir did is ours to undo: the path was free or already ours.
    prog.link_made = exists_no_follow(claude_link);
    match mode {
        Ok(LinkMode::Symlink) => {}
        Ok(LinkMode::Copy) => {
            return Err(Fail::Other(
                "a symlink for Claude Code could not be made on this system".into(),
            ))
        }
        Err(e) => return Err(e.into()),
    }

    // Step 8: the free-mode record.
    let id = format!("skill:shared:{slug}");
    let prev = local_state::get(conn, &id)?;
    let mut original_paths: Vec<String> = prev
        .as_ref()
        .map(|p| p.original_paths.clone())
        .unwrap_or_default();
    for &i in todo {
        let p = sources[i].path.to_string_lossy().to_string();
        if !original_paths.contains(&p) {
            original_paths.push(p);
        }
    }
    prog.item_id = id.clone();
    prog.prev_item = Some(prev);
    local_state::upsert(
        conn,
        &LocalItem {
            id,
            kind: "skill".into(),
            slug: slug.to_string(),
            state: "managed".into(),
            canonical_path: Some(canonical.to_string_lossy().to_string()),
            original_paths,
            prev_value: None,
            changed_at: now,
        },
    )?;

    // Done: the aside copies are backed up and replaced; drop them.
    for (_, aside) in prog.asides.drain(..) {
        if let Err(e) = remove_any(&aside) {
            warn!(error = %e, "local manage: could not delete an aside copy; it is hidden and backed up");
        }
    }
    Ok(())
}

/// Undo what `prog` records, newest first. Returns what could not be undone.
fn undo(
    prog: &mut Progress,
    home: &Path,
    canonical: &Path,
    claude_link: &Path,
    conn: &Connection,
    hooks: &Hooks,
) -> Vec<String> {
    let mut errs: Vec<String> = Vec::new();
    let mut note = |what: &str, e: String| errs.push(format!("{what}: {}", mask(home, &e)));

    if let Some(prev) = prog.prev_item.take() {
        let r = match prev {
            Some(item) => local_state::upsert(conn, &item),
            None => local_state::delete(conn, &prog.item_id),
        };
        if let Err(e) = r {
            note("the free-mode record", format!("{e:#}"));
        }
    }
    if prog.link_made {
        if let Err(e) = remove_any(claude_link) {
            note("the Claude Code link", e.to_string());
        }
    }
    while let Some((orig, aside)) = prog.asides.pop() {
        if let Err(e) = move_dir(hooks.rename, &aside, &orig) {
            note(
                &format!("moving {} back", tilde(home, &orig)),
                format!("{e:#}"),
            );
        }
    }
    if prog.row_inserted {
        if let Err(e) = delete_marker_row(conn, &canonical.to_string_lossy()) {
            note("the ownership record", format!("{e:#}"));
        }
    }
    if prog.swapped {
        if let Err(e) = restore_canonical(prog, canonical) {
            note(
                &format!("restoring {}", tilde(home, canonical)),
                format!("{e:#}"),
            );
        }
    }
    errs
}

/// Put the canonical path back the way it was: removed if Scenery created it,
/// otherwise rebuilt from its backup beside it and swapped in.
fn restore_canonical(prog: &Progress, canonical: &Path) -> Result<()> {
    if prog.created {
        return remove_any(canonical).context("could not remove the new copy");
    }
    let Some(backup) = &prog.canonical_backup else {
        anyhow::bail!("no backup of the original copy is recorded");
    };
    let parent = canonical.parent().unwrap_or(Path::new("."));
    let slug = canonical
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let tmp = parent.join(format!(".{slug}.scenery-undo-{}", unique_token()));
    copy_tree(backup.as_std_path(), &tmp)
        .context("could not rebuild the original from its backup")?;
    sync_dir_modes(backup.as_std_path(), &tmp);
    if let Err(e) = remove_any(canonical) {
        let _ = remove_any(&tmp);
        return Err(e).context("could not remove the new copy");
    }
    fs::rename(&tmp, canonical).context("could not put the original back")
}

// ── Filesystem helpers ──────────────────────────────────────────────────────────

/// Rename `from` to `to`; when the rename crosses filesystems, copy then
/// remove (a failed copy leaves `from` untouched and removes the partial copy).
fn move_dir(rename: RenameFn, from: &Path, to: &Path) -> Result<()> {
    match rename(from, to) {
        Ok(()) => Ok(()),
        Err(e) if is_cross_device(&e) => {
            match copy_tree(from, to) {
                Ok(s) if s.skipped_special.is_empty() => {}
                Ok(_) => {
                    let _ = remove_any(to);
                    anyhow::bail!("a special file in the folder cannot be copied across disks");
                }
                Err(e) => {
                    let _ = remove_any(to);
                    return Err(e);
                }
            }
            sync_dir_modes(from, to);
            fs::remove_dir_all(from)
                .context("copied across disks but could not remove the old folder")
        }
        Err(e) => Err(e.into()),
    }
}

fn is_cross_device(e: &io::Error) -> bool {
    #[cfg(windows)]
    const EXDEV: i32 = 17; // ERROR_NOT_SAME_DEVICE
    #[cfg(not(windows))]
    const EXDEV: i32 = 18; // EXDEV on Linux and macOS
    e.raw_os_error() == Some(EXDEV)
}

/// Copy directory permission bits from `src` to the same relative directories
/// in `dst` (`safe_copy` creates directories with default modes). The owner
/// keeps rwx so the tree stays removable. Best effort; file modes are already
/// preserved by the file copy.
#[cfg(unix)]
fn sync_dir_modes(src: &Path, dst: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(entries) = fs::read_dir(src) else {
        return;
    };
    for e in entries.flatten() {
        let Ok(m) = fs::symlink_metadata(e.path()) else {
            continue;
        };
        if m.file_type().is_dir() {
            sync_dir_modes(&e.path(), &dst.join(e.file_name()));
        }
    }
    if let Ok(m) = fs::symlink_metadata(src) {
        if m.file_type().is_dir() {
            let _ = fs::set_permissions(
                dst,
                fs::Permissions::from_mode(m.permissions().mode() | 0o700),
            );
        }
    }
}

#[cfg(not(unix))]
fn sync_dir_modes(_src: &Path, _dst: &Path) {}

#[cfg(test)]
#[path = "local_tests.rs"]
mod tests;
