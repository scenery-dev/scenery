//! Byte-exact JSON member editing for client config files (for example
//! `~/.claude/settings.json`).
//!
//! Only the bytes of the edited member (and its separating comma) change: key
//! order, whitespace, number spellings, escapes, CRLF and the presence or
//! absence of a trailing newline stay as the user wrote them. A small scanner
//! finds byte spans; the edited text is parsed and must equal the original
//! parse with only that member changed before anything is written.
//!
//! Refused, nothing written: a symlink (never followed), non-UTF-8, a BOM,
//! comments or anything `serde_json` rejects, a non-object on the path, a key
//! repeated on the path.
//!
//! The caller holds the free-mode command lock; [`edit_file`] takes no lock
//! and creates no lock file.

use scenery_core::atomic_file::write_atomic;
use serde_json::{Map, Value};
use std::{fs, io, path::Path};

const ATTEMPTS: usize = 3;

// ── Byte-span scanner ─────────────────────────────────────────────────────────

const MAX_DEPTH: usize = 128;

pub(super) struct Member {
    pub(super) key: String,
    pub(super) key_start: usize,
    pub(super) val_start: usize,
    pub(super) val_end: usize,
}

pub(super) struct Obj {
    pub(super) open: usize,
    pub(super) members: Vec<Member>,
}

/// An array: the `(start, end)` byte span of each element.
pub(super) struct Arr {
    pub(super) elems: Vec<(usize, usize)>,
}

/// The scanner could not read the text safely; the caller names the file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ScanFail;

impl ScanFail {
    pub(super) fn message(self, label: &str) -> String {
        scan_fail(label)
    }
}

/// The sentence for a file the scanner could not read, naming `label`.
pub(super) fn scan_fail(label: &str) -> String {
    format!("{label} could not be read safely for a byte-exact edit.")
}

pub(super) fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\r' | b'\n') {
        i += 1;
    }
    i
}

/// `i` is at the opening quote; returns the index after the closing quote.
fn scan_string(b: &[u8], mut i: usize) -> Result<usize, ScanFail> {
    i += 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'"' => return Ok(i + 1),
            _ => i += 1,
        }
    }
    Err(ScanFail)
}

/// End index of the value starting at `i`.
fn skip_value(b: &[u8], i: usize, depth: usize) -> Result<usize, ScanFail> {
    if depth > MAX_DEPTH || i >= b.len() {
        return Err(ScanFail);
    }
    match b[i] {
        b'"' => scan_string(b, i),
        b'{' => {
            let (_, close) = scan_object(b, i, depth + 1)?;
            Ok(close + 1)
        }
        b'[' => {
            let (_, close) = scan_array(b, i, depth + 1)?;
            Ok(close + 1)
        }
        _ => {
            let mut j = i;
            while j < b.len() && !matches!(b[j], b',' | b']' | b'}' | b' ' | b'\t' | b'\r' | b'\n')
            {
                j += 1;
            }
            if j == i {
                Err(ScanFail)
            } else {
                Ok(j)
            }
        }
    }
}

/// Elements of the array whose `[` is at `open`, and the index of its `]`.
pub(super) fn scan_array(b: &[u8], open: usize, depth: usize) -> Result<(Arr, usize), ScanFail> {
    let mut elems = Vec::new();
    let mut i = skip_ws(b, open + 1);
    if b.get(i) == Some(&b']') {
        return Ok((Arr { elems }, i));
    }
    loop {
        let end = skip_value(b, i, depth)?;
        elems.push((i, end));
        i = skip_ws(b, end);
        match b.get(i) {
            Some(b',') => i = skip_ws(b, i + 1),
            Some(b']') => return Ok((Arr { elems }, i)),
            _ => return Err(ScanFail),
        }
    }
}

