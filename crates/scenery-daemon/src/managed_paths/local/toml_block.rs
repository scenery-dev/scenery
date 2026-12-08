//! An appended, marked TOML block for a client's `config.toml` (Codex).
//!
//! Why an appended block and not a `toml_edit` rewrite: appending keeps every
//! original byte as an exact prefix (byte-exact by construction), a new
//! `[mcp_servers.<key>]` table is valid at the end of any TOML file whose
//! `mcp_servers` is a plain table or absent, and removal is one byte range.
//!
//! The block (a blank line, then):
//!
//! ```toml
//! # >>> scenery plugin supermemory@scn-o-r >>>
//! # Added by Scenery with this plugin; Scenery removes it with the plugin.
//! [mcp_servers.supermemory]
//! command = "node"
//! # <<< scenery plugin supermemory@scn-o-r <<<
//! ```
//!
//! Removal cuts the exact recorded text when it occurs once; otherwise (a
//! client rewrote the file, the user edited inside the block) it cuts each of
//! Scenery's tables by its own header span. A table that is not Scenery's is
//! never cut. The tree is always compared before anything is written.
//!
//! The caller holds the free-mode command lock; nothing here takes a lock.

use scenery_core::atomic_file::write_atomic;
use serde_json::{Map, Value};
use std::{fs, io, ops::Range, path::Path};
use toml_edit::{Document, DocumentMut, Item, Table};

const ATTEMPTS: usize = 3;
pub(crate) const ADDED_BY: &str =
    "# Added by Scenery with this plugin; Scenery removes it with the plugin.";

