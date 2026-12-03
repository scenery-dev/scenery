//! Turn a Claude Code plugin off and on (free mode).
//!
//! Off changes the one `true`/`false` token that is the value of
//! `enabledPlugins["<name>@<marketplace>"]` in `~/.claude/settings.json` to
//! `false`, and remembers the previous value in the `local_items` row
//! (`prev_value`: the JSON of the old value, or `absent`). On puts that value
//! back (removing the key when it was `absent`) and deletes the row.
//!
//! The edit is byte-exact: a small scanner finds the value's byte span and
//! only those bytes are replaced, so key order, indentation, whitespace,
//! number spellings and the trailing newline stay as the user wrote them. The
//! one exception is a key that was absent: Off inserts `"key":false` (plus a
//! comma when the object has members) right after the `{` of `enabledPlugins`,
//! and On removes exactly that member again. Before writing, the edited text
//! is parsed and must equal the original parse with only that key changed; if
//! the scanner cannot find the span, the key or `enabledPlugins` appears more
//! than once, or the check fails, nothing is written (`Failed`).
//!
//! The file, not the row, says what the setting is now; the row says what to
//! put back. So both commands are safe against a stale row (a crash between
//! the row write and the file write): Off with the file already `false` writes
//! nothing, On with the file already showing the previous value writes
//! nothing and just deletes the row, and the first `prev_value` is never
//! replaced. On does not need the plugin to be installed any more.
//!
//! The write goes through `atomic_file::write_atomic` (temp file beside the
//! settings file, existing mode kept, rename). Just before writing, the file
//! is read again and the edit starts over if it changed (at most
//! [`ATTEMPTS`] times, then `Failed`). The real window is the time from that
//! re-read to the rename, which includes creating and writing the temp file;
//! another program saving the file inside it would be overwritten.
//!
//! A symlinked settings file is never followed (`Unsupported`).

use super::{lock::try_lock_commands, paths::mask, LocalOutcome, LocalResult};
use crate::managed_paths::conversion::recover_interrupted;
use rusqlite::Connection;
use scenery_core::{atomic_file::write_atomic, local_state, state::AppState};
use serde_json::Value;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const ATTEMPTS: usize = 3;
const OFFICIAL_MARKETPLACE: &str = "claude-plugins-official";
const ABSENT: &str = "absent";

/// Runs after each read of the settings file and before the pre-write re-read
/// (tests change the file here).
type Change<'a> = dyn FnMut(&str) -> Result<Option<String>, String> + 'a;

type ReadHook<'a> = &'a dyn Fn(&Path);

/// The decisions made before anything is written: id shape, the protected
/// marketplace, whether Claude Code has the plugin (turning off only), and a
/// symlinked settings file. `Ok((key, name, settings path))` means go on;
/// `Err` is the final result. Reads only. The one source for both
/// [`set_enabled_with`] and [`preflight`].
fn checks(home: &Path, id: &str, enabled: bool) -> Result<(String, String, PathBuf), LocalResult> {
    let done = |r, m: &str| LocalResult::new(id, r, m);
    let shape =
        "Plugin ids look like plugin:claude-code:<name>@<marketplace>; nothing was changed.";
    let Some(rest) = id.strip_prefix("plugin:") else {
        return Err(done(
            LocalOutcome::NotFound,
            "This is not a plugin id; nothing was changed.",
        ));
    };
    let Some(("claude-code", key)) = rest.split_once(':') else {
        return Err(done(
            LocalOutcome::Unsupported,
            "Only Claude Code plugins can be turned off and on here; nothing was changed.",
        ));
    };
    let Some((name, marketplace)) = key.rsplit_once('@') else {
        return Err(done(LocalOutcome::NotFound, shape));
    };
    if name.is_empty() || marketplace.is_empty() {
        return Err(done(LocalOutcome::NotFound, shape));
    }
    if marketplace == OFFICIAL_MARKETPLACE {
        return Err(done(
            LocalOutcome::Protected,
            "This plugin comes from Anthropic's official marketplace and is left alone.",
        ));
    }
    let claude = home.join(".claude");
    // Turning back on never asks whether the plugin is still installed: the
    // `off` row is the way back, even if Claude Code dropped the plugin since.
    if !enabled {
        match installed(&claude.join("plugins/installed_plugins.json"), key) {
            Ok(true) => {}
            Ok(false) => {
                return Err(done(
                    LocalOutcome::NotFound,
                    "Claude Code has no installed plugin with this id; nothing was changed.",
                ))
            }
            Err(e) => {
                return Err(done(
                    LocalOutcome::Failed,
                    &format!("{} Nothing was changed.", mask(home, &e)),
                ))
            }
        }
    }
    let settings = claude.join("settings.json");
    if let Ok(m) = fs::symlink_metadata(&settings) {
        if m.file_type().is_symlink() {
            return Err(done(
                LocalOutcome::Unsupported,
                "~/.claude/settings.json is a symlink; left as it is.",
            ));
        }
    }
    Ok((key.to_string(), name.to_string(), settings))
}

