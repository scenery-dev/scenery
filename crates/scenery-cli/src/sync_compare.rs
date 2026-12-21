//! `scenery sync compare <held inventory id> --json`: what differs between a
//! held (`slug_collision`) copy of a skill and the other copy, so the Mac app
//! can show a line diff before the user picks "Remove duplicate" or "Use this
//! copy instead". Teams mode only. Read-only: no file, no `state.db` write, no
//! interrupted-swap recovery, no daemon call.
//!
//! The other copy is the synced copy at `~/.agents/skills/<name>` when there is
//! one (`published: true`); otherwise every other held copy of that name
//! (a plain pair, `published: false`). `against` is a list for that reason.
//!
//! Files: the whole tree, as `--use` copies it and as the full-tree survey
//! hashes it (dot-folders, `node_modules` and secret-named files included),
//! minus Scenery's sidecar `.scenery-managed.json` at the root and every
//! `.DS_Store`. A link is never followed: it is listed as `symlink` with its
//! target text. A folder is listed only when it is on one side and empty there
//! (otherwise its files say it). Sorted by relative path. `status` is `same |
//! changed | only_here | only_other` (an exec bit counts, as in the runner's
//! hash). Contents (`text`) are given for a text file (valid UTF-8, no NUL,
//! at most 256 KiB) whose status is not `same`: both sides for `changed`, the
//! one side for `only_*`. Otherwise `binary_or_large: true` and each side
//! still has `size` and `sha256`. At most 4 MiB of text in all: beyond it a
//! file's `text` is null with `truncated: true`, and the report's `truncated`
//! is true. Paths and link targets are `~`-masked; file contents are not
//! changed.
//!
//! ```json
//! {"schema": 1, "command": "sync_compare", "presence": "full_runner",
//!  "id": "skill:claude-code:notes", "result": "compared", "message": "...",
//!  "name": "notes", "here": {"id": "skill:claude-code:notes", "path": "~/.claude/skills/notes"},
//!  "against": [{"id": "skill:shared:notes", "path": "~/.agents/skills/notes",
//!               "published": true, "own": true,
//!               "files": [{"path": "SKILL.md", "status": "changed", "binary_or_large": false,
//!                          "truncated": false,
//!                          "here": {"kind": "file", "size": 12, "sha256": "...", "exec": false, "text": "...", "target": null},
//!                          "other": {...}}]}],
//!  "truncated": false}
//! ```
//!
//! A refusal keeps the shape with `name` and `here` null and `against` empty.
//! Exit 0 compared, 2 refused (not a full runner, not signed in, not a held
//! copy with a counterpart, run as root: then `{"schema": 1, "command":
//! "sync_compare", "error": "run_as_root"}`), 1 failed (data or a tree could
//! not be read).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use scenery_daemon::managed_paths::inventory::InventoryItem;
use scenery_daemon::managed_paths::local::LocalOutcome;
use scenery_mcp::ownership::MANAGED_MARKER_FILENAME;
use serde::Serialize;

use crate::status::mask_home;
use crate::sync_choose::{is_held_collision, load, unmask, ChooseEnv};

const TEXT_MAX: u64 = 256 * 1024;
const BUDGET: usize = 4 * 1024 * 1024;
const MAX_ENTRIES: usize = 10_000;
const MAX_DEPTH: usize = 32;
/// Bytes of file content one side may hold (the survey's hard cap).
const MAX_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Serialize)]
pub(crate) struct CompareReport {
    pub schema: u32,
    pub command: &'static str,
    pub presence: String,
    pub id: String,
    pub result: LocalOutcome,
    pub message: String,
    pub name: Option<String>,
    pub here: Option<Copy>,
    pub against: Vec<Against>,
    pub truncated: bool,
}