/// Members of the object whose `{` is at `open`, and the index of its `}`.
pub(super) fn scan_object(b: &[u8], open: usize, depth: usize) -> Result<(Obj, usize), ScanFail> {
    let mut members = Vec::new();
    let mut i = skip_ws(b, open + 1);
    if b.get(i) == Some(&b'}') {
        return Ok((Obj { open, members }, i));
    }
    loop {
        if b.get(i) != Some(&b'"') {
            return Err(ScanFail);
        }
        let key_start = i;
        let key_end = scan_string(b, i)?;
        let raw = std::str::from_utf8(&b[key_start..key_end]).map_err(|_| ScanFail)?;
        let key: String = serde_json::from_str(raw).map_err(|_| ScanFail)?;
        i = skip_ws(b, key_end);
        if b.get(i) != Some(&b':') {
            return Err(ScanFail);
        }
        let val_start = skip_ws(b, i + 1);
        let val_end = skip_value(b, val_start, depth)?;
        members.push(Member {
            key,
            key_start,
            val_start,
            val_end,
        });
        i = skip_ws(b, val_end);
        match b.get(i) {
            Some(b',') => i = skip_ws(b, i + 1),
            Some(b'}') => return Ok((Obj { open, members }, i)),
            _ => return Err(ScanFail),
        }
    }
}

// ── Editor ────────────────────────────────────────────────────────────────────

// `Append`, `RemoveElement` and `elements_at` are used by the config engine
// (Task 3 of part 3); until then only the tests build them.
#[allow(dead_code)]
pub(crate) enum MemberEdit<'a> {
    /// Creates missing parent objects; `Err(Exists)` when the leaf exists.
    Insert {
        path: &'a [&'a str],
        value: &'a Value,
    },
    /// The leaf must exist (`Err(Missing)`).
    Replace {
        path: &'a [&'a str],
        value: &'a Value,
    },
    /// `Ok(changed: false)` when absent; then removes up to
    /// `drop_empty_parents` parents left as `{}`.
    Remove {
        path: &'a [&'a str],
        drop_empty_parents: usize,
    },
    /// The array at `path` must exist. Appends `value` as its last element.
    Append {
        path: &'a [&'a str],
        value: &'a Value,
    },
    /// Removes the LAST element of the array at `path` equal to `value`
    /// (parsed compare); `Ok(changed: false)` when none is equal or the
    /// array is absent.
    RemoveElement {
        path: &'a [&'a str],
        value: &'a Value,
    },
}