/// What [`set_plugin_enabled`] would answer without a change, decided from
/// the files alone: touches no state and writes nothing. For the case where
/// Scenery has no `state.db` yet (so there is no record of an earlier turn
/// off). `Some` is the final result (a refusal, a failure or a no-op);
/// `None` means a real change will be attempted and state is needed.
pub(super) fn preflight(home: &Path, id: &str, enabled: bool) -> Option<LocalResult> {
    let (key, _, settings) = match checks(home, id, enabled) {
        Ok(c) => c,
        Err(r) => return Some(r),
    };
    if enabled {
        return Some(LocalResult::new(
            id,
            LocalOutcome::NotFound,
            "Scenery did not turn this plugin off; nothing was changed.",
        ));
    }
    let fail = |m: String| {
        Some(LocalResult::new(
            id,
            LocalOutcome::Failed,
            format!("{} Nothing was changed.", mask(home, &m)),
        ))
    };
    let text = match fs::read(&settings) {
        Ok(b) => match String::from_utf8(b) {
            Ok(t) => t,
            Err(_) => return fail("~/.claude/settings.json is not valid UTF-8.".into()),
        },
        Err(e) => return fail(format!("Could not read ~/.claude/settings.json: {e}.")),
    };
    let current = match current_value(&text, &key) {
        Ok(Some(c)) => c,
        Ok(None) => return fail(NO_PLUGINS.into()),
        Err(e) => return fail(e),
    };
    if let Err(e) = locate(&text, &key) {
        return fail(e);
    }
    (current == Some(Value::Bool(false))).then(|| {
        LocalResult::new(
            id,
            LocalOutcome::Off,
            "Already turned off; nothing was changed.",
        )
    })
}

pub(super) fn set_enabled(
    state: &AppState,
    home: &Path,
    id: &str,
    enabled: bool,
    under_runner: bool,
) -> LocalResult {
    set_enabled_inner(state, home, id, enabled, under_runner, &|_| {})
}

#[cfg(test)]
pub(super) fn set_enabled_with(
    state: &AppState,
    home: &Path,
    id: &str,
    enabled: bool,
    hook: ReadHook<'_>,
) -> LocalResult {
    set_enabled_inner(state, home, id, enabled, false, hook)
}

/// `under_runner`: a full runner is present, so only free mode's own
/// interrupted conversions are recovered (the daemon may be converting a
/// skill right now).
fn set_enabled_inner(
    state: &AppState,
    home: &Path,
    id: &str,
    enabled: bool,
    under_runner: bool,
    hook: ReadHook<'_>,
) -> LocalResult {
    let fail = |m: String| LocalResult::new(id, LocalOutcome::Failed, m);
    let (key, name, settings) = match checks(home, id, enabled) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let (key, name, settings) = (key.as_str(), name.as_str(), settings.as_path());

    let _lock = match try_lock_commands(state) {
        Ok(Some(f)) => f,
        Ok(None) => {
            return fail("Another Scenery command is running right now. Nothing was changed; try again in a moment.".into())
        }
        Err(e) => {
            return fail(format!(
                "Could not take the Scenery lock: {}. Nothing was changed.",
                mask(home, &format!("{e:#}"))
            ))
        }
    };
    if under_runner {
        crate::managed_paths::conversion::recover_free_mode_conversions(state);
    } else {
        recover_interrupted(state);
    }
    let conn = match Connection::open(&state.db_path) {
        Ok(c) => c,
        Err(e) => {
            return fail(format!(
                "Could not open Scenery's state: {}. Nothing was changed.",
                mask(home, &e.to_string())
            ))
        }
    };
    // Same opening sequence as the skill commands: finish or undo whatever an
    // earlier interrupted command left (they only touch skill rows).
    let _ = super::recover::recover_pending_locked(state.root_dir.as_std_path(), home, &conn);
    let _ = super::ops::recover_ops(state, home, &conn, &super::ops::OpHooks::real());

    let row = match local_state::get(&conn, id) {
        Ok(r) => r,
        Err(e) => {
            return fail(format!(
                "The saved record for this plugin is not usable ({}); nothing was changed.",
                mask(home, &format!("{e:#}"))
            ))
        }
    };
    let result = if enabled {
        turn_on(&conn, id, key, settings, row, hook)
    } else {
        turn_off(&conn, id, name, key, settings, row, hook)
    };
    match result {
        Ok(r) => r,
        Err(m) => fail(format!("{} Nothing was changed.", mask(home, &m))),
    }
}

