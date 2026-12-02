//! Turn a Claude Code plugin off and on (free mode).
//!
//! Off sets `enabledPlugins["<name>@<marketplace>"]` to `false` in
//! `~/.claude/settings.json` and remembers the previous value in the
//! `local_items` row (`prev_value`: the JSON of the old value, or `absent`).
//! On writes that value back (removing the key when it was `absent`) and
//! deletes the row. Nothing but that one key changes.
//!
//! The write goes through `atomic_file::write_atomic` (temp file beside the
//! settings file, existing mode kept, rename). Just before writing, the file
//! is read again; if its bytes changed since the first read (a hook or
//! Claude Code itself saved it), the whole edit starts over on the new
//! content, at most [`ATTEMPTS`] times, then `Failed` with nothing written.
//! The re-read and the rename are two calls, so a change in that instant is
//! not detected; the window is a few microseconds.
//!
//! A symlinked settings file is never followed (`Unsupported`). The file is
//! re-serialized, so formatting and key order may change; every key and value
//! stays semantically the same.

use super::{lock::try_lock_commands, paths::mask, LocalOutcome, LocalResult};
use crate::managed_paths::conversion::recover_interrupted;
use rusqlite::Connection;
use scenery_core::{atomic_file::write_atomic, local_state, state::AppState};
use serde_json::Value;
use std::{fs, io, path::Path};

const ATTEMPTS: usize = 3;
const OFFICIAL_MARKETPLACE: &str = "claude-plugins-official";
const ABSENT: &str = "absent";

/// Runs after each read of the settings file and before the pre-write re-read
/// (tests change the file here).
type Change<'a> = dyn FnMut(&mut serde_json::Map<String, Value>) -> Result<(), String> + 'a;

type ReadHook<'a> = &'a dyn Fn(&Path);

pub(super) fn set_enabled(state: &AppState, home: &Path, id: &str, enabled: bool) -> LocalResult {
    set_enabled_with(state, home, id, enabled, &|_| {})
}

pub(super) fn set_enabled_with(
    state: &AppState,
    home: &Path,
    id: &str,
    enabled: bool,
    hook: ReadHook<'_>,
) -> LocalResult {
    let done = |r, m: &str| LocalResult::new(id, r, m);
    let fail = |m: String| LocalResult::new(id, LocalOutcome::Failed, m);
    let Some(rest) = id.strip_prefix("plugin:") else {
        return done(
            LocalOutcome::NotFound,
            "This is not a plugin id; nothing was changed.",
        );
    };
    let Some(("claude-code", key)) = rest.split_once(':') else {
        return done(
            LocalOutcome::Unsupported,
            "Only Claude Code plugins can be turned off and on here; nothing was changed.",
        );
    };
    let Some((name, marketplace)) = key.rsplit_once('@') else {
        return done(
            LocalOutcome::NotFound,
            "Plugin ids look like plugin:claude-code:<name>@<marketplace>; nothing was changed.",
        );
    };
    if name.is_empty() || marketplace.is_empty() {
        return done(
            LocalOutcome::NotFound,
            "Plugin ids look like plugin:claude-code:<name>@<marketplace>; nothing was changed.",
        );
    }
    if marketplace == OFFICIAL_MARKETPLACE {
        return done(
            LocalOutcome::Protected,
            "This plugin comes from Anthropic's official marketplace and is left alone.",
        );
    }
    let claude = home.join(".claude");
    match installed(&claude.join("plugins/installed_plugins.json"), key) {
        Ok(true) => {}
        Ok(false) => {
            return done(
                LocalOutcome::NotFound,
                "Claude Code has no installed plugin with this id; nothing was changed.",
            )
        }
        Err(e) => return fail(format!("{} Nothing was changed.", mask(home, &e))),
    }
    let settings = claude.join("settings.json");
    match fs::symlink_metadata(&settings) {
        Ok(m) if m.file_type().is_symlink() => {
            return done(
                LocalOutcome::Unsupported,
                "~/.claude/settings.json is a symlink; left as it is.",
            )
        }
        _ => {}
    }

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
    recover_interrupted(state);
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
        turn_on(&conn, id, key, &settings, row, hook)
    } else {
        turn_off(&conn, id, name, key, &settings, row, hook)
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
    let mut edit = |doc: &mut serde_json::Map<String, Value>| {
        let prev = recorded
            .clone()
            .unwrap_or_else(|| doc.get(key).map_or(ABSENT.to_string(), |v| v.to_string()));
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
        doc.insert(key.to_string(), Value::Bool(false));
        Ok(())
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
    let restore: Option<Value> =
        if prev == ABSENT {
            None
        } else {
            Some(serde_json::from_str(&prev).map_err(|_| {
                "The saved previous setting for this plugin is not usable.".to_string()
            })?)
        };
    edit_settings(settings, hook, &mut |doc| {
        match &restore {
            Some(v) => doc.insert(key.to_string(), v.clone()),
            None => doc.remove(key),
        };
        Ok(())
    })?;
    local_state::delete(conn, id).map_err(|e| format!("{e:#}"))?;
    Ok(LocalResult::new(
        id,
        LocalOutcome::On,
        "Turned back on in Claude Code with its previous setting.",
    ))
}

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

/// Read `settings`, let `change` edit the `enabledPlugins` map, write it back
/// atomically; start over if the file changed in between. See the module docs.
fn edit_settings(
    settings: &Path,
    hook: ReadHook<'_>,
    change: &mut Change<'_>,
) -> Result<(), String> {
    for _ in 0..ATTEMPTS {
        let bytes = fs::read(settings)
            .map_err(|e| format!("Could not read ~/.claude/settings.json: {e}."))?;
        hook(settings);
        let mut root: Value = serde_json::from_slice(&bytes)
            .map_err(|e| format!("~/.claude/settings.json is not valid JSON ({e})."))?;
        let plugins = root
            .get_mut("enabledPlugins")
            .and_then(Value::as_object_mut)
            .ok_or("~/.claude/settings.json has no `enabledPlugins` object.")?;
        change(plugins)?;
        let mut out = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
        if bytes.ends_with(b"\n") {
            out.push('\n');
        }
        if fs::read(settings).ok().as_deref() != Some(bytes.as_slice()) {
            continue;
        }
        return write_atomic(settings, out.as_bytes(), None)
            .map_err(|e| format!("Could not write ~/.claude/settings.json: {e}."));
    }
    Err("~/.claude/settings.json kept changing while it was being edited.".to_string())
}