impl MemberEdit<'_> {
    fn path(&self) -> &[&str] {
        match self {
            MemberEdit::Insert { path, .. }
            | MemberEdit::Replace { path, .. }
            | MemberEdit::Remove { path, .. }
            | MemberEdit::Append { path, .. }
            | MemberEdit::RemoveElement { path, .. } => path,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct EditOutcome {
    pub changed: bool,
    pub created_file: bool,
    pub created_parents: usize,
    /// The file now parses to `{}`.
    pub file_now_empty: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum EditError {
    Symlink,
    NotUtf8,
    NotJson,
    NotAnObject(String),
    NotAnArray(String),
    Duplicate(String),
    Exists(String),
    Missing(String),
    KeepsChanging,
    VerifyFailed,
    Io(String),
}

impl EditError {
    /// A plain sentence naming `label` (for example `~/.claude/settings.json`).
    pub fn message(&self, label: &str) -> String {
        match self {
            EditError::Symlink => {
                format!("{label} is a symbolic link, so Scenery does not change it.")
            }
            EditError::NotUtf8 => format!("{label} is not valid UTF-8."),
            EditError::NotJson => format!(
                "{label} is not plain JSON (a comment, a byte-order mark or a syntax error)."
            ),
            EditError::NotAnObject(k) if k.is_empty() => {
                format!("{label} does not hold a JSON object at the top level.")
            }
            EditError::NotAnObject(k) => format!("{label}: `{k}` is not an object."),
            EditError::NotAnArray(k) => format!("{label}: `{k}` is not an array."),
            EditError::Duplicate(k) => format!("{label} repeats the key `{k}`."),
            EditError::Exists(k) => format!("{label} already has `{k}`."),
            EditError::Missing(k) => format!("{label} has no `{k}`."),
            EditError::KeepsChanging => {
                format!("{label} kept changing while it was being edited.")
            }
            EditError::VerifyFailed => {
                format!("{label} did not hold the edit after it was written.")
            }
            EditError::Io(e) => format!("Could not use {label}: {e}."),
        }
    }
}

fn io_err(e: io::Error) -> EditError {
    EditError::Io(e.to_string())
}

/// The objects along `path`: `objs[i]` holds `path[i]`. The walk stops at the
/// first missing member, so `objs.len() - 1` is the level of the first missing
/// element, or of the leaf when `leaf` is `Some(member index in the last obj)`.
struct Walk {
    objs: Vec<Obj>,
    leaf: Option<usize>,
}

fn walk(text: &str, path: &[&str]) -> Result<Walk, EditError> {
    let b = text.as_bytes();
    let start = skip_ws(b, 0);
    if b.get(start) != Some(&b'{') {
        return Err(EditError::NotAnObject(String::new()));
    }
    let (root, _) = scan_object(b, start, 1).map_err(|_| EditError::NotJson)?;
    let mut objs = vec![root];
    for (i, key) in path.iter().enumerate() {
        let obj = &objs[i];
        let mut hits = obj
            .members
            .iter()
            .enumerate()
            .filter(|(_, m)| m.key == *key);
        let first = hits.next().map(|(j, _)| j);
        if hits.next().is_some() {
            return Err(EditError::Duplicate((*key).to_string()));
        }
        let Some(j) = first else {
            return Ok(Walk { objs, leaf: None });
        };
        if i + 1 == path.len() {
            return Ok(Walk {
                objs,
                leaf: Some(j),
            });
        }
        let m = &obj.members[j];
        if b.get(m.val_start) != Some(&b'{') {
            return Err(EditError::NotAnObject((*key).to_string()));
        }
        let (next, _) = scan_object(b, m.val_start, i + 2).map_err(|_| EditError::NotJson)?;
        objs.push(next);
    }
    Err(EditError::NotJson) // empty path
}

fn nest(path: &[&str], value: &Value) -> Value {
    match path.split_first() {
        None => value.clone(),
        Some((k, rest)) => {
            let mut m = Map::new();
            m.insert((*k).to_string(), nest(rest, value));
            Value::Object(m)
        }
    }
}

fn json_str(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "null".into())
}

/// Insert `"key": json` as the first member of `obj`.
fn insert_first(text: &str, obj: &Obj, key: &str, json: &str) -> String {
    let q = json_str(&Value::String(key.to_string()));
    let at = obj.open + 1;
    let piece = match obj.members.first() {
        None => format!("{q}:{json}"),
        Some(first) => {
            let ws = &text[at..first.key_start];
            if ws.contains('\n') {
                format!("{ws}{q}: {json},")
            } else {
                format!("{q}:{json},")
            }
        }
    };
    format!("{}{piece}{}", &text[..at], &text[at..])
}

/// Remove member `i` of `obj` with its separating comma. When the whitespace
/// before it equals the whitespace after its comma
/// (and holds a newline), that whitespace goes too, which undoes
/// [`insert_first`] exactly.
fn remove_at(text: &str, obj: &Obj, i: usize) -> String {
    let m = &obj.members[i];
    let b = text.as_bytes();
    let after = skip_ws(b, m.val_end);
    let (from, to) = if b.get(after) == Some(&b',') {
        let next = &obj.members[i + 1];
        // Whitespace in front of this member: after the object's `{` or after
        // the previous member's comma.
        let ws_from = if i == 0 {
            obj.open + 1
        } else {
            skip_ws(b, obj.members[i - 1].val_end) + 1
        };
        let ws_a = &text[ws_from..m.key_start];
        let ws_b = &text[after + 1..next.key_start];
        if ws_a.contains('\n') && ws_a == ws_b {
            (m.key_start, next.key_start)
        } else {
            (m.key_start, after + 1)
        }
    } else if i > 0 {
        (obj.members[i - 1].val_end, m.val_end)
    } else {
        (m.key_start, m.val_end)
    };
    format!("{}{}", &text[..from], &text[to..])
}

fn parse(text: &str) -> Result<Value, EditError> {
    let v: Value = serde_json::from_str(text).map_err(|_| EditError::NotJson)?;
    if v.is_object() {
        Ok(v)
    } else {
        Err(EditError::NotAnObject(String::new()))
    }
}

/// What the edit should do to the parsed tree (the check text is compared to).
fn apply_to_value(root: &mut Value, edit: &MemberEdit) {
    fn parent_mut<'v>(
        root: &'v mut Value,
        path: &[&str],
        create: bool,
    ) -> Option<&'v mut Map<String, Value>> {
        let mut cur = root.as_object_mut()?;
        for k in path {
            if create && !cur.contains_key(*k) {
                cur.insert((*k).to_string(), Value::Object(Map::new()));
            }
            cur = cur.get_mut(*k)?.as_object_mut()?;
        }
        Some(cur)
    }
    fn array_mut<'v>(root: &'v mut Value, path: &[&str]) -> Option<&'v mut Vec<Value>> {
        let (leaf, parents) = path.split_last()?;
        parent_mut(root, parents, false)?
            .get_mut(*leaf)?
            .as_array_mut()
    }
    match edit {
        MemberEdit::Insert { path, value } | MemberEdit::Replace { path, value } => {
            if let Some((leaf, parents)) = path.split_last() {
                if let Some(m) = parent_mut(root, parents, true) {
                    m.insert((*leaf).to_string(), (*value).clone());
                }
            }
        }
        MemberEdit::Append { path, value } => {
            if let Some(a) = array_mut(root, path) {
                a.push((*value).clone());
            }
        }
        MemberEdit::RemoveElement { path, value } => {
            if let Some(a) = array_mut(root, path) {
                if let Some(i) = a.iter().rposition(|e| e == *value) {
                    a.remove(i);
                }
            }
        }
        MemberEdit::Remove {
            path,
            drop_empty_parents,
        } => {
            if let Some((leaf, parents)) = path.split_last() {
                if let Some(m) = parent_mut(root, parents, false) {
                    m.remove(*leaf);
                }
                for n in 0..*drop_empty_parents {
                    let Some(cut) = parents.len().checked_sub(n + 1) else {
                        break;
                    };
                    let (name, above) = (parents[cut], &parents[..cut]);
                    let Some(up) = parent_mut(root, above, false) else {
                        break;
                    };
                    if up
                        .get(name)
                        .and_then(Value::as_object)
                        .is_some_and(Map::is_empty)
                    {
                        up.remove(name);
                    } else {
                        break;
                    }
                }
            }
        }
    }
}