fn turn_off(
    conn: &Connection,
    id: &str,
    name: &str,
    key: &str,
    settings: &Path,
    row: Option<local_state::LocalItem>,
    hook: ReadHook<'_>,
) -> Result<LocalResult, String> {
    // The first previous value wins: a second off keeps what the first saw.
    let recorded = row.as_ref().and_then(|r| r.prev_value.clone());
    let had_row = row.is_some();
    let mut edit = |text: &str| {
        let current = current_value(text, key)?.ok_or(NO_PLUGINS)?;
        // Also rejects a repeated `enabledPlugins` or key, even when nothing is written.
        locate(text, key)?;
        let prev = recorded.clone().unwrap_or_else(|| {
            current
                .as_ref()
                .map_or(ABSENT.to_string(), |v| v.to_string())
        });
        let item = local_state::LocalItem {
            id: id.to_string(),
            kind: "plugin".into(),
            slug: name.to_string(),
            state: "off".into(),
            canonical_path: None,
            original_paths: Vec::new(),
            prev_value: Some(prev),
            changed_at: scenery_core::timefmt::now_rfc3339(),
        };
        // Row first: the previous value must never be lost to a crash.
        local_state::upsert(conn, &item).map_err(|e| format!("{e:#}"))?;
        if current == Some(Value::Bool(false)) {
            return Ok(None);
        }
        let new = set_value(text, key, "false", true)?;
        verify(text, &new, key, Some(Value::Bool(false)))?;
        Ok(Some(new))
    };
    if let Err(e) = edit_settings(settings, hook, &mut edit) {
        if !had_row {
            let _ = local_state::delete(conn, id);
        }
        return Err(e);
    }
    Ok(LocalResult::new(
        id,
        LocalOutcome::Off,
        "Turned off in Claude Code. `scenery local enable` turns it back on.",
    ))
}

fn turn_on(
    conn: &Connection,
    id: &str,
    key: &str,
    settings: &Path,
    row: Option<local_state::LocalItem>,
    hook: ReadHook<'_>,
) -> Result<LocalResult, String> {
    let Some(row) = row.filter(|r| r.state == "off") else {
        return Ok(LocalResult::new(
            id,
            LocalOutcome::NotFound,
            "Scenery did not turn this plugin off; nothing was changed.",
        ));
    };
    let prev = row.prev_value.unwrap_or_else(|| ABSENT.to_string());
    let restore: Option<Value> = if prev == ABSENT {
        None
    } else {
        Some(serde_json::from_str(&prev).map_err(|_| {
            "The saved previous setting for this plugin is not usable, so the setting was left as it is."
                .to_string()
        })?)
    };
    let mut entry_missing = false;
    let mut edit = |text: &str| {
        let found = current_value(text, key)?;
        if found.is_some() {
            locate(text, key)?;
        }
        let current = match found {
            Some(c) => c,
            None => {
                entry_missing = restore.is_some();
                return Ok(None);
            }
        };
        if current == restore {
            return Ok(None);
        }
        let Some(want) = &restore else {
            let new = remove_member(text, key)?.ok_or("The setting could not be located.")?;
            verify(text, &new, key, None)?;
            return Ok(Some(new));
        };
        if current.is_none() {
            entry_missing = true;
            return Ok(None);
        }
        let new = set_value(text, key, &want.to_string(), false)?;
        verify(text, &new, key, Some(want.clone()))?;
        Ok(Some(new))
    };
    edit_settings(settings, hook, &mut edit)?;
    if let Err(e) = local_state::delete(conn, id) {
        return Ok(LocalResult::new(
            id,
            LocalOutcome::Failed,
            format!(
                "The plugin's setting was restored, but Scenery's record of it could not be deleted ({e:#}); run the command again."
            ),
        ));
    }
    let message = if entry_missing {
        "Nothing to restore: the entry is no longer in ~/.claude/settings.json. Scenery's record was cleared."
    } else {
        "Turned back on in Claude Code with its previous setting."
    };
    Ok(LocalResult::new(id, LocalOutcome::On, message))
}