#[derive(Debug, Serialize)]
pub(crate) struct Copy {
    pub id: String,
    pub path: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct Against {
    pub id: String,
    pub path: String,
    pub published: bool,
    pub own: Option<bool>,
    pub files: Vec<FileDiff>,
}

#[derive(Debug, Serialize)]
pub(crate) struct FileDiff {
    pub path: String,
    pub status: &'static str,
    pub binary_or_large: bool,
    pub truncated: bool,
    /// Present (`"secret_name"`) when the file's name looks like a secret
    /// (`.env*`, `*.pem`, `*.key`, SSH keys): its text is never inlined;
    /// `binary_or_large` is then true too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withheld: Option<&'static str>,
    pub here: Option<Side>,
    pub other: Option<Side>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct Side {
    pub kind: &'static str,
    pub size: Option<u64>,
    pub sha256: Option<String>,
    pub exec: bool,
    pub text: Option<String>,
    pub target: Option<String>,
}

pub(crate) struct Compared {
    pub report: CompareReport,
    pub exit: i32,
}

fn refusal(presence: &str, id: &str, result: LocalOutcome, message: &str, exit: i32) -> Compared {
    Compared {
        report: CompareReport {
            schema: 1,
            command: "sync_compare",
            presence: presence.to_string(),
            id: id.to_string(),
            result,
            message: message.to_string(),
            name: None,
            here: None,
            against: Vec::new(),
            truncated: false,
        },
        exit,
    }
}

/// One entry of a tree, by relative path.
#[derive(Debug, Clone)]
struct Entry {
    abs: PathBuf,
    side: Side,
    /// A secret-looking file name: never inlined.
    secret: bool,
}

fn walk(root: &Path, rel: &Path, depth: usize, out: &mut BTreeMap<String, Entry>) -> Result<()> {
    anyhow::ensure!(depth <= MAX_DEPTH, "the folder nests too deep to compare");
    let dir = root.join(rel);
    for e in std::fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))? {
        let e = e.with_context(|| format!("reading {}", dir.display()))?;
        let name = e.file_name();
        if name == ".DS_Store" || (depth == 0 && name == MANAGED_MARKER_FILENAME) {
            continue;
        }
        anyhow::ensure!(out.len() < MAX_ENTRIES, "too many files to compare");
        let rel_child = rel.join(&name);
        let abs = root.join(&rel_child);
        let meta = std::fs::symlink_metadata(&abs)
            .with_context(|| format!("reading {}", abs.display()))?;
        let key = rel_child.to_string_lossy().into_owned();
        let ft = meta.file_type();
        let side = if ft.is_symlink() {
            let t =
                std::fs::read_link(&abs).with_context(|| format!("reading {}", abs.display()))?;
            Side {
                kind: "symlink",
                size: None,
                sha256: None,
                exec: false,
                text: None,
                target: Some(t.to_string_lossy().into_owned()),
            }
        } else if ft.is_dir() {
            walk(root, &rel_child, depth + 1, out)?;
            Side {
                kind: "dir",
                size: None,
                sha256: None,
                exec: false,
                text: None,
                target: None,
            }
        } else if ft.is_file() {
            let total: u64 = out.values().filter_map(|e| e.side.size).sum();
            anyhow::ensure!(
                total.saturating_add(meta.len()) <= MAX_BYTES,
                "the copies are too large to compare"
            );
            Side {
                kind: "file",
                size: Some(meta.len()),
                sha256: Some(sha256(&abs)?),
                exec: exec_bit(&meta),
                text: None,
                target: None,
            }
        } else {
            continue; // FIFOs, sockets, devices: never content
        };
        let secret = side.kind == "file"
            && scenery_core::skill_tree::is_secret_file_name(&name.to_string_lossy());
        out.insert(key, Entry { abs, side, secret });
    }
    Ok(())
}

fn sha256(p: &Path) -> Result<String> {
    scenery_core::skill_tree_cache::sha256_file_cached(p)
        .with_context(|| format!("reading {}", p.display()))
}

fn same(a: &Side, b: &Side) -> bool {
    a.kind == b.kind && a.sha256 == b.sha256 && a.exec == b.exec && a.target == b.target
}

#[cfg(unix)]
fn exec_bit(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o100 != 0
}

#[cfg(not(unix))]
fn exec_bit(_meta: &std::fs::Metadata) -> bool {
    false
}