/// What `render` makes: the two marker lines and the TOML of Scenery's tables
/// (ends with a newline).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Block {
    pub begin: String,
    pub end: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TomlState {
    Absent,
    /// Only whitespace; the original bytes.
    Blank(Vec<u8>),
    Text(String),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TomlError {
    Symlink,
    NotUtf8,
    NotToml,
    NotAPlainTable(String),
    KeepsChanging,
    /// The edit did not hold; names the table(s) to take out by hand.
    VerifyFailed(String),
    /// The file was written but does not read back as expected; names the
    /// table(s) to check by hand.
    WrittenUnverified(String),
    Io(String),
}

impl TomlError {
    /// A plain sentence naming `label` (for example `~/.codex/config.toml`).
    pub fn message(&self, label: &str) -> String {
        match self {
            TomlError::Symlink => {
                format!("{label} is a symbolic link, so Scenery does not change it.")
            }
            TomlError::NotUtf8 => format!("{label} is not valid UTF-8."),
            TomlError::NotToml => format!(
                "{label} is not valid TOML (or it starts with a byte-order mark), so Scenery does not change it."
            ),
            TomlError::NotAPlainTable(t) => format!(
                "{label} does not allow a plain `[{t}]` table to be added (an inline table or another form holds that name)."
            ),
            TomlError::KeepsChanging => {
                format!("{label} kept changing while it was being edited.")
            }
            TomlError::VerifyFailed(t) => format!(
                "{label} did not hold the edit as expected, so Scenery left it as it is; take the `[{t}]` table out of it by hand."
            ),
            TomlError::WrittenUnverified(t) => format!(
                "{label} was changed but does not read back as expected; check the `[{t}]` table in it by hand."
            ),
            TomlError::Io(e) => format!("Could not use {label}: {e}."),
        }
    }
}

fn io_err(e: io::Error) -> TomlError {
    TomlError::Io(e.to_string())
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Appended {
    /// The exact bytes added, the lead line break included.
    pub text: String,
    pub created_file: bool,
}

/// What `remove` did, per recorded table: a table is removed (cut), absent
/// (the user already deleted it; not listed anywhere) or kept.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Removed {
    /// The recorded text was found once and cut as one range.
    pub exact: bool,
    /// Edited tables that were saved whole (through the callback) before they
    /// were cut.
    pub set_aside: usize,
    /// Tables still in the file after the call: edited and not `confirmed`, or
    /// held in a form that cannot be cut by header (an inline member, dotted
    /// keys). The caller keeps its record for them.
    pub kept: Vec<Vec<String>>,
}

// ── Rendering ─────────────────────────────────────────────────────────────────

/// The block for `plugin_key`: Scenery's tables rendered by `toml_edit` (string
/// escaping is the library's), under implicit parents so only the leaf headers
/// show.
pub(crate) fn render(plugin_key: &str, tables: &[(Vec<String>, Table)]) -> Block {
    let mut doc = DocumentMut::new();
    for (path, table) in tables {
        let Some((leaf, parents)) = path.split_last() else {
            continue;
        };
        let mut cur = doc.as_table_mut();
        for k in parents {
            if !cur.contains_key(k) {
                let mut t = Table::new();
                t.set_implicit(true);
                cur.insert(k, Item::Table(t));
            }
            cur = match cur.get_mut(k).and_then(Item::as_table_mut) {
                Some(next) => next,
                None => return empty_block(plugin_key),
            };
        }
        let mut t = table.clone();
        t.set_implicit(false);
        cur.insert(leaf, Item::Table(t));
    }
    let mut body = doc.to_string();
    if !body.ends_with('\n') {
        body.push('\n');
    }
    Block {
        begin: format!("# >>> scenery plugin {plugin_key} >>>"),
        end: format!("# <<< scenery plugin {plugin_key} <<<"),
        body,
    }
}

fn empty_block(plugin_key: &str) -> Block {
    Block {
        begin: format!("# >>> scenery plugin {plugin_key} >>>"),
        end: format!("# <<< scenery plugin {plugin_key} <<<"),
        body: String::new(),
    }
}

/// The JSON a table parses to (what `remove` compares with the recorded value).
pub(crate) fn table_json(t: &Table) -> Value {
    item_json(&Item::Table(t.clone()))
}

pub(crate) fn item_json(item: &Item) -> Value {
    match item {
        Item::None => Value::Null,
        Item::Value(v) => value_json(v),
        Item::Table(t) => Value::Object(
            t.iter()
                .map(|(k, v)| (k.to_string(), item_json(v)))
                .collect(),
        ),
        Item::ArrayOfTables(a) => Value::Array(
            a.iter()
                .map(|t| item_json(&Item::Table(t.clone())))
                .collect(),
        ),
    }
}

fn value_json(v: &toml_edit::Value) -> Value {
    use toml_edit::Value as V;
    match v {
        V::String(s) => Value::String(s.value().clone()),
        V::Integer(i) => Value::from(*i.value()),
        V::Float(f) => serde_json::Number::from_f64(*f.value())
            .map_or_else(|| Value::String(f.value().to_string()), Value::Number),
        V::Boolean(b) => Value::Bool(*b.value()),
        V::Datetime(d) => Value::String(format!("datetime:{}", d.value())),
        V::Array(a) => Value::Array(a.iter().map(value_json).collect()),
        V::InlineTable(t) => Value::Object(
            t.iter()
                .map(|(k, v)| (k.to_string(), value_json(v)))
                .collect(),
        ),
    }
}

fn tree(text: &str) -> Result<Value, TomlError> {
    let doc: DocumentMut = text.parse().map_err(|_| TomlError::NotToml)?;
    Ok(item_json(doc.as_item()))
}

// ── Reading ───────────────────────────────────────────────────────────────────

fn read_raw(path: &Path) -> Result<Option<Vec<u8>>, TomlError> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => return Err(TomlError::Symlink),
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_err(e)),
    }
    match fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_err(e)),
    }
}

fn classify(bytes: Vec<u8>) -> Result<TomlState, TomlError> {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Err(TomlError::NotToml);
    }
    let text = String::from_utf8(bytes.clone()).map_err(|_| TomlError::NotUtf8)?;
    if text.trim().is_empty() {
        return Ok(TomlState::Blank(bytes));
    }
    text.parse::<DocumentMut>()
        .map_err(|_| TomlError::NotToml)?;
    Ok(TomlState::Text(text))
}

/// Refuses a link, non-UTF-8, a BOM and text `toml_edit` rejects.
pub(crate) fn read(path: &Path) -> Result<TomlState, TomlError> {
    match read_raw(path)? {
        None => Ok(TomlState::Absent),
        Some(b) => classify(b),
    }
}

// ── Name checks ───────────────────────────────────────────────────────────────