fn outcome(changed: bool, created_parents: usize, new_text: &str) -> EditOutcome {
    EditOutcome {
        changed,
        created_file: false,
        created_parents,
        file_now_empty: serde_json::from_str::<Value>(new_text)
            .ok()
            .and_then(|v| v.as_object().map(Map::is_empty))
            .unwrap_or(false),
    }
}

/// Pure: the edited text and what changed.
pub(crate) fn edit_text(text: &str, edit: &MemberEdit) -> Result<(String, EditOutcome), EditError> {
    let original = parse(text)?;
    let path = edit.path();
    let Some(last) = path.len().checked_sub(1) else {
        return Err(EditError::NotJson);
    };
    let w = walk(text, path)?;
    let level = w.objs.len() - 1;
    let mut created_parents = 0;
    let new_text = match edit {
        MemberEdit::Insert { value, .. } => {
            if w.leaf.is_some() {
                return Err(EditError::Exists(path[last].to_string()));
            }
            created_parents = last - level;
            let json = json_str(&nest(&path[level + 1..], value));
            insert_first(text, &w.objs[level], path[level], &json)
        }
        MemberEdit::Replace { value, .. } => {
            let Some(j) = w.leaf else {
                return Err(EditError::Missing(path[level].to_string()));
            };
            let m = &w.objs[level].members[j];
            format!(
                "{}{}{}",
                &text[..m.val_start],
                json_str(value),
                &text[m.val_end..]
            )
        }
        MemberEdit::Append { value, .. } => {
            let Some(j) = w.leaf else {
                return Err(EditError::Missing(path[last].to_string()));
            };
            let open = w.objs[level].members[j].val_start;
            if text.as_bytes().get(open) != Some(&b'[') {
                return Err(EditError::NotAnArray(path[last].to_string()));
            }
            let (arr, _) =
                scan_array(text.as_bytes(), open, level + 2).map_err(|_| EditError::NotJson)?;
            let json = json_str(value);
            match arr.elems.last() {
                // After `[`, so what sat inside an empty array stays put.
                None => format!("{}{json}{}", &text[..=open], &text[open + 1..]),
                Some(&(start, end)) => {
                    let ws_from = match arr.elems.len() {
                        1 => open + 1,
                        n => skip_ws(text.as_bytes(), arr.elems[n - 2].1) + 1,
                    };
                    let ws = &text[ws_from..start];
                    format!("{},{ws}{json}{}", &text[..end], &text[end..])
                }
            }
        }
        MemberEdit::RemoveElement { value, .. } => {
            let Some(j) = w.leaf else {
                return Ok((text.to_string(), outcome(false, 0, text)));
            };
            let open = w.objs[level].members[j].val_start;
            if text.as_bytes().get(open) != Some(&b'[') {
                return Err(EditError::NotAnArray(path[last].to_string()));
            }
            let (arr, _) =
                scan_array(text.as_bytes(), open, level + 2).map_err(|_| EditError::NotJson)?;
            let parsed: Vec<Value> = {
                let mut cur = original.clone();
                for k in path {
                    cur = cur.get(*k).cloned().unwrap_or(Value::Null);
                }
                cur.as_array().cloned().unwrap_or_default()
            };
            let Some(i) = parsed.iter().rposition(|e| e == *value) else {
                return Ok((text.to_string(), outcome(false, 0, text)));
            };
            if parsed.len() != arr.elems.len() {
                return Err(EditError::VerifyFailed);
            }
            let (start, end) = arr.elems[i];
            let (from, to) = if i + 1 < arr.elems.len() {
                (start, arr.elems[i + 1].0)
            } else if i > 0 {
                (arr.elems[i - 1].1, end)
            } else {
                (start, end)
            };
            format!("{}{}", &text[..from], &text[to..])
        }
        MemberEdit::Remove {
            drop_empty_parents, ..
        } => {
            let Some(j) = w.leaf else {
                return Ok((text.to_string(), outcome(false, 0, text)));
            };
            let mut out = remove_at(text, &w.objs[level], j);
            for n in 0..*drop_empty_parents {
                let Some(cut) = last.checked_sub(n + 1) else {
                    break;
                };
                // The parent is the member `path[cut]`; look at it afresh.
                let w2 = walk(&out, &path[..=cut])?;
                let Some(pj) = w2.leaf else { break };
                let holder = &w2.objs[w2.objs.len() - 1];
                let pm = &holder.members[pj];
                let (inner, _) = scan_object(out.as_bytes(), pm.val_start, cut + 2)
                    .map_err(|_| EditError::NotJson)?;
                if !inner.members.is_empty() {
                    break;
                }
                out = remove_at(&out, holder, pj);
            }
            out
        }
    };
    let mut expected = original.clone();
    apply_to_value(&mut expected, edit);
    let got = parse(&new_text).map_err(|_| EditError::VerifyFailed)?;
    if got != expected {
        return Err(EditError::VerifyFailed);
    }
    let changed = new_text != text;
    Ok((
        new_text.clone(),
        outcome(changed, created_parents, &new_text),
    ))
}