/// The file's text when it is a small UTF-8 file with no NUL. Opened once,
/// without following a link or blocking on a FIFO, judged on the handle, and
/// read to at most the cap plus one byte.
fn text_of(e: &Entry) -> Option<String> {
    use std::io::Read;
    if e.side.kind != "file" || e.secret {
        return None;
    }
    let f = scenery_core::basic_check::open_regular(&e.abs)?;
    let mut bytes = Vec::new();
    f.take(TEXT_MAX + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > TEXT_MAX || bytes.contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// Is a folder only listed because it is empty on its side?
fn empty_dir(map: &BTreeMap<String, Entry>, path: &str) -> bool {
    let prefix = format!("{path}/");
    !map.keys().any(|k| k.starts_with(&prefix))
}

fn diff(
    here: &BTreeMap<String, Entry>,
    other: &BTreeMap<String, Entry>,
    home: &Path,
    budget: &mut usize,
    truncated: &mut bool,
) -> Vec<FileDiff> {
    let paths: BTreeSet<&String> = here.keys().chain(other.keys()).collect();
    let mut out = Vec::new();
    for p in paths {
        let (h, o) = (here.get(p), other.get(p));
        let status = match (h, o) {
            (Some(a), Some(b)) if same(&a.side, &b.side) => "same",
            (Some(_), Some(_)) => "changed",
            (Some(_), None) => "only_here",
            (None, Some(_)) => "only_other",
            (None, None) => continue,
        };
        let is_dir = |e: Option<&Entry>| e.is_some_and(|e| e.side.kind == "dir");
        if is_dir(h) || is_dir(o) {
            // A folder on both sides, or one with files under it, says nothing
            // its files do not.
            let lone = match (h, o) {
                (Some(_), None) => empty_dir(here, p),
                (None, Some(_)) => empty_dir(other, p),
                _ => status != "same" && !(is_dir(h) && is_dir(o)),
            };
            if !lone {
                continue;
            }
        }
        let mut f = FileDiff {
            path: p.clone(),
            status,
            binary_or_large: false,
            truncated: false,
            withheld: None,
            here: h.map(|e| mask_side(&e.side, home)),
            other: o.map(|e| mask_side(&e.side, home)),
        };
        if status != "same" {
            fill_text(&mut f, h, o, budget, truncated);
        }
        out.push(f);
    }
    out
}

fn mask_side(s: &Side, home: &Path) -> Side {
    let mut s = s.clone();
    s.target = s.target.map(|t| mask_home(home, &t));
    s
}

fn fill_text(
    f: &mut FileDiff,
    h: Option<&Entry>,
    o: Option<&Entry>,
    budget: &mut usize,
    truncated: &mut bool,
) {
    let files: Vec<&Entry> = [h, o]
        .into_iter()
        .flatten()
        .filter(|e| e.side.kind == "file")
        .collect();
    if files.is_empty() {
        return;
    }
    if files.iter().any(|e| e.secret) {
        f.binary_or_large = true;
        f.withheld = Some("secret_name");
        return;
    }
    let texts: Vec<Option<String>> = files.iter().map(|e| text_of(e)).collect();
    if texts.iter().any(Option::is_none) {
        f.binary_or_large = true;
        return;
    }
    let need: usize = texts.iter().flatten().map(String::len).sum();
    if need > *budget {
        f.truncated = true;
        *truncated = true;
        return;
    }
    *budget -= need;
    let mut it = texts.into_iter().flatten();
    if let Some(side) = f.here.as_mut().filter(|s| s.kind == "file") {
        side.text = it.next();
    }
    if let Some(side) = f.other.as_mut().filter(|s| s.kind == "file") {
        side.text = it.next();
    }
}

fn tree_of(path: &Path) -> Result<BTreeMap<String, Entry>> {
    let meta =
        std::fs::symlink_metadata(path).with_context(|| format!("reading {}", path.display()))?;
    anyhow::ensure!(meta.is_dir(), "{} is not a folder", path.display());
    let mut m = BTreeMap::new();
    walk(path, Path::new(""), 0, &mut m)?;
    Ok(m)
}

pub(crate) fn compare(env: &ChooseEnv, id: &str) -> Compared {
    let s = &env.status;
    let (presence, inv) = match load(env, id) {
        Ok(v) => v,
        Err(c) => {
            let r = &c.report.results[0];
            return refusal(
                c.report.presence.as_str(),
                id,
                r.result.clone(),
                &r.message,
                c.exit,
            );
        }
    };
    let no = |m: &str| refusal(presence, id, LocalOutcome::Refused, m, 2);
    let Some(here) = inv.items.iter().find(|i| i.id == id && i.kind == "skill") else {
        return refusal(
            presence,
            id,
            LocalOutcome::NotFound,
            "No skill with this id.",
            2,
        );
    };
    if !is_held_collision(here) {
        return no("This copy is not waiting for a choice, so there is nothing to compare.");
    }
    let canonical_root = s.home.join(".agents").join("skills");
    let same_name = |i: &&InventoryItem| i.id != id && i.kind == "skill" && i.name == here.name;
    let published: Vec<&InventoryItem> = inv
        .items
        .iter()
        .filter(same_name)
        .filter(|i| {
            i.sync.as_ref().is_some_and(|v| v.state == "synced")
                && unmask(&i.path, &s.home).parent() == Some(canonical_root.as_path())
        })
        .collect();
    let others: Vec<&InventoryItem> = if published.is_empty() {
        inv.items
            .iter()
            .filter(same_name)
            .filter(|i| is_held_collision(i))
            .collect()
    } else {
        published.clone()
    };
    if others.is_empty() {
        return no("There is no other copy of this skill to compare with.");
    }
    let failed = |e: anyhow::Error| {
        refusal(
            presence,
            id,
            LocalOutcome::Failed,
            &format!(
                "Could not compare the copies: {}",
                mask_home(&s.home, &format!("{e:#}"))
            ),
            1,
        )
    };
    let others_in: Vec<Other> = others
        .iter()
        .map(|o| Other {
            id: o.id.clone(),
            masked_path: mask_home(&s.home, &o.path),
            dir: unmask(&o.path, &s.home),
            published: !published.is_empty(),
            own: (!published.is_empty()).then(|| o.sync.as_ref().is_some_and(|v| v.own)),
        })
        .collect();
    let (against, truncated) = match compare_dirs(&s.home, &unmask(&here.path, &s.home), &others_in)
    {
        Ok(v) => v,
        Err(e) => return failed(e),
    };
    let message = if against
        .iter()
        .all(|a| a.files.iter().all(|f| f.status == "same"))
    {
        "The copies have the same files."
    } else {
        "The copies differ."
    };
    Compared {
        report: CompareReport {
            schema: 1,
            command: "sync_compare",
            presence: presence.to_string(),
            id: id.to_string(),
            result: LocalOutcome::Compared,
            message: message.to_string(),
            name: Some(here.name.clone()),
            here: Some(Copy {
                id: here.id.clone(),
                path: mask_home(&s.home, &here.path),
            }),
            against,
            truncated,
        },
        exit: 0,
    }
}

/// One other copy to compare a copy with.
pub(crate) struct Other {
    pub id: String,
    /// `~`-masked, as printed.
    pub masked_path: String,
    /// The folder on disk.
    pub dir: PathBuf,
    pub published: bool,
    pub own: Option<bool>,
}

/// Compare the folder `here` with each of `others` (the shared core of
/// `sync compare` and `local compare`): read-only, one text budget for the
/// whole report. Returns the per-copy diffs and whether any text was left out.
pub(crate) fn compare_dirs(
    home: &Path,
    here: &Path,
    others: &[Other],
) -> Result<(Vec<Against>, bool)> {
    let here_tree = tree_of(here)?;
    let (mut budget, mut truncated) = (BUDGET, false);
    let mut against = Vec::new();
    for o in others {
        let t = tree_of(&o.dir)?;
        against.push(Against {
            id: o.id.clone(),
            path: o.masked_path.clone(),
            published: o.published,
            own: o.own,
            files: diff(&here_tree, &t, home, &mut budget, &mut truncated),
        });
    }
    Ok((against, truncated))
}

pub(crate) fn render_text(c: &Compared) -> String {
    let r = &c.report;
    let mut out = format!("{}\n", r.message);
    for a in &r.against {
        out.push_str(&format!("against {} ({})\n", a.id, a.path));
        for f in a.files.iter().filter(|f| f.status != "same") {
            out.push_str(&format!("  {:<10}  {}\n", f.status, f.path));
        }
    }
    out
}

pub(crate) fn run_in(
    env: &ChooseEnv,
    id: &str,
    json: bool,
    out: &mut dyn std::io::Write,
) -> Result<i32> {
    if env.status.euid == 0 {
        if json {
            writeln!(
                out,
                r#"{{"schema": 1, "command": "sync_compare", "error": "run_as_root"}}"#
            )?;
        } else {
            eprintln!("scenery sync compare: refusing to run as root. Run it as the user whose skills these are, not with sudo.");
        }
        return Ok(2);
    }
    let c = compare(env, id);
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&c.report)?)?;
    } else {
        write!(out, "{}", render_text(&c))?;
    }
    Ok(c.exit)
}

pub(crate) fn run(id: &str, json: bool) -> Result<i32> {
    let env = crate::sync_choose::env_for_user(false)?;
    run_in(&env, id, json, &mut std::io::stdout())
}

// Windows: these tests fake the home folder through HOME, which Windows ignores (dirs reads the profile folder), so they would run against the real profile (Files plan).
#[cfg(all(test, unix))]
#[path = "sync_compare_tests.rs"]
mod tests;