/// Is `table` (a path) held by `text` as a header table, a dotted key or an
/// inline-table member?
pub(crate) fn taken(text: &str, table: &[String]) -> Result<bool, TomlError> {
    let doc: DocumentMut = text.parse().map_err(|_| TomlError::NotToml)?;
    let mut cur: &dyn toml_edit::TableLike = doc.as_table();
    for (i, k) in table.iter().enumerate() {
        let Some(item) = cur.get(k) else {
            return Ok(false);
        };
        if i + 1 == table.len() {
            return Ok(true);
        }
        let Some(next) = item.as_table_like() else {
            return Ok(false);
        };
        cur = next;
    }
    Ok(false)
}

fn dotted(path: &[String]) -> String {
    path.join(".")
}

/// `old` plus each `(path, value)`; `Err(name)` when a parent is not an
/// object or the leaf is already there.
fn plus_tables(old: &Value, add: &[(&[String], Value)]) -> Result<Value, String> {
    let mut out = old.clone();
    for (path, value) in add {
        let Some((leaf, parents)) = path.split_last() else {
            continue;
        };
        let mut cur = out.as_object_mut().ok_or_else(|| dotted(path))?;
        for k in parents {
            let e = cur
                .entry(k.clone())
                .or_insert_with(|| Value::Object(Map::new()));
            cur = e.as_object_mut().ok_or_else(|| dotted(path))?;
        }
        if cur.contains_key(leaf) {
            return Err(dotted(path));
        }
        cur.insert(leaf.clone(), value.clone());
    }
    Ok(out)
}

/// The line ending of the file's first line.
fn eol_of(text: &str) -> &'static str {
    match text.find('\n') {
        Some(i) if i > 0 && text.as_bytes()[i - 1] == b'\r' => "\r\n",
        _ => "\n",
    }
}

fn lead_for(text: &str, eol: &str) -> String {
    if text.is_empty() || text.ends_with('\n') {
        eol.to_string()
    } else {
        format!("{eol}{eol}")
    }
}

/// `parse(text + block) == parse(text) + tables`, or `NotAPlainTable`. Only
/// the headers matter for the structure, so empty tables are tried.
pub(crate) fn can_append(text: &str, tables: &[Vec<String>]) -> Result<(), TomlError> {
    let old = tree(text)?;
    let first = tables.first().map(|t| dotted(t)).unwrap_or_default();
    let eol = eol_of(text);
    let mut probe = format!("{text}{}", lead_for(text, eol));
    for t in tables {
        let key: Vec<String> = t
            .iter()
            .map(|k| toml_edit::Key::new(k).to_string())
            .collect();
        probe.push_str(&format!("[{}]{eol}", key.join(".")));
    }
    let add: Vec<(&[String], Value)> = tables
        .iter()
        .map(|t| (t.as_slice(), Value::Object(Map::new())))
        .collect();
    let expected = plus_tables(&old, &add).map_err(TomlError::NotAPlainTable)?;
    let got = tree(&probe).map_err(|_| TomlError::NotAPlainTable(first.clone()))?;
    if got != expected {
        return Err(TomlError::NotAPlainTable(first));
    }
    Ok(())
}

// ── Append ────────────────────────────────────────────────────────────────────

fn block_text(block: &Block, eol: &str, lead: &str) -> String {
    let body = if eol == "\n" {
        block.body.clone()
    } else {
        block.body.replace("\r\n", "\n").replace('\n', eol)
    };
    let body = if body.ends_with(eol) {
        body
    } else {
        format!("{body}{eol}")
    };
    format!(
        "{lead}{}{eol}{ADDED_BY}{eol}{body}{}{eol}",
        block.begin, block.end
    )
}

/// The exact bytes `append` would add to a file in `state` (what a caller
/// records before it writes).
pub(crate) fn preview(state: &TomlState, block: &Block) -> String {
    match state {
        TomlState::Absent => block_text(block, "\n", ""),
        TomlState::Blank(b) => {
            let eol = eol_of(&String::from_utf8_lossy(b));
            block_text(block, eol, "")
        }
        TomlState::Text(t) => {
            let eol = eol_of(t);
            block_text(block, eol, &lead_for(t, eol))
        }
    }
}

pub(crate) fn append(
    path: &Path,
    block: &Block,
    tables: &[Vec<String>],
    create: bool,
) -> Result<Appended, TomlError> {
    append_with(path, block, tables, create, &|_| {})
}