/// `Ok(true)` when the path holds a symlink-free regular entry or nothing.
fn exists_no_link(path: &Path) -> Result<bool, EditError> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => Err(EditError::Symlink),
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_err(e)),
    }
}

fn read_text(path: &Path) -> Result<Option<(Vec<u8>, String)>, EditError> {
    if !exists_no_link(path)? {
        return Ok(None);
    }
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_err(e)),
    };
    let text = String::from_utf8(bytes.clone()).map_err(|_| EditError::NotUtf8)?;
    Ok(Some((bytes, text)))
}

/// Read, edit, write atomically. `create` makes an absent (or blank) file.
/// `hook` runs after each read (tests change the file there).
pub(crate) fn edit_file(
    path: &Path,
    edit: &MemberEdit,
    create: bool,
    hook: &dyn Fn(&Path),
) -> Result<EditOutcome, EditError> {
    edit_file_with(path, edit, create, hook, &|_| {})
}

/// [`edit_file`] plus a hook that runs right after the write (a test seam).
pub(super) fn edit_file_with(
    path: &Path,
    edit: &MemberEdit,
    create: bool,
    pre_write_hook: &dyn Fn(&Path),
    post_write_hook: &dyn Fn(&Path),
) -> Result<EditOutcome, EditError> {
    for _ in 0..ATTEMPTS {
        let current = read_text(path)?;
        pre_write_hook(path);
        let snapshot: Option<Vec<u8>> = current.as_ref().map(|(b, _)| b.clone());
        let blank = current.as_ref().map_or(true, |(_, t)| t.trim().is_empty());
        let (new_bytes, out, mode) = if blank {
            // Nothing to remove from an absent or blank file, whatever `create` is.
            if matches!(
                edit,
                MemberEdit::Remove { .. } | MemberEdit::RemoveElement { .. }
            ) {
                return Ok(outcome(false, 0, "{}"));
            }
            if !create {
                return Err(EditError::Io("not found".into()));
            }
            let MemberEdit::Insert { path: p, value } = edit else {
                return Err(EditError::Missing(
                    edit.path().first().copied().unwrap_or("").to_string(),
                ));
            };
            let Some((first, rest)) = p.split_first() else {
                return Err(EditError::NotJson);
            };
            let q = json_str(&Value::String((*first).to_string()));
            let text = format!("{{\n  {q}: {}\n}}\n", json_str(&nest(rest, value)));
            let mut expected = Value::Object(Map::new());
            apply_to_value(&mut expected, edit);
            if parse(&text).ok() != Some(expected) {
                return Err(EditError::VerifyFailed);
            }
            let mut o = outcome(true, rest.len(), &text);
            // A blank file was the user's: only an absent one is created here.
            o.created_file = current.is_none();
            (text.into_bytes(), o, Some(0o600))
        } else {
            let text = current
                .as_ref()
                .map(|(_, t)| t.as_str())
                .unwrap_or_default();
            let (new_text, o) = edit_text(text, edit)?;
            if !o.changed {
                return Ok(o);
            }
            (new_text.into_bytes(), o, None)
        };
        // Changed since the read? Start over.
        if read_text(path)?.map(|(b, _)| b) != snapshot {
            continue;
        }
        write_atomic(path, &new_bytes, mode).map_err(io_err)?;
        post_write_hook(path);
        if matches!(
            edit,
            MemberEdit::Append { .. } | MemberEdit::RemoveElement { .. }
        ) {
            if fs::read(path).map_err(io_err)? != new_bytes {
                return Err(EditError::VerifyFailed);
            }
            return Ok(out);
        }
        let now = read_member(path, edit.path())?;
        let ok = match edit {
            MemberEdit::Insert { value, .. } | MemberEdit::Replace { value, .. } => {
                now.as_ref() == Some(*value)
            }
            MemberEdit::Remove { .. } => now.is_none(),
            MemberEdit::Append { .. } | MemberEdit::RemoveElement { .. } => true,
        };
        if !ok {
            return Err(EditError::VerifyFailed);
        }
        return Ok(out);
    }
    Err(EditError::KeepsChanging)
}