const NO_PLUGINS: &str = "~/.claude/settings.json has no `enabledPlugins` object.";

/// Is `key` in `installed_plugins.json`'s `plugins` object?
fn installed(path: &Path, key: &str) -> Result<bool, String> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("Could not read the installed plugin list: {e}.")),
    };
    let v: Value = serde_json::from_str(&text)
        .map_err(|e| format!("The installed plugin list is not valid JSON ({e})."))?;
    Ok(v.get("plugins")
        .and_then(Value::as_object)
        .is_some_and(|p| p.contains_key(key)))
}

/// `Err` for unparseable JSON or a non-object `enabledPlugins`; `Ok(None)` when
/// `enabledPlugins` is missing (the caller decides); else the key's value.
fn current_value(text: &str, key: &str) -> Result<Option<Option<Value>>, String> {
    let root: Value = serde_json::from_str(text)
        .map_err(|e| format!("~/.claude/settings.json is not valid JSON ({e})."))?;
    match root.get("enabledPlugins") {
        None => Ok(None),
        Some(Value::Object(m)) => Ok(Some(m.get(key).cloned())),
        Some(_) => Err("~/.claude/settings.json: `enabledPlugins` is not an object.".into()),
    }
}

/// The edited text must parse to the original with only `key` changed
/// (`None` = removed).
fn verify(old: &str, new: &str, key: &str, value: Option<Value>) -> Result<(), String> {
    let mut expected: Value = serde_json::from_str(old).map_err(|e| e.to_string())?;
    let map = expected
        .get_mut("enabledPlugins")
        .and_then(Value::as_object_mut)
        .ok_or(NO_PLUGINS)?;
    match value {
        Some(v) => map.insert(key.to_string(), v),
        None => map.remove(key),
    };
    let got: Value = serde_json::from_str(new)
        .map_err(|_| "The edited settings did not check out.".to_string())?;
    if got == expected {
        Ok(())
    } else {
        Err("The edited settings did not check out.".into())
    }
}

/// Read `settings`, let `change` return the new text (`None` = nothing to
/// write), write it atomically; start over if the file changed in between.
fn edit_settings(
    settings: &Path,
    hook: ReadHook<'_>,
    change: &mut Change<'_>,
) -> Result<(), String> {
    for _ in 0..ATTEMPTS {
        let bytes = fs::read(settings)
            .map_err(|e| format!("Could not read ~/.claude/settings.json: {e}."))?;
        hook(settings);
        let text = String::from_utf8(bytes.clone())
            .map_err(|_| "~/.claude/settings.json is not valid UTF-8.".to_string())?;
        let Some(new) = change(&text)? else {
            return Ok(());
        };
        if fs::read(settings).ok().as_deref() != Some(bytes.as_slice()) {
            continue;
        }
        return write_atomic(settings, new.as_bytes(), None)
            .map_err(|e| format!("Could not write ~/.claude/settings.json: {e}."));
    }
    Err("~/.claude/settings.json kept changing while it was being edited.".to_string())
}

// ── Byte-span scanner ─────────────────────────────────────────────────────────

const MAX_DEPTH: usize = 128;

struct Member {
    key: String,
    key_start: usize,
    val_start: usize,
    val_end: usize,
}

struct Obj {
    open: usize,
    members: Vec<Member>,
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\r' | b'\n') {
        i += 1;
    }
    i
}

/// `i` is at the opening quote; returns the index after the closing quote.
fn scan_string(b: &[u8], mut i: usize) -> Result<usize, String> {
    i += 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'"' => return Ok(i + 1),
            _ => i += 1,
        }
    }
    Err(SCAN_FAIL.into())
}

const SCAN_FAIL: &str = "~/.claude/settings.json could not be read safely for a byte-exact edit.";