/// [`append`] plus a hook that runs after each read (a test seam).
pub(super) fn append_with(
    path: &Path,
    block: &Block,
    tables: &[Vec<String>],
    create: bool,
    hook: &dyn Fn(&Path),
) -> Result<Appended, TomlError> {
    let body_tree = tree(&block.body)?;
    for _ in 0..ATTEMPTS {
        let raw = read_raw(path)?;
        let state = match raw.clone() {
            None => TomlState::Absent,
            Some(b) => classify(b)?,
        };
        hook(path);
        let (old_text, old_tree, eol, lead, created_file, mode) = match &state {
            TomlState::Absent => {
                if !create {
                    return Err(TomlError::Io("not found".into()));
                }
                (
                    String::new(),
                    Value::Object(Map::new()),
                    "\n",
                    String::new(),
                    true,
                    Some(0o600),
                )
            }
            TomlState::Blank(b) => {
                let s = String::from_utf8_lossy(b).into_owned();
                let eol = eol_of(&s);
                (
                    String::new(),
                    Value::Object(Map::new()),
                    eol,
                    String::new(),
                    false,
                    None,
                )
            }
            TomlState::Text(t) => {
                let eol = eol_of(t);
                (t.clone(), tree(t)?, eol, lead_for(t, eol), false, None)
            }
        };
        let added = block_text(block, eol, &lead);
        let new_text = format!("{old_text}{added}");
        // The tree must be the old one plus exactly Scenery's tables.
        let adds: Vec<(&[String], Value)> = tables
            .iter()
            .map(|t| {
                let mut v = &body_tree;
                for k in t {
                    v = v.get(k).unwrap_or(&Value::Null);
                }
                (t.as_slice(), v.clone())
            })
            .collect();
        let first = tables.first().map(|t| dotted(t)).unwrap_or_default();
        let expected = plus_tables(&old_tree, &adds).map_err(TomlError::NotAPlainTable)?;
        match tree(&new_text) {
            Ok(got) if got == expected => {}
            _ => return Err(TomlError::NotAPlainTable(first)),
        }
        // Changed since the read? Start over.
        if read_raw(path)? != raw {
            continue;
        }
        write_atomic(path, new_text.as_bytes(), mode).map_err(io_err)?;
        match read_raw(path)? {
            Some(b) if b == new_text.as_bytes() => {}
            _ => {
                let first = tables.first().map(|t| dotted(t)).unwrap_or_default();
                return Err(TomlError::WrittenUnverified(first));
            }
        }
        return Ok(Appended {
            text: added,
            created_file,
        });
    }
    Err(TomlError::KeepsChanging)
}

// ── Remove ────────────────────────────────────────────────────────────────────

struct Header {
    start: usize,
    path: Vec<String>,
}

/// Every `[table]` header of the text, in file order.
fn headers(text: &str) -> Result<Vec<Header>, TomlError> {
    let doc = Document::parse(text).map_err(|_| TomlError::NotToml)?;
    fn walk(path: &mut Vec<String>, t: &Table, out: &mut Vec<Header>) {
        for (k, item) in t.iter() {
            path.push(k.to_string());
            match item {
                Item::Table(tt) => {
                    if !tt.is_implicit() && !tt.is_dotted() {
                        if let Some(s) = tt.span() {
                            out.push(Header {
                                start: s.start,
                                path: path.clone(),
                            });
                        }
                    }
                    walk(path, tt, out);
                }
                Item::ArrayOfTables(a) => {
                    for tt in a.iter() {
                        if let Some(s) = tt.span() {
                            out.push(Header {
                                start: s.start,
                                path: path.clone(),
                            });
                        }
                    }
                }
                _ => {}
            }
            path.pop();
        }
    }
    let mut out = Vec::new();
    walk(&mut Vec::new(), doc.as_table(), &mut out);
    out.sort_by_key(|h| h.start);
    Ok(out)
}

fn line_start(text: &str, pos: usize) -> usize {
    text[..pos].rfind('\n').map_or(0, |i| i + 1)
}

/// The lines of `text[range]` as `(start, end)` byte spans, newline included.
fn lines_in(text: &str, range: Range<usize>) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut s = range.start;
    while s < range.end {
        let e = text[s..range.end]
            .find('\n')
            .map_or(range.end, |i| s + i + 1);
        out.push((s, e));
        s = e;
    }
    out
}

/// Where one of Scenery's tables sits: the whole range to cut (markers beside
/// it included) and the table's own range (what is set aside).
struct Cut {
    cut: Range<usize>,
    own: Range<usize>,
}