/// The value at `member`; `Ok(None)` when the file or the member is absent.
/// Refuses a symlink.
pub(crate) fn read_member(path: &Path, member: &[&str]) -> Result<Option<Value>, EditError> {
    let Some((_, text)) = read_text(path)? else {
        return Ok(None);
    };
    if text.trim().is_empty() {
        return Ok(None);
    }
    let mut cur = parse(&text)?;
    for k in member {
        let Value::Object(m) = &mut cur else {
            return Err(EditError::NotAnObject((*k).to_string()));
        };
        match m.remove(*k) {
            Some(v) => cur = v,
            None => return Ok(None),
        }
    }
    Ok(Some(cur))
}

/// The elements of the array at `member`; `Ok(None)` when the file or the
/// array is absent. Refuses a symlink and a value that is not an array.
#[allow(dead_code)]
pub(crate) fn elements_at(path: &Path, member: &[&str]) -> Result<Option<Vec<Value>>, EditError> {
    match read_member(path, member)? {
        None => Ok(None),
        Some(Value::Array(a)) => Ok(Some(a)),
        Some(_) => Err(EditError::NotAnArray(
            member.last().copied().unwrap_or("").to_string(),
        )),
    }
}

fn is_empty_object_file(path: &Path) -> Result<bool, EditError> {
    let text = match read_text(path) {
        Ok(Some((_, t))) => t,
        Ok(None) | Err(EditError::NotUtf8) => return Ok(false),
        Err(e) => return Err(e),
    };
    Ok(
        serde_json::from_str::<Value>(&text)
            .is_ok_and(|v| v.as_object().is_some_and(Map::is_empty)),
    )
}

/// Delete a file that parses to `{}`. `Ok(false)` for anything else. The file
/// is read again right before it is unlinked, so a write in between wins.
pub(crate) fn delete_if_empty_object(path: &Path) -> Result<bool, EditError> {
    delete_if_empty_object_with(path, &|_| {})
}

/// [`delete_if_empty_object`] with a hook between the first look and the
/// second (a test seam).
pub(super) fn delete_if_empty_object_with(
    path: &Path,
    between: &dyn Fn(&Path),
) -> Result<bool, EditError> {
    if !is_empty_object_file(path)? {
        return Ok(false);
    }
    between(path);
    if !is_empty_object_file(path)? {
        return Ok(false);
    }
    fs::remove_file(path).map_err(io_err)?;
    Ok(true)
}