/// End index of the value starting at `i`.
fn skip_value(b: &[u8], i: usize, depth: usize) -> Result<usize, String> {
    if depth > MAX_DEPTH || i >= b.len() {
        return Err(SCAN_FAIL.into());
    }
    match b[i] {
        b'"' => scan_string(b, i),
        b'{' => {
            let (_, close) = scan_object(b, i, depth + 1)?;
            Ok(close + 1)
        }
        b'[' => {
            let mut j = skip_ws(b, i + 1);
            if b.get(j) == Some(&b']') {
                return Ok(j + 1);
            }
            loop {
                j = skip_ws(b, skip_value(b, j, depth + 1)?);
                match b.get(j) {
                    Some(b',') => j = skip_ws(b, j + 1),
                    Some(b']') => return Ok(j + 1),
                    _ => return Err(SCAN_FAIL.into()),
                }
            }
        }
        _ => {
            let mut j = i;
            while j < b.len() && !matches!(b[j], b',' | b']' | b'}' | b' ' | b'\t' | b'\r' | b'\n')
            {
                j += 1;
            }
            if j == i {
                Err(SCAN_FAIL.into())
            } else {
                Ok(j)
            }
        }
    }
}

/// Members of the object whose `{` is at `open`, and the index of its `}`.
fn scan_object(b: &[u8], open: usize, depth: usize) -> Result<(Obj, usize), String> {
    let mut members = Vec::new();
    let mut i = skip_ws(b, open + 1);
    if b.get(i) == Some(&b'}') {
        return Ok((Obj { open, members }, i));
    }
    loop {
        if b.get(i) != Some(&b'"') {
            return Err(SCAN_FAIL.into());
        }
        let key_start = i;
        let key_end = scan_string(b, i)?;
        let raw = std::str::from_utf8(&b[key_start..key_end]).map_err(|_| SCAN_FAIL)?;
        let key: String = serde_json::from_str(raw).map_err(|_| SCAN_FAIL)?;
        i = skip_ws(b, key_end);
        if b.get(i) != Some(&b':') {
            return Err(SCAN_FAIL.into());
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
            _ => return Err(SCAN_FAIL.into()),
        }
    }
}

/// The `enabledPlugins` object of the settings text and the index of
/// `key`'s member in it. A repeated `enabledPlugins` or `key` is an error.
fn locate(text: &str, key: &str) -> Result<(Obj, Option<usize>), String> {
    let b = text.as_bytes();
    let start = skip_ws(b, 0);
    if b.get(start) != Some(&b'{') {
        return Err(SCAN_FAIL.into());
    }
    let (root, _) = scan_object(b, start, 1)?;
    let mut hits = root.members.iter().filter(|m| m.key == "enabledPlugins");
    let (Some(ep), None) = (hits.next(), hits.next()) else {
        return Err("~/.claude/settings.json repeats or lacks `enabledPlugins`.".into());
    };
    if b.get(ep.val_start) != Some(&b'{') {
        return Err(NO_PLUGINS.into());
    }
    let (obj, _) = scan_object(b, ep.val_start, 2)?;
    let mut found = obj.members.iter().enumerate().filter(|(_, m)| m.key == key);
    let first = found.next().map(|(i, _)| i);
    if found.next().is_some() {
        return Err("~/.claude/settings.json lists this plugin more than once.".into());
    }
    Ok((obj, first))
}

/// Replace the value of `key` with `new_json` (inserting the member right
/// after the `{` when the key is absent). With `bool_only`, an existing value
/// must be `true` or `false`.
fn set_value(text: &str, key: &str, new_json: &str, bool_only: bool) -> Result<String, String> {
    let (obj, idx) = locate(text, key)?;
    match idx {
        Some(i) => {
            let m = &obj.members[i];
            let old = &text[m.val_start..m.val_end];
            if bool_only && old != "true" && old != "false" {
                return Err("The plugin's setting is not true or false.".into());
            }
            Ok(format!(
                "{}{new_json}{}",
                &text[..m.val_start],
                &text[m.val_end..]
            ))
        }
        None => {
            let quoted = serde_json::to_string(key).map_err(|e| e.to_string())?;
            let comma = if obj.members.is_empty() { "" } else { "," };
            let at = obj.open + 1;
            Ok(format!(
                "{}{quoted}:{new_json}{comma}{}",
                &text[..at],
                &text[at..]
            ))
        }
    }
}

/// Remove the member `key` (with one adjoining comma). `None` if absent.
fn remove_member(text: &str, key: &str) -> Result<Option<String>, String> {
    let (obj, idx) = locate(text, key)?;
    let Some(i) = idx else { return Ok(None) };
    let m = &obj.members[i];
    let b = text.as_bytes();
    let after = skip_ws(b, m.val_end);
    let (from, to) = if b.get(after) == Some(&b',') {
        (m.key_start, after + 1)
    } else if i > 0 {
        (obj.members[i - 1].val_end, m.val_end)
    } else {
        (m.key_start, m.val_end)
    };
    Ok(Some(format!("{}{}", &text[..from], &text[to..])))
}