fn find_cut(text: &str, table: &[String], markers: &[String]) -> Result<Option<Cut>, TomlError> {
    let hs = headers(text)?;
    let Some(h) = hs.iter().position(|h| h.path == table) else {
        return Ok(None);
    };
    let start = line_start(text, hs[h].start);
    let end = hs[h + 1..]
        .iter()
        .find(|n| !n.path.starts_with(table))
        .map_or(text.len(), |n| line_start(text, n.start));
    // Trailing: only THIS plugin's own begin and end lines are ours; the
    // shared "Added by" line and another plugin's begin line belong to the
    // next header.
    let is_marker = |l: &str| markers.iter().any(|m| m == l.trim());
    let is_lead_marker = |l: &str| is_marker(l) || l.trim() == ADDED_BY;
    let is_comment = |l: &str| l.trim_start().starts_with('#');
    // Comment lines right above the next header belong to it, unless they are
    // Scenery's own markers.
    let mut cut_end = end;
    for &(s, e) in lines_in(text, start..end).iter().rev() {
        let l = &text[s..e];
        if is_comment(l) && !is_marker(l) {
            cut_end = s;
        } else {
            break;
        }
    }
    // The table itself stops before its trailing marker and blank lines.
    let mut own_end = cut_end;
    for &(s, e) in lines_in(text, start..cut_end).iter().rev() {
        let l = &text[s..e];
        if is_marker(l) || l.trim().is_empty() {
            own_end = s;
        } else {
            break;
        }
    }
    // Scenery's marker lines right above the header go with the cut.
    let mut cut_start = start;
    for &(s, e) in lines_in(text, 0..start).iter().rev() {
        if is_lead_marker(&text[s..e]) {
            cut_start = s;
        } else {
            break;
        }
    }
    Ok(Some(Cut {
        cut: cut_start..cut_end,
        own: start..own_end,
    }))
}

/// Removes `path` and prunes empty objects it leaves above it.
fn remove_path(v: &mut Value, path: &[String]) {
    fn go(v: &mut Value, path: &[String]) {
        let Some((first, rest)) = path.split_first() else {
            return;
        };
        let Some(m) = v.as_object_mut() else {
            return;
        };
        if rest.is_empty() {
            m.remove(first);
        } else if let Some(child) = m.get_mut(first) {
            go(child, rest);
        }
    }
    go(v, path);
}

/// Drops empty objects on the way to each path (an implicit parent is not a
/// difference).
fn prune(v: &mut Value, paths: &[&[String]]) {
    fn go(v: &mut Value, path: &[String]) {
        let Some((first, rest)) = path.split_first() else {
            return;
        };
        let Some(m) = v.as_object_mut() else {
            return;
        };
        if rest.is_empty() {
            return;
        }
        let empty = m.get_mut(first).is_some_and(|c| {
            go(c, rest);
            c.as_object().is_some_and(Map::is_empty)
        });
        if empty {
            m.remove(first);
        }
    }
    for p in paths {
        go(v, p);
    }
}

fn same_minus(old: &Value, new: &Value, cut: &[&[String]]) -> bool {
    let mut expected = old.clone();
    for p in cut {
        remove_path(&mut expected, p);
    }
    let mut got = new.clone();
    prune(&mut expected, cut);
    prune(&mut got, cut);
    expected == got
}

pub(crate) fn remove(
    path: &Path,
    text: &str,
    tables: &[(Vec<String>, Value)],
    confirmed: bool,
    set_aside: &mut dyn FnMut(&str, &str) -> anyhow::Result<()>,
) -> Result<Removed, TomlError> {
    remove_with(path, text, tables, confirmed, set_aside, &|_| {})
}

/// [`remove`] plus a hook that runs after each read (a test seam).
pub(super) fn remove_with(
    path: &Path,
    text: &str,
    tables: &[(Vec<String>, Value)],
    confirmed: bool,
    set_aside: &mut dyn FnMut(&str, &str) -> anyhow::Result<()>,
    hook: &dyn Fn(&Path),
) -> Result<Removed, TomlError> {
    // This plugin's own begin and end lines, from the text Scenery recorded.
    let markers: Vec<String> = text
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| {
            l.starts_with("# >>> scenery plugin ") || l.starts_with("# <<< scenery plugin ")
        })
        .collect();
    for _ in 0..ATTEMPTS {
        let raw = read_raw(path)?;
        let current = match raw.clone() {
            None => return Ok(Removed::default()),
            Some(b) => classify(b)?,
        };
        hook(path);
        let TomlState::Text(cur) = current else {
            return Ok(Removed::default());
        };
        let old_tree = tree(&cur)?;
        let all: Vec<&[String]> = tables.iter().map(|(p, _)| p.as_slice()).collect();
        // The tables being cut, for a message that names them.
        let names = |paths: &[&[String]]| {
            paths
                .iter()
                .map(|p| dotted(p))
                .collect::<Vec<_>>()
                .join("`, `")
        };
        let mut exact = false;
        let mut new_text = None;
        let mut cut_names = names(&all);
        // Copies to save, made only for the attempt that is written.
        let mut pending: Vec<(String, String)> = Vec::new();
        // (1) The recorded text, once.
        if !text.is_empty() && cur.matches(text).count() == 1 {
            let at = cur.find(text).unwrap_or(0);
            let cand = format!("{}{}", &cur[..at], &cur[at + text.len()..]);
            if tree(&cand).is_ok_and(|t| same_minus(&old_tree, &t, &all)) {
                new_text = Some(cand);
                exact = true;
            }
        }
        // (2) Each table by its own span.
        if new_text.is_none() {
            let mut work = cur.clone();
            let mut cut_paths: Vec<&[String]> = Vec::new();
            for (p, recorded) in tables {
                let Some(c) = find_cut(&work, p, &markers)? else {
                    continue;
                };
                let now = tree(&work)?;
                let mut v = &now;
                for k in p {
                    v = v.get(k).unwrap_or(&Value::Null);
                }
                if v != recorded {
                    if !confirmed {
                        continue;
                    }
                    pending.push((dotted(p), work[c.own.clone()].to_string()));
                }
                work.replace_range(c.cut, "");
                cut_paths.push(p.as_slice());
            }
            if !cut_paths.is_empty() {
                // (3) The tree is the old one minus the cut tables.
                if !tree(&work).is_ok_and(|t| same_minus(&old_tree, &t, &cut_paths)) {
                    return Err(TomlError::VerifyFailed(names(&cut_paths)));
                }
                cut_names = names(&cut_paths);
                new_text = Some(work);
            }
        }
        let final_text = new_text.clone().unwrap_or_else(|| cur.clone());
        let mut kept = Vec::new();
        for (p, _) in tables {
            if taken(&final_text, p)? {
                kept.push(p.clone());
            }
        }
        let Some(new_text) = new_text else {
            return Ok(Removed {
                exact: false,
                set_aside: 0,
                kept,
            });
        };
        // Changed since the read? Start over.
        if read_raw(path)? != raw {
            continue;
        }
        // Saved just before the atomic write, so only the attempt that is
        // written saves anything. If the write then fails the copy stays and a
        // later retry saves another numbered copy; that is accepted.
        for (t, body) in &pending {
            set_aside(t, body).map_err(|e| TomlError::Io(e.to_string()))?;
        }
        write_atomic(path, new_text.as_bytes(), None).map_err(io_err)?;
        match read_raw(path)? {
            Some(b) if b == new_text.as_bytes() => {}
            _ => return Err(TomlError::WrittenUnverified(cut_names)),
        }
        return Ok(Removed {
            exact,
            set_aside: pending.len(),
            kept,
        });
    }
    Err(TomlError::KeepsChanging)
}

/// After a removal: a file Scenery created is deleted when only whitespace is
/// left; a blank file the user had is written back as it was. `Ok(true)` when
/// either happened. A file with anything else in it is left alone.
pub(crate) fn tidy(
    path: &Path,
    created_file: bool,
    blank: Option<&[u8]>,
) -> Result<bool, TomlError> {
    let Some(raw) = read_raw(path)? else {
        return Ok(false);
    };
    if !String::from_utf8_lossy(&raw).trim().is_empty() {
        return Ok(false);
    }
    if created_file {
        fs::remove_file(path).map_err(io_err)?;
        return Ok(true);
    }
    if let Some(b) = blank {
        if raw != b {
            write_atomic(path, b, None).map_err(io_err)?;
            return Ok(true);
        }
    }
    Ok(false)
}
