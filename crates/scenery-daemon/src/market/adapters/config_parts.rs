//! Config parts: a plugin's MCP servers and hooks as entries in a client's
//! config file. The first half is pure (names, quoting, variable detection
//! and the shapes a translation returns); the second is the config engine:
//! plan, apply, remove, turn off and on, and update recorded edits.
//!
//! Crash safety: every edit is recorded (and the record saved) before it is
//! written and marked written after, so the removal below works from any
//! saved record state: an entry equal to the recorded (or next) value is
//! Scenery's and goes, a differing one is the user's (set aside first when the
//! edit was confirmed written, left alone when it was not).
//!
//! Formats and event names: Codex hooks
//! <https://learn.chatgpt.com/codex/hooks.md>, Cursor hooks
//! <https://docs.grok.com/build/agents-window/hooks> (both read 2026-12-07).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::claude::{norm_home, remove_member, settle_after_remove, ApplyError, StepHook};
use super::parts::{client_word, failed, mask, s, skipped_part, slug_part, PartsClient};
use super::{
    ClientId, ClientPlan, ClientRecord, ConfigEdit, CreatedLedger, EditOp, Loss, PartDelivery,
    PartKind, PartPlan, SkipReason,
};
use crate::managed_paths::local::fsops::set_aside_bytes;
use crate::managed_paths::local::json_edit::{
    edit_file, edit_text, elements_at, read_member, EditError, MemberEdit,
};
use crate::managed_paths::local::toml_block::{self, Block, TomlState};
use crate::market::plugin::{HookPart, McpPart, PluginDescription};

/// Codex's hook events (docs above).
pub const CODEX_HOOK_EVENTS: &[&str] = &[
    "PreToolUse",
    "PermissionRequest",
    "PostToolUse",
    "PreCompact",
    "PostCompact",
    "UserPromptSubmit",
    "SubagentStop",
    "Stop",
    "PreModelRequest",
    "PostModelRequest",
    "Interrupt",
    "SessionStart",
    "SubagentStart",
    "SessionEnd",
];

/// Cursor's hook events (docs above).
pub const CURSOR_HOOK_EVENTS: &[&str] = &[
    "sessionStart",
    "sessionEnd",
    "preToolUse",
    "postToolUse",
    "postToolUseFailure",
    "subagentStart",
    "subagentStop",
    "beforeShellExecution",
    "afterShellExecution",
    "beforeMCPExecution",
    "afterMCPExecution",
    "beforeReadFile",
    "afterFileEdit",
    "beforeSubmitPrompt",
    "preCompact",
    "stop",
    "afterAgentResponse",
    "afterAgentThought",
    "beforeTabFileRead",
    "afterTabFileEdit",
    "workspaceOpen",
];

/// Claude tools a Codex matcher has no equivalent for.
pub const CODEX_MISSING_TOOLS: &[&str] = &[
    "Read",
    "Grep",
    "Glob",
    "LS",
    "WebFetch",
    "WebSearch",
    "NotebookEdit",
    "NotebookRead",
    "TodoWrite",
    "Task",
];

const MAX_KEY: usize = 64;

/// The entry name a client gets: `<plugin>-<server>`, or `<plugin>` when the
/// server has the plugin's name; every character outside `[A-Za-z0-9-]`
/// becomes `-`, runs of `-` collapse, ends are trimmed, at most 64 characters.
/// `None` when nothing is left.
pub fn config_key(plugin: &str, server: &str) -> Option<String> {
    let p = clean(plugin);
    let s = clean(server);
    let joined = if s.is_empty() || s == p {
        p
    } else if p.is_empty() {
        s
    } else {
        format!("{p}-{s}")
    };
    let mut key = clean(&joined);
    key.truncate(MAX_KEY);
    let key = key.trim_matches('-').to_string();
    (!key.is_empty()).then_some(key)
}

fn clean(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        let c = if c.is_ascii_alphanumeric() { c } else { '-' };
        if c == '-' && out.ends_with('-') {
            continue;
        }
        out.push(c);
    }
    out.trim_matches('-').to_string()
}

/// `${CLAUDE_PLUGIN_ROOT}` (or `var`) in a shell-form command, replaced by
/// the plugin folder so the path stays one word under POSIX quoting: inside
/// `"..."` it is escaped, inside `'...'` it goes in as is, outside quotes it
/// is wrapped in `"..."`. `Err` when the path cannot be written there (a
/// newline or NUL, or a `'` inside single quotes), or when the command uses
/// shell features this walk does not model (`$(`, a backtick, `$'`, `$"`, a
/// comment): those are refused, never guessed at. A command without the
/// variable is returned unchanged whatever it holds.
///
/// Deliberate difference from a plain replace: an escaped `\${VAR}` is the
/// shell's literal text, so it is left as written.
pub fn shell_root(command: &str, var: &str, root: &str) -> Result<String, String> {
    const CANNOT: &str = "the plugin folder path cannot be written into this command";
    const UNMODELLED: &str = "this command uses shell features Scenery cannot rewrite safely";
    if !command.contains(var) {
        return Ok(command.to_string());
    }
    if ["$(", "`", "$'", "$\""].iter().any(|t| command.contains(t)) {
        return Err(UNMODELLED.into());
    }
    if root.contains(['\n', '\0']) || var.is_empty() {
        return Err(CANNOT.into());
    }
    #[derive(Clone, Copy, PartialEq)]
    enum Q {
        None,
        Single,
        Double,
    }
    let escaped: String = root
        .chars()
        .flat_map(|c| {
            if matches!(c, '"' | '$' | '`' | '\\') {
                vec!['\\', c]
            } else {
                vec![c]
            }
        })
        .collect();
    let mut out = String::new();
    let mut q = Q::None;
    let mut rest = command;
    while let Some(c) = rest.chars().next() {
        if rest.starts_with(var) {
            match q {
                Q::None => {
                    out.push('"');
                    out.push_str(&escaped);
                    out.push('"');
                }
                Q::Double => out.push_str(&escaped),
                Q::Single => {
                    if root.contains('\'') {
                        return Err(CANNOT.into());
                    }
                    out.push_str(root);
                }
            }
            rest = &rest[var.len()..];
            continue;
        }
        let n = c.len_utf8();
        match (q, c) {
            // An unquoted `#` begins a comment unless a word character, `$`
            // or `{` comes right before it (`a#b`, `$#`, `${#X}`).
            (Q::None, '#')
                if !out
                    .chars()
                    .last()
                    .is_some_and(|p| p.is_ascii_alphanumeric() || matches!(p, '$' | '{' | '_')) =>
            {
                return Err(UNMODELLED.into());
            }
            // A here-document body is not quote-tracked by the shell.
            (Q::None, '<') if rest.starts_with("<<") => return Err(UNMODELLED.into()),
            (Q::None, '\'') => q = Q::Single,
            (Q::None, '"') => q = Q::Double,
            (Q::Single, '\'') | (Q::Double, '"') => q = Q::None,
            // A backslash outside quotes takes the next character literally;
            // inside double quotes only these four.
            (Q::None, '\\') | (Q::Double, '\\') => {
                let next = rest[n..].chars().next();
                let takes = match q {
                    Q::None => next.is_some(),
                    _ => next.is_some_and(|x| matches!(x, '"' | '$' | '`' | '\\' | '\n')),
                };
                if takes {
                    let m = next.map_or(0, char::len_utf8);
                    out.push_str(&rest[..n + m]);
                    rest = &rest[n + m..];
                    continue;
                }
            }
            _ => {}
        }
        out.push(c);
        rest = &rest[n..];
    }
    Ok(out)
}

/// `var` (for example `${CLAUDE_PLUGIN_ROOT}`) replaced as plain text (argv,
/// env value, url).
pub fn argv_root(s: &str, var: &str, root: &str) -> String {
    s.replace(var, root)
}

/// The variables a config value uses, each list sorted and without repeats.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Vars {
    pub plugin_root: bool,
    /// Variables no client can give: `CLAUDE_PLUGIN_DATA`,
    /// `CLAUDE_PROJECT_DIR`, `user_config.<KEY>` (names, without `${}`).
    pub blocked: Vec<String>,
    /// Any other `${NAME}`.
    pub env: Vec<String>,
    /// `${NAME:-default}` (the name).
    pub defaults: Vec<String>,
}

/// Look through every string value of `v` (keys are not looked at).
pub fn vars_in(v: &Value) -> Vars {
    let mut out = Vars::default();
    scan(v, &mut out);
    for l in [&mut out.blocked, &mut out.env, &mut out.defaults] {
        l.sort();
        l.dedup();
    }
    out
}

fn scan(v: &Value, out: &mut Vars) {
    match v {
        Value::String(s) => scan_str(s, out),
        Value::Array(a) => a.iter().for_each(|x| scan(x, out)),
        Value::Object(m) => m.values().for_each(|x| scan(x, out)),
        _ => {}
    }
}

fn scan_str(s: &str, out: &mut Vars) {
    let mut rest = s;
    while let Some(i) = rest.find("${") {
        let after = &rest[i + 2..];
        let Some(end) = after.find('}') else { break };
        let inner = &after[..end];
        rest = &after[end + 1..];
        let (name, has_default) = match inner.split_once(":-") {
            Some((n, _)) => (n, true),
            None => (inner, false),
        };
        if name.is_empty() {
            continue;
        }
        if name == "CLAUDE_PLUGIN_ROOT" {
            out.plugin_root = true;
        } else if matches!(name, "CLAUDE_PLUGIN_DATA" | "CLAUDE_PROJECT_DIR")
            || name.starts_with("user_config.")
        {
            out.blocked.push(name.to_string());
        } else if has_default {
            out.defaults.push(name.to_string());
        } else {
            out.env.push(name.to_string());
        }
    }
}

/// One planned write for a config entry.
#[derive(Debug, Clone)]
pub enum ConfigOut {
    /// A member of a JSON object at `path` (the last step is the key).
    Member {
        file: PathBuf,
        path: Vec<String>,
        value: Value,
    },
    /// An element appended to the JSON array at `path`.
    Element {
        file: PathBuf,
        path: Vec<String>,
        value: Value,
    },
    /// A TOML table to append.
    Table {
        file: PathBuf,
        table: Vec<String>,
        value: toml_edit::Table,
    },
}

// `toml_edit::Table` has no `PartialEq`: compare its text.
impl PartialEq for ConfigOut {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Member {
                    file: a,
                    path: b,
                    value: c,
                },
                Self::Member {
                    file: d,
                    path: e,
                    value: f,
                },
            )
            | (
                Self::Element {
                    file: a,
                    path: b,
                    value: c,
                },
                Self::Element {
                    file: d,
                    path: e,
                    value: f,
                },
            ) => a == d && b == e && c == f,
            (
                Self::Table {
                    file: a,
                    table: b,
                    value: c,
                },
                Self::Table {
                    file: d,
                    table: e,
                    value: f,
                },
            ) => a == d && b == e && c.to_string() == f.to_string(),
            _ => false,
        }
    }
}

/// What a client function makes of one MCP server or hook event.
#[derive(Debug, Clone, PartialEq)]
pub enum ConfigTranslation {
    Write {
        outs: Vec<ConfigOut>,
        /// The name the entry has in this client.
        key: Option<String>,
        losses: Vec<Loss>,
    },
    Skip {
        reason: SkipReason,
        note: Option<String>,
    },
}

// -- planner -----------------------------------------------------------------------

/// What the config half of a client's plan holds.
pub(super) struct ConfigPlan {
    /// Hook parts first, then MCP servers.
    pub parts: Vec<PartPlan>,
    pub starts_mcp: Vec<McpPart>,
    pub runs_hooks: Vec<HookPart>,
}

/// `(file, path)` of what Scenery wrote for this plugin earlier (an edit that
/// is off included): never a clash.
type Own = BTreeSet<(String, Vec<String>)>;

fn own_targets(rec: Option<&ClientRecord>) -> Own {
    let mut own = Own::new();
    for e in rec.map(|r| r.edits.as_slice()).unwrap_or_default() {
        match &e.op {
            EditOp::InsertMember { path, .. } => {
                own.insert((e.file.clone(), path.clone()));
            }
            EditOp::TomlBlock { tables, .. } => {
                for (p, _) in tables {
                    own.insert((e.file.clone(), p.clone()));
                }
            }
            EditOp::AppendElement { .. } => {}
        }
    }
    own
}

/// Marks an entry of the set-aside list that is a note for the result message,
/// not a path.
pub const NOTE_PREFIX: &str = "\u{1}note: ";

enum Clash {
    Taken,
    /// Another market plugin's record owns the name.
    TakenByOther,
    Unusable(String),
}

fn out_file(out: &ConfigOut) -> &Path {
    match out {
        ConfigOut::Member { file, .. }
        | ConfigOut::Element { file, .. }
        | ConfigOut::Table { file, .. } => file,
    }
}

fn strs(p: &[String]) -> Vec<&str> {
    p.iter().map(String::as_str).collect()
}

/// The `(file, entry name)` an out writes, when it is a named entry.
fn out_name(out: &ConfigOut) -> Option<(&Path, &str)> {
    match out {
        ConfigOut::Member { file, path, .. } => path.last().map(|k| (file.as_path(), k.as_str())),
        ConfigOut::Table { file, table, .. } => table.last().map(|k| (file.as_path(), k.as_str())),
        _ => None,
    }
}

fn check_out(
    home: &Path,
    out: &ConfigOut,
    own: &Own,
    other: &[(PathBuf, String)],
) -> Result<(), Clash> {
    let lbl = mask(home, out_file(out));
    if let Some((f, k)) = out_name(out) {
        if other.iter().any(|(of, ok)| of == f && ok == k) {
            return Err(Clash::TakenByOther);
        }
    }
    let unusable = |m: String| Clash::Unusable(m);
    match out {
        ConfigOut::Member { file, path, .. } => match read_member(file, &strs(path)) {
            Err(e) => Err(unusable(e.message(&lbl))),
            Ok(Some(_)) if !own.contains(&(s(file), path.clone())) => Err(Clash::Taken),
            Ok(_) => Ok(()),
        },
        ConfigOut::Element { file, path, .. } => elements_at(file, &strs(path))
            .map(|_| ())
            .map_err(|e| unusable(e.message(&lbl))),
        ConfigOut::Table { file, table, .. } => match toml_block::read(file) {
            Err(e) => Err(unusable(e.message(&lbl))),
            Ok(TomlState::Text(t)) => {
                match toml_block::taken(&t, table) {
                    Ok(true) if own.contains(&(s(file), table.clone())) => return Ok(()),
                    Ok(true) => return Err(Clash::Taken),
                    Ok(false) => {}
                    Err(e) => return Err(unusable(e.message(&lbl))),
                }
                toml_block::can_append(&t, std::slice::from_ref(table))
                    .map_err(|e| unusable(e.message(&lbl)))
            }
            Ok(_) => Ok(()),
        },
    }
}

/// A config file of the client that cannot be read safely, as a sentence.
fn unusable_note(spec: &dyn PartsClient, home: &Path) -> Option<String> {
    for f in spec.config_files(home) {
        let lbl = mask(home, &f);
        let r = if f.extension().is_some_and(|e| e == "toml") {
            toml_block::read(&f)
                .map(|_| ())
                .map_err(|e| e.message(&lbl))
        } else {
            match read_member(&f, &[]) {
                Err(e) => Err(e.message(&lbl)),
                Ok(Some(v)) if !v.is_object() => {
                    Err(EditError::NotAnObject(String::new()).message(&lbl))
                }
                Ok(_) => Ok(()),
            }
        };
        if let Err(m) = r {
            return Some(m);
        }
    }
    None
}

/// One translation as a plan entry; `true` when it will be written.
#[allow(clippy::too_many_arguments)]
fn judge(
    home: &Path,
    kind: PartKind,
    name: &str,
    t: ConfigTranslation,
    unusable: &Option<String>,
    own: &Own,
    other: &[(PathBuf, String)],
    claimed: &mut BTreeMap<String, String>,
) -> (PartPlan, bool) {
    let (outs, key, losses) = match t {
        ConfigTranslation::Skip { reason, note } => {
            return (skipped_part(kind, name, reason, note), false)
        }
        ConfigTranslation::Write { outs, key, losses } => (outs, key, losses),
    };
    let path = outs.first().map(|o| mask(home, out_file(o)));
    let skip = |reason: SkipReason, note: Option<String>| {
        let mut p = skipped_part(kind, name, reason, note);
        p.key = key.clone();
        p.path = path.clone();
        (p, false)
    };
    if let Some(m) = unusable {
        return skip(SkipReason::ConfigUnusable, Some(m.clone()));
    }
    for o in &outs {
        match check_out(home, o, own, other) {
            Err(Clash::Unusable(m)) => return skip(SkipReason::ConfigUnusable, Some(m)),
            Err(Clash::Taken) => return skip(SkipReason::NameTaken, None),
            Err(Clash::TakenByOther) => {
                return skip(
                    SkipReason::NameTaken,
                    Some("another plugin installed by Scenery uses this name".into()),
                )
            }
            Ok(()) => {}
        }
    }
    if kind == PartKind::McpServer {
        if let Some(k) = &key {
            let ck = format!("mcp:{k}");
            if let Some(other) = claimed.get(&ck) {
                return skip(SkipReason::NameTaken, Some(format!("same name as {other}")));
            }
            claimed.insert(ck, format!("mcp_server:{name}"));
        }
    }
    (
        PartPlan {
            kind,
            name: name.to_string(),
            delivery: PartDelivery::Config,
            reason: None,
            note: None,
            losses,
            path,
            key,
        },
        true,
    )
}

/// The config parts of a client's plan (hooks, then MCP servers).
pub(super) fn plan_config(
    spec: &dyn PartsClient,
    home: &Path,
    desc: &PluginDescription,
    root: &str,
    rec: Option<&ClientRecord>,
    other: &[(PathBuf, String)],
) -> ConfigPlan {
    let own = own_targets(rec);
    let unusable = unusable_note(spec, home);
    let mut claimed = BTreeMap::new();
    let mut out = ConfigPlan {
        parts: Vec::new(),
        starts_mcp: Vec::new(),
        runs_hooks: Vec::new(),
    };
    for (event, t, commands) in spec.hooks(home, desc, root) {
        let (p, write) = judge(
            home,
            PartKind::Hook,
            &event,
            t,
            &unusable,
            &own,
            other,
            &mut claimed,
        );
        if write {
            out.runs_hooks.push(HookPart { event, commands });
        }
        out.parts.push(p);
    }
    for srv in &desc.mcp_servers {
        // The last declaration of a name wins.
        let def = desc.mcp_defs.iter().rev().find(|d| d.name == srv.name);
        let t = match def {
            Some(d) => spec.mcp(home, &desc.name, d, root),
            None => ConfigTranslation::Skip {
                reason: SkipReason::NotYet,
                note: None,
            },
        };
        let (p, write) = judge(
            home,
            PartKind::McpServer,
            &srv.name,
            t,
            &unusable,
            &own,
            other,
            &mut claimed,
        );
        if write {
            out.starts_mcp.push(McpPart {
                name: p.key.clone().unwrap_or_else(|| srv.name.clone()),
                command: srv.command.clone(),
            });
        }
        out.parts.push(p);
    }
    out
}

/// The translations of the config parts of `plan` again, for the writer
/// (`plugin_root` is the real store path by now).
pub fn translate_config(
    spec: &dyn PartsClient,
    home: &Path,
    desc: &PluginDescription,
    plan: &ClientPlan,
    plugin_root: &str,
) -> Vec<(PartPlan, ConfigTranslation)> {
    let mut out = Vec::new();
    let hooks = spec.hooks(home, desc, plugin_root);
    for p in plan
        .parts
        .iter()
        .filter(|p| p.delivery == PartDelivery::Config)
    {
        let t = match p.kind {
            PartKind::Hook => hooks
                .iter()
                .find(|(e, _, _)| *e == p.name)
                .map(|(_, t, _)| t.clone()),
            PartKind::McpServer => desc
                .mcp_defs
                .iter()
                .rev()
                .find(|d| d.name == p.name)
                .map(|d| spec.mcp(home, &desc.name, d, plugin_root)),
            _ => None,
        };
        if let Some(t @ ConfigTranslation::Write { .. }) = t {
            out.push((p.clone(), t));
        }
    }
    out
}

// -- the engine --------------------------------------------------------------------

pub struct ConfigCtx<'a> {
    pub home: &'a Path,
    /// The plugin's record key (`name@marketplace`): the label of its TOML
    /// block markers, so two plugins of one name never share marker lines.
    pub key: &'a str,
    pub hooks: &'a ConfigHooks,
}

pub struct ConfigHooks {
    /// Called after each edit is written and marked (its index among the edits
    /// of this call).
    pub after_edit: Box<dyn Fn(usize) -> StepHook>,
}

impl ConfigHooks {
    pub fn real() -> Self {
        Self {
            after_edit: Box::new(|_| StepHook::Go),
        }
    }
}

/// What `update_config_deferred` returns for a crash injected by a test: no
/// undo was done.
pub const INJECTED_CRASH: &str = "injected crash";

type Save<'a> = &'a mut dyn FnMut(&ClientRecord, &CreatedLedger) -> anyhow::Result<()>;

fn save_err(e: anyhow::Error) -> String {
    format!("Scenery could not save its record, so nothing was changed: {e:#}")
}

enum Wr {
    /// Something is there now; nothing was changed.
    Taken,
    Other(String),
}

fn other(m: impl Into<String>) -> Wr {
    Wr::Other(m.into())
}

fn tag_of(part: &PartPlan) -> String {
    match part.kind {
        PartKind::McpServer => format!("mcp:{}", part.key.as_deref().unwrap_or(&part.name)),
        PartKind::Hook => format!("hook:{}", part.name),
        _ => format!("part:{}", part.name),
    }
}

/// One planned write.
struct Item {
    file: PathBuf,
    tag: String,
    out: ConfigOut,
}

fn items_of(outs: &[(PartPlan, ConfigTranslation)]) -> Vec<Item> {
    let mut v = Vec::new();
    for (part, t) in outs {
        let ConfigTranslation::Write { outs, .. } = t else {
            continue;
        };
        if part.delivery != PartDelivery::Config {
            continue;
        }
        for o in outs {
            v.push(Item {
                file: out_file(o).to_path_buf(),
                tag: tag_of(part),
                out: o.clone(),
            });
        }
    }
    v
}

type Tables = Vec<(Vec<String>, toml_edit::Table)>;

/// The edits of one file, in plan order.
struct Group {
    file: PathBuf,
    edits: Vec<ConfigEdit>,
    /// The tables of this file's one TOML block (same order as in its edit).
    tables: Vec<(Vec<String>, toml_edit::Table)>,
}

fn new_edit(file: &Path, part: Option<String>, op: EditOp) -> ConfigEdit {
    ConfigEdit {
        file: s(file),
        created_file: false,
        op,
        part,
        written: false,
        off: false,
        next: None,
    }
}

fn groups_of(items: &[Item]) -> Vec<Group> {
    let mut gs: Vec<Group> = Vec::new();
    for it in items {
        let gi = match gs.iter().position(|g| g.file == it.file) {
            Some(i) => i,
            None => {
                gs.push(Group {
                    file: it.file.clone(),
                    edits: Vec::new(),
                    tables: Vec::new(),
                });
                gs.len() - 1
            }
        };
        let g = &mut gs[gi];
        match &it.out {
            ConfigOut::Member { path, value, .. } => {
                g.edits.push(new_edit(
                    &it.file,
                    Some(it.tag.clone()),
                    EditOp::InsertMember {
                        path: path.clone(),
                        value: value.clone(),
                        created_parents: 0,
                    },
                ));
            }
            ConfigOut::Element { path, value, .. } => g.edits.push(new_edit(
                &it.file,
                Some(it.tag.clone()),
                EditOp::AppendElement {
                    path: path.clone(),
                    value: value.clone(),
                },
            )),
            ConfigOut::Table { table, value, .. } => {
                g.tables.push((table.clone(), value.clone()));
                let at = g
                    .edits
                    .iter()
                    .position(|e| matches!(e.op, EditOp::TomlBlock { .. }));
                let tv = (table.clone(), toml_block::table_json(value));
                match at {
                    Some(i) => {
                        if let EditOp::TomlBlock { tables, .. } = &mut g.edits[i].op {
                            tables.push(tv);
                        }
                        let part = g.edits[i].part.take().unwrap_or_default();
                        g.edits[i].part = Some(format!("{part},{}", it.tag));
                    }
                    None => g.edits.push(new_edit(
                        &it.file,
                        Some(it.tag.clone()),
                        EditOp::TomlBlock {
                            text: String::new(),
                            tables: vec![tv],
                        },
                    )),
                }
            }
        }
    }
    gs
}

// -- file state and bookkeeping -----------------------------------------------------

enum FileState {
    Absent,
    Blank(Vec<u8>),
    Existing(String),
}

fn file_state(path: &Path, lbl: &str) -> Result<FileState, String> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(FileState::Absent),
        Err(e) => return Err(EditError::Io(e.to_string()).message(lbl)),
        Ok(m) if m.file_type().is_symlink() => return Err(EditError::Symlink.message(lbl)),
        Ok(_) => {}
    }
    let bytes = fs::read(path).map_err(|e| EditError::Io(e.to_string()).message(lbl))?;
    let text = String::from_utf8(bytes.clone()).map_err(|_| EditError::NotUtf8.message(lbl))?;
    Ok(if text.trim().is_empty() {
        FileState::Blank(bytes)
    } else {
        FileState::Existing(text)
    })
}

/// Note in the ledger that Scenery is about to create the file (or fill the
/// blank one) and say whether it creates it.
fn note_file(ed: &mut ConfigEdit, state: &FileState, ledger: &mut CreatedLedger) {
    ed.created_file = matches!(state, FileState::Absent);
    match state {
        FileState::Absent => {
            ledger.files.insert(ed.file.clone());
        }
        FileState::Blank(b) => {
            ledger
                .blanks
                .entry(ed.file.clone())
                .or_insert_with(|| b.clone());
        }
        FileState::Existing(_) => {}
    }
}

/// An edit that will not be written after all: undo what `prepare` noted in
/// the ledger (only for what is not in the file).
fn unprepare(ed: &ConfigEdit, ledger: &mut CreatedLedger) {
    let file = Path::new(&ed.file);
    if ed.created_file && fs::symlink_metadata(file).is_err() {
        ledger.files.remove(&ed.file);
    }
    let EditOp::InsertMember {
        path,
        created_parents,
        ..
    } = &ed.op
    else {
        return;
    };
    let last = path.len().saturating_sub(1);
    for idx in last.saturating_sub(*created_parents)..last {
        if matches!(read_member(file, &strs(&path[..=idx])), Ok(None)) {
            ledger
                .members
                .remove(&(ed.file.clone(), path[..=idx].to_vec()));
        }
    }
}

fn reconcile(ed: &mut ConfigEdit, created_file: bool, ledger: &mut CreatedLedger) {
    if ed.created_file && !created_file {
        ledger.files.remove(&ed.file);
        ed.created_file = false;
    } else if !ed.created_file && created_file {
        ledger.files.insert(ed.file.clone());
        ed.created_file = true;
    }
}

/// Before writing a JSON edit: what it creates, noted in the edit and the
/// ledger (the caller saves, then writes).
fn prepare_json(home: &Path, ed: &mut ConfigEdit, ledger: &mut CreatedLedger) -> Result<(), Wr> {
    let file = PathBuf::from(&ed.file);
    let lbl = mask(home, &file);
    let state = file_state(&file, &lbl).map_err(Wr::Other)?;
    let (path, value, elem) = match &ed.op {
        EditOp::InsertMember { path, value, .. } => (path.clone(), value.clone(), false),
        EditOp::AppendElement { path, value } => (path.clone(), value.clone(), true),
        EditOp::TomlBlock { .. } => return Err(other("not a JSON edit")),
    };
    if path.is_empty() {
        return Err(other("an edit has no path"));
    }
    let p = strs(&path);
    let last = path.len() - 1;
    let (cp, leaf_new) = match &state {
        FileState::Existing(text) => {
            let ins = |v: &Value| {
                edit_text(text, &MemberEdit::Insert { path: &p, value: v })
                    .map(|(_, o)| o.created_parents)
            };
            if elem {
                match read_member(&file, &p) {
                    Err(e) => return Err(other(e.message(&lbl))),
                    Ok(Some(Value::Array(_))) => (0, false),
                    Ok(Some(_)) => {
                        return Err(other(
                            EditError::NotAnArray(path[last].clone()).message(&lbl),
                        ))
                    }
                    Ok(None) => (
                        ins(&json!([value])).map_err(|e| other(e.message(&lbl)))?,
                        true,
                    ),
                }
            } else {
                match ins(&value) {
                    Ok(cp) => (cp, false),
                    Err(EditError::Exists(_)) => return Err(Wr::Taken),
                    Err(e) => return Err(other(e.message(&lbl))),
                }
            }
        }
        _ => (last, elem),
    };
    note_file(ed, &state, ledger);
    for idx in last - cp..last {
        ledger
            .members
            .insert((ed.file.clone(), path[..=idx].to_vec()));
    }
    if leaf_new {
        ledger.members.insert((ed.file.clone(), path.clone()));
    }
    if let EditOp::InsertMember {
        created_parents, ..
    } = &mut ed.op
    {
        *created_parents = cp;
    }
    Ok(())
}

fn do_json(home: &Path, ed: &mut ConfigEdit, ledger: &mut CreatedLedger) -> Result<(), Wr> {
    let file = PathBuf::from(&ed.file);
    let lbl = mask(home, &file);
    let outcome = match ed.op.clone() {
        EditOp::InsertMember { path, value, .. } => edit_file(
            &file,
            &MemberEdit::Insert {
                path: &strs(&path),
                value: &value,
            },
            true,
            &|_| {},
        ),
        EditOp::AppendElement { path, value } => {
            let p = strs(&path);
            match read_member(&file, &p) {
                Ok(Some(Value::Array(_))) => edit_file(
                    &file,
                    &MemberEdit::Append {
                        path: &p,
                        value: &value,
                    },
                    true,
                    &|_| {},
                ),
                Ok(None) => edit_file(
                    &file,
                    &MemberEdit::Insert {
                        path: &p,
                        value: &json!([value]),
                    },
                    true,
                    &|_| {},
                ),
                Ok(Some(_)) => Err(EditError::NotAnArray(
                    path.last().cloned().unwrap_or_default(),
                )),
                Err(e) => Err(e),
            }
        }
        EditOp::TomlBlock { .. } => return Err(other("not a JSON edit")),
    };
    match outcome {
        Ok(o) => {
            reconcile(ed, o.created_file, ledger);
            Ok(())
        }
        Err(EditError::Exists(_)) => Err(Wr::Taken),
        Err(e) => Err(other(e.message(&lbl))),
    }
}

/// Drop the tables the file already holds (and ones that cannot be added);
/// returns the taken ones.
fn prune_tables(
    home: &Path,
    file: &Path,
    tbls: &mut Vec<(Vec<String>, toml_edit::Table)>,
) -> Result<Vec<Vec<String>>, String> {
    let lbl = mask(home, file);
    let state = toml_block::read(file).map_err(|e| e.message(&lbl))?;
    let mut taken = Vec::new();
    if let TomlState::Text(t) = &state {
        tbls.retain(|(p, _)| match toml_block::taken(t, p) {
            Ok(true) => {
                taken.push(p.clone());
                false
            }
            _ => true,
        });
        if !tbls.is_empty() {
            let paths: Vec<Vec<String>> = tbls.iter().map(|(p, _)| p.clone()).collect();
            toml_block::can_append(t, &paths).map_err(|e| e.message(&lbl))?;
        }
    }
    Ok(taken)
}

/// The block and table paths of a recorded block, read back from its text.
fn block_from_text(text: &str) -> Option<Block> {
    let mut begin = None;
    let mut end = None;
    let mut body = String::new();
    for l in text.lines() {
        let t = l.trim();
        if t.starts_with("# >>> scenery plugin ") && begin.is_none() {
            begin = Some(t.to_string());
        } else if t.starts_with("# <<< scenery plugin ") {
            end = Some(t.to_string());
        } else if begin.is_some() && end.is_none() && t != toml_block::ADDED_BY {
            body.push_str(l);
            body.push('\n');
        }
    }
    Some(Block {
        begin: begin?,
        end: end?,
        body,
    })
}

fn json_to_toml(v: &Value) -> Option<toml_edit::Value> {
    use toml_edit::{Array, InlineTable};
    Some(match v {
        Value::String(x) => x.as_str().into(),
        Value::Bool(b) => (*b).into(),
        Value::Number(n) => match n.as_i64() {
            Some(i) => i.into(),
            None => n.as_f64()?.into(),
        },
        Value::Array(a) => {
            let mut arr = Array::new();
            for x in a {
                arr.push(json_to_toml(x)?);
            }
            arr.into()
        }
        Value::Object(m) => {
            let mut t = InlineTable::new();
            for (k, x) in m {
                t.insert(k, json_to_toml(x)?);
            }
            t.into()
        }
        Value::Null => return None,
    })
}

fn json_to_table(v: &Value) -> Option<toml_edit::Table> {
    let mut t = toml_edit::Table::new();
    for (k, x) in v.as_object()? {
        t.insert(k, toml_edit::Item::Value(json_to_toml(x)?));
    }
    Some(t)
}

/// Write one edit of the record at `idx`: prepare, save, write, mark, save.
/// A TOML edit is written from `block` (its table paths alongside).
fn put_edit(
    home: &Path,
    rec: &mut ClientRecord,
    idx: usize,
    block: Option<(Block, Vec<Vec<String>>)>,
    ledger: &mut CreatedLedger,
    save: Save,
) -> Result<(), Wr> {
    let to_wr = |e: anyhow::Error| Wr::Other(save_err(e));
    if matches!(rec.edits[idx].op, EditOp::TomlBlock { .. }) {
        let (blk, paths) = block.ok_or_else(|| other("a TOML edit has no block"))?;
        let file = PathBuf::from(&rec.edits[idx].file);
        let lbl = mask(home, &file);
        let state = toml_block::read(&file).map_err(|e| other(e.message(&lbl)))?;
        {
            let ed = &mut rec.edits[idx];
            note_file(
                ed,
                &match &state {
                    TomlState::Absent => FileState::Absent,
                    TomlState::Blank(b) => FileState::Blank(b.clone()),
                    TomlState::Text(t) => FileState::Existing(t.clone()),
                },
                ledger,
            );
            if let EditOp::TomlBlock { text, .. } = &mut ed.op {
                *text = toml_block::preview(&state, &blk);
            }
        }
        save(rec, ledger).map_err(to_wr)?;
        match toml_block::append(&file, &blk, &paths, true) {
            Ok(ap) => {
                let ed = &mut rec.edits[idx];
                reconcile(ed, ap.created_file, ledger);
                if let EditOp::TomlBlock { text, .. } = &mut ed.op {
                    *text = ap.text;
                }
            }
            Err(toml_block::TomlError::NotAPlainTable(_)) => return Err(Wr::Taken),
            Err(e) => return Err(other(e.message(&lbl))),
        }
    } else {
        prepare_json(home, &mut rec.edits[idx], ledger)?;
        save(rec, ledger).map_err(to_wr)?;
        do_json(home, &mut rec.edits[idx], ledger)?;
        seed_created_file(home, rec, idx, ledger, save);
    }
    rec.edits[idx].written = true;
    save(rec, ledger).map_err(to_wr)
}

/// A JSON file this edit just created gets the member its client requires
/// (Cursor: `version: 1`), recorded in the ledger first so it goes with the
/// file; a file that already existed never gets one. Best effort: the edit
/// itself is already in.
fn seed_created_file(
    home: &Path,
    rec: &mut ClientRecord,
    idx: usize,
    ledger: &mut CreatedLedger,
    save: Save,
) {
    let ed = &rec.edits[idx];
    if !ed.created_file {
        return;
    }
    let file = PathBuf::from(&ed.file);
    let Some((name, value)) =
        super::parts_client(rec.client).and_then(|c| c.created_file_seed(home, &file))
    else {
        return;
    };
    if !matches!(read_member(&file, &[name]), Ok(None)) {
        return;
    }
    ledger.seeded_version.insert(s(&file));
    if save(rec, ledger).is_err() {
        return;
    }
    let _ = edit_file(
        &file,
        &MemberEdit::Insert {
            path: &[name],
            value: &value,
        },
        false,
        &|_| {},
    );
}

fn mark_taken(rec: &mut ClientRecord, parts: &BTreeMap<String, PartPlan>, tag: &str) {
    let Some(p) = parts.get(tag) else { return };
    rec.delivered
        .retain(|d| !(d.kind == p.kind && d.name == p.name && d.delivery == PartDelivery::Config));
    if !rec
        .skipped
        .iter()
        .any(|d| d.kind == p.kind && d.name == p.name)
    {
        let mut sp = skipped_part(p.kind, &p.name, SkipReason::NameTaken, None);
        sp.key = p.key.clone();
        sp.path = p.path.clone();
        rec.skipped.push(sp);
    }
    rec.status = "partial".into();
}

// -- apply ----------------------------------------------------------------------------

/// Write the config parts of one client. Every edit is recorded (and `save`
/// called) before it is written and marked written after; an entry that
/// appeared meanwhile is skipped `name_taken`; any other error undoes every
/// edit of this call.
pub fn apply_config(
    ctx: &ConfigCtx,
    spec: &dyn PartsClient,
    _plan: &ClientPlan,
    outs: &[(PartPlan, ConfigTranslation)],
    rec: &mut ClientRecord,
    ledger: &mut CreatedLedger,
    save: &mut dyn FnMut(&ClientRecord, &CreatedLedger) -> anyhow::Result<()>,
) -> Result<(), ApplyError> {
    let home = norm_home(ctx.home);
    let items = items_of(outs);
    if items.is_empty() {
        return Ok(());
    }
    let allowed = spec.config_files(&home);
    if let Some(it) = items.iter().find(|i| !allowed.contains(&i.file)) {
        return Err(failed(format!(
            "{} is not a config file Scenery edits for this client.",
            mask(&home, &it.file)
        )));
    }
    let plugin = rec.plugin.clone().unwrap_or_else(|| "plugin".into());
    let parts: BTreeMap<String, PartPlan> =
        outs.iter().map(|(p, _)| (tag_of(p), p.clone())).collect();
    let start = rec.edits.len();
    let mut count = 0usize;
    let r = apply_groups(
        ctx,
        &home,
        &parts,
        groups_of(&items),
        rec,
        ledger,
        save,
        &mut count,
    );
    match r {
        Ok(()) => {}
        Err(ApplyError::Failed { message }) => {
            let mut edits = rec.edits.split_off(start.min(rec.edits.len()));
            let mut errors = Vec::new();
            remove_edits(
                &home,
                spec,
                &plugin,
                &mut edits,
                ledger,
                &mut Vec::new(),
                &mut errors,
            );
            rec.edits.extend(edits);
            let _ = save(rec, ledger);
            return Err(failed(if errors.is_empty() {
                message
            } else {
                format!("{message} {}", errors.join(" "))
            }));
        }
        Err(e) => return Err(e),
    }
    for (p, _) in outs {
        let tag = tag_of(p);
        let skipped = rec
            .skipped
            .iter()
            .any(|d| d.kind == p.kind && d.name == p.name);
        let have = rec
            .delivered
            .iter()
            .any(|d| d.kind == p.kind && d.name == p.name && d.delivery == PartDelivery::Config);
        if !skipped && !have && parts.contains_key(&tag) {
            rec.delivered.push(p.clone());
        }
    }
    save(rec, ledger).map_err(|e| failed(save_err(e)))
}

#[allow(clippy::too_many_arguments)]
fn apply_groups(
    ctx: &ConfigCtx,
    home: &Path,
    parts: &BTreeMap<String, PartPlan>,
    groups: Vec<Group>,
    rec: &mut ClientRecord,
    ledger: &mut CreatedLedger,
    save: Save,
    count: &mut usize,
) -> Result<(), ApplyError> {
    for mut g in groups {
        let base = rec.edits.len();
        let n = g.edits.len();
        rec.edits.extend(g.edits.clone());
        save(rec, ledger).map_err(|e| failed(save_err(e)))?;
        let mut pos = base;
        for _ in 0..n {
            let is_toml = matches!(rec.edits[pos].op, EditOp::TomlBlock { .. });
            let mut block = None;
            if is_toml {
                // The table list is pruned first; what the file already holds
                // is not ours to write.
                let taken = prune_tables(home, &g.file, &mut g.tables).map_err(failed)?;
                for t in &taken {
                    mark_taken(
                        rec,
                        parts,
                        &format!("mcp:{}", t.last().cloned().unwrap_or_default()),
                    );
                }
                if let EditOp::TomlBlock { tables, .. } = &mut rec.edits[pos].op {
                    tables.retain(|(p, _)| !taken.contains(p));
                }
                if g.tables.is_empty() {
                    let gone = rec.edits.remove(pos);
                    unprepare(&gone, ledger);
                    save(rec, ledger).map_err(|e| failed(save_err(e)))?;
                    continue;
                }
                let paths: Vec<Vec<String>> = g.tables.iter().map(|(p, _)| p.clone()).collect();
                block = Some((toml_block::render(ctx.key, &g.tables), paths));
            }
            match put_edit(home, rec, pos, block, ledger, save) {
                Ok(()) => {}
                Err(Wr::Taken) => {
                    let gone = rec.edits.remove(pos);
                    unprepare(&gone, ledger);
                    for tag in gone.part.as_deref().unwrap_or("").split(',') {
                        mark_taken(rec, parts, tag);
                    }
                    save(rec, ledger).map_err(|e| failed(save_err(e)))?;
                    continue;
                }
                Err(Wr::Other(m)) => return Err(failed(m)),
            }
            pos += 1;
            let i = *count;
            *count += 1;
            match (ctx.hooks.after_edit)(i) {
                StepHook::Go => {}
                StepHook::Fail => return Err(failed(format!("Injected failure after edit {i}."))),
                StepHook::Crash => return Err(ApplyError::Crash),
            }
        }
    }
    Ok(())
}

// -- remove ---------------------------------------------------------------------------

fn aside_slug(plugin: &str, client: ClientId, kind: &str, name: &str) -> String {
    format!(
        "{}-{}-{}-{}",
        slug_part(plugin),
        client_word(client),
        kind,
        slug_part(name)
    )
}

/// `("mcp" | "hook", name)` of an edit's part tag, else the last path step.
fn part_of_edit(ed: &ConfigEdit) -> (&'static str, String) {
    let tag = ed
        .part
        .as_deref()
        .unwrap_or("")
        .split(',')
        .next()
        .unwrap_or("");
    if let Some(n) = tag.strip_prefix("hook:") {
        return ("hook", n.to_string());
    }
    let n = tag
        .strip_prefix("mcp:")
        .map(str::to_string)
        .or_else(|| match &ed.op {
            EditOp::InsertMember { path, .. } | EditOp::AppendElement { path, .. } => {
                path.last().cloned()
            }
            EditOp::TomlBlock { tables, .. } => tables.first().and_then(|t| t.0.last().cloned()),
        });
    let kind = if matches!(ed.op, EditOp::AppendElement { .. }) {
        "hook"
    } else {
        "mcp"
    };
    (kind, n.unwrap_or_default())
}

fn strings_in(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(x) => out.push(x.clone()),
        Value::Array(a) => a.iter().for_each(|x| strings_in(x, out)),
        Value::Object(m) => m.values().for_each(|x| strings_in(x, out)),
        _ => {}
    }
}

/// `/market/plugins/<marketplace>/<name>` as it appears in the commands of a
/// recorded value (Scenery's own copy of the plugin).
fn store_needles(v: &Value) -> BTreeSet<String> {
    const MARK: &str = "/market/plugins/";
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    let mut all = Vec::new();
    strings_in(v, &mut all);
    let mut out = BTreeSet::new();
    for t in all {
        let Some(i) = t.find(MARK) else { continue };
        let rest = &t[i + MARK.len()..];
        let m: String = rest.chars().take_while(|c| plain(*c)).collect();
        let after = &rest[m.len()..];
        let Some(after) = after.strip_prefix('/') else {
            continue;
        };
        let n: String = after.chars().take_while(|c| plain(*c)).collect();
        if !m.is_empty() && !n.is_empty() {
            out.insert(format!("{MARK}{m}/{n}"));
        }
    }
    out
}

fn mentions(v: &Value, needle: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    let mut all = Vec::new();
    strings_in(v, &mut all);
    all.iter().any(|t| {
        t.match_indices(needle)
            .any(|(i, _)| !t[i + needle.len()..].chars().next().is_some_and(plain))
    })
}

/// The elements of `arr` that are Scenery's though they differ from `value`:
/// they name Scenery's copy of the plugin. A recorded value with no such path
/// has no fallback (a user's element with the same command is the user's).
fn candidates(arr: &[Value], value: &Value, sibs: &[Value]) -> Vec<Value> {
    let needles = store_needles(value);
    arr.iter()
        .filter(|e| !sibs.contains(e))
        .filter(|e| needles.iter().any(|n| mentions(e, n)))
        .cloned()
        .collect()
}

/// The element of `arr` that is this edit's: the recorded value, else one
/// that names Scenery's copy of the plugin (an edited one) and is not a
/// sibling edit's own value.
pub(crate) fn edited_element(arr: &[Value], ed: &ConfigEdit, all: &[ConfigEdit]) -> Option<Value> {
    let EditOp::AppendElement { value, .. } = &ed.op else {
        return None;
    };
    if arr.contains(value) {
        return Some(value.clone());
    }
    candidates(arr, value, &sibling_values(all, ed))
        .into_iter()
        .next()
}

/// The values (recorded and next) of the OTHER hook-element edits of the same
/// record on the same file and path: an element equal to one of them belongs
/// to that edit, never to this one's fuzzy match.
fn sibling_values(all: &[ConfigEdit], ed: &ConfigEdit) -> Vec<Value> {
    let EditOp::AppendElement { path, .. } = &ed.op else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for o in all {
        if o.file != ed.file || o.op == ed.op {
            continue;
        }
        for op in std::iter::once(&o.op).chain(o.next.iter()) {
            if let EditOp::AppendElement { path: p, value } = op {
                if p == path {
                    out.push(value.clone());
                }
            }
        }
    }
    out
}

/// The value of the table at `path` in `text`, as JSON.
fn table_value(text: &str, path: &[String]) -> Option<Value> {
    let doc: toml_edit::DocumentMut = text.parse().ok()?;
    let mut cur: &dyn toml_edit::TableLike = doc.as_table();
    for (i, k) in path.iter().enumerate() {
        let item = cur.get(k)?;
        if i + 1 == path.len() {
            return Some(toml_block::item_json(item));
        }
        cur = item.as_table_like()?;
    }
    None
}

fn aside_json(
    home: &Path,
    slug: &str,
    file_name: &str,
    v: &Value,
    set_aside: &mut Vec<String>,
) -> Result<String, String> {
    let body = serde_json::to_vec_pretty(v).map_err(|e| e.to_string())?;
    let kept = set_aside_bytes(home, slug, file_name, &body).map_err(|e| format!("{e:#}"))?;
    set_aside.push(s(&kept));
    Ok(s(&kept))
}

/// What the user had in place of Scenery's entry, saved to `kept` before the
/// entry was taken out (so a rollback can put it back).
struct UserCopy {
    kept: String,
    what: CopyOf,
}

enum CopyOf {
    Member(Value),
    Element(Value),
    /// A TOML table: its path and its text.
    Table(Vec<String>, String),
}

/// The table at `path` of a text that holds just that table.
fn table_from_body(body: &str, path: &[String]) -> Option<toml_edit::Table> {
    let doc: toml_edit::DocumentMut = body.parse().ok()?;
    let mut cur = doc.as_table();
    for k in path {
        cur = cur.get(k)?.as_table()?;
    }
    Some(cur.clone())
}

/// Take one recorded edit out of its file (an entry equal to the recorded or
/// the next value goes; a differing one is set aside first when the edit was
/// written and left alone when it was not; an absent one is done), then
/// whatever Scenery made around it that is empty again.
#[allow(clippy::too_many_arguments)]
fn remove_edit(
    home: &Path,
    allowed: &[PathBuf],
    client: ClientId,
    plugin: &str,
    ed: &ConfigEdit,
    all: &[ConfigEdit],
    ledger: &mut CreatedLedger,
    set_aside: &mut Vec<String>,
) -> Result<Vec<UserCopy>, String> {
    if !allowed.iter().any(|a| a == Path::new(&ed.file)) {
        return Err(
            "A Scenery record names a file Scenery does not edit, so it was left alone.".into(),
        );
    }
    let file = Path::new(&ed.file);
    let lbl = mask(home, file);
    let (kind, name) = part_of_edit(ed);
    let slug = aside_slug(plugin, client, kind, &name);
    let mut copies: Vec<UserCopy> = Vec::new();
    let settled = |r: Result<(), String>, copies: Vec<UserCopy>| r.map(|()| copies);
    match &ed.op {
        EditOp::InsertMember { path, value, .. } => {
            let p = strs(path);
            let next = match &ed.next {
                Some(EditOp::InsertMember {
                    path: np,
                    value: nv,
                    ..
                }) if np == path => Some(nv),
                _ => None,
            };
            if let Some(v) = read_member(file, &p).map_err(|e| e.message(&lbl))? {
                if &v == value || next == Some(&v) {
                    remove_member(file, &p).map_err(|e| e.message(&lbl))?;
                } else if ed.written {
                    let key = path.last().cloned().unwrap_or_default();
                    let kept = aside_json(
                        home,
                        &slug,
                        &format!("{key}.json"),
                        &json!({ key.clone(): v.clone() }),
                        set_aside,
                    )?;
                    copies.push(UserCopy {
                        kept,
                        what: CopyOf::Member(v),
                    });
                    remove_member(file, &p).map_err(|e| e.message(&lbl))?;
                }
            }
            settled(
                settle_after_remove(&ed.file, path, ledger, "hooks", &lbl),
                copies,
            )
        }
        EditOp::AppendElement { path, value } => {
            let p = strs(path);
            if let Some(arr) = elements_at(file, &p).map_err(|e| e.message(&lbl))? {
                let next = match &ed.next {
                    Some(EditOp::AppendElement {
                        path: np,
                        value: nv,
                    }) if np == path => Some(nv),
                    _ => None,
                };
                let mut targets: Vec<Value> = Vec::new();
                if arr.contains(value) {
                    targets.push(value.clone());
                } else if let Some(n) = next.filter(|n| arr.contains(n)) {
                    targets.push(n.clone());
                } else if ed.written {
                    let c = candidates(&arr, value, &sibling_values(all, ed));
                    // How many of this record's written edits on this path
                    // were not found unchanged: that many edited elements
                    // can be Scenery's.
                    let unaccounted = all
                        .iter()
                        .filter(|o| o.written && !o.off && o.file == ed.file)
                        .filter(|o| {
                            let vals = std::iter::once(&o.op).chain(o.next.iter()).filter_map(
                                |op| match op {
                                    EditOp::AppendElement {
                                        path: op_path,
                                        value,
                                    } if op_path == path => Some(value),
                                    _ => None,
                                },
                            );
                            let mut vals = vals.peekable();
                            vals.peek().is_some() && !vals.any(|v| arr.contains(v))
                        })
                        .count();
                    if !c.is_empty() && c.len() <= unaccounted {
                        for (n, el) in c.iter().enumerate() {
                            let file_name = if c.len() == 1 {
                                format!("hook-{name}.json")
                            } else {
                                format!("hook-{name}-{}.json", n + 1)
                            };
                            let kept = aside_json(home, &slug, &file_name, el, set_aside)?;
                            copies.push(UserCopy {
                                kept,
                                what: CopyOf::Element(el.clone()),
                            });
                            targets.push(el.clone());
                        }
                    } else if !c.is_empty() {
                        let note = format!(
                            "{NOTE_PREFIX}{lbl} holds {} entries that look like Scenery's {name} hook but Scenery has no record of them, so they were left alone.",
                            c.len()
                        );
                        if !set_aside.contains(&note) {
                            set_aside.push(note);
                        }
                    }
                }
                for t in targets {
                    edit_file(
                        file,
                        &MemberEdit::RemoveElement {
                            path: &p,
                            value: &t,
                        },
                        false,
                        &|_| {},
                    )
                    .map_err(|e| e.message(&lbl))?;
                }
            }
            // The array itself counts as a parent Scenery may have made.
            let mut full = path.clone();
            full.push(String::new());
            settled(
                settle_after_remove(&ed.file, &full, ledger, "hooks", &lbl),
                copies,
            )
        }
        EditOp::TomlBlock { text, tables } => {
            let TomlState::Text(cur) = toml_block::read(file).map_err(|e| e.message(&lbl))? else {
                return settled(tidy_toml(file, ledger, &lbl), copies);
            };
            let next_tables: &[(Vec<String>, Value)] = match &ed.next {
                Some(EditOp::TomlBlock { tables, .. }) => tables,
                _ => &[],
            };
            let mut list: Vec<(Vec<String>, Value)> = Vec::new();
            for (p, rec_v) in tables.iter().chain(next_tables.iter()) {
                let Some(now) = table_value(&cur, p) else {
                    continue;
                };
                let is_next = next_tables.iter().any(|(np, nv)| np == p && *nv == now);
                if &now == rec_v || is_next {
                    if !list.iter().any(|(lp, _)| lp == p) {
                        list.push((p.clone(), now));
                    }
                } else if ed.written && !list.iter().any(|(lp, _)| lp == p) {
                    // Edited: the recorded value differs, so it is set aside.
                    list.push((p.clone(), rec_v.clone()));
                }
            }
            if list.is_empty() {
                return settled(tidy_toml(file, ledger, &lbl), copies);
            }
            let mut aside_err: Option<String> = None;
            let r = {
                let mut cb = |table: &str, body: &str| -> anyhow::Result<()> {
                    let key = table.rsplit('.').next().unwrap_or(table).to_string();
                    let slug = aside_slug(plugin, client, "mcp", &key);
                    match set_aside_bytes(home, &slug, &format!("{key}.toml"), body.as_bytes()) {
                        Ok(kept) => {
                            set_aside.push(s(&kept));
                            if let Some((p, _)) = list.iter().find(|(p, _)| p.join(".") == table) {
                                copies.push(UserCopy {
                                    kept: s(&kept),
                                    what: CopyOf::Table(p.clone(), body.to_string()),
                                });
                            }
                            Ok(())
                        }
                        Err(e) => {
                            aside_err = Some(format!("{e:#}"));
                            Err(e)
                        }
                    }
                };
                toml_block::remove(file, text, &list, ed.written, &mut cb)
            };
            let removed = match r {
                Ok(r) => r,
                Err(e) => return Err(aside_err.unwrap_or_else(|| e.message(&lbl))),
            };
            if ed.written && !removed.kept.is_empty() {
                let names: Vec<String> = removed.kept.iter().map(|t| t.join(".")).collect();
                return Err(format!(
                    "{lbl} still holds the `{}` table that Scenery added; Scenery keeps its record of it until it can be taken out.",
                    names.join("`, `")
                ));
            }
            settled(tidy_toml(file, ledger, &lbl), copies)
        }
    }
}

fn tidy_toml(file: &Path, ledger: &mut CreatedLedger, lbl: &str) -> Result<(), String> {
    let f = s(file);
    let blank = ledger.blanks.get(&f).cloned();
    let done = toml_block::tidy(file, ledger.files.contains(&f), blank.as_deref())
        .map_err(|e| e.message(lbl))?;
    if done {
        ledger.files.remove(&f);
        ledger.blanks.remove(&f);
    }
    Ok(())
}

/// Every edit in reverse; the ones taken out leave the list, the ones that
/// could not be taken out stay (their error is pushed).
fn remove_edits(
    home: &Path,
    spec: &dyn PartsClient,
    plugin: &str,
    edits: &mut Vec<ConfigEdit>,
    ledger: &mut CreatedLedger,
    set_aside: &mut Vec<String>,
    errors: &mut Vec<String>,
) {
    let allowed = spec.config_files(home);
    let mut kept: Vec<ConfigEdit> = Vec::new();
    let all = edits.clone();
    for (i, ed) in std::mem::take(edits).into_iter().enumerate().rev() {
        // An `off` edit is out of the file; one that equals what was recorded
        // is still taken out (never set aside: a differing entry is not ours).
        let probe = if ed.off {
            ConfigEdit {
                written: false,
                ..ed.clone()
            }
        } else {
            ed.clone()
        };
        if let Err(m) = remove_edit(
            home,
            &allowed,
            spec.client(),
            plugin,
            &probe,
            &all[..=i],
            ledger,
            set_aside,
        ) {
            errors.push(m);
            kept.push(ed);
        }
    }
    kept.reverse();
    *edits = kept;
}

/// Take every config edit of one client out of its files. Edits that could not
/// be taken out stay in the record (and are named in the error).
pub fn remove_config(
    home: &Path,
    spec: &dyn PartsClient,
    plugin: &str,
    rec: &mut ClientRecord,
    ledger: &mut CreatedLedger,
    set_aside: &mut Vec<String>,
) -> Result<(), String> {
    let home = norm_home(home);
    let mut errors = Vec::new();
    remove_edits(
        &home,
        spec,
        plugin,
        &mut rec.edits,
        ledger,
        set_aside,
        &mut errors,
    );
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join(" "))
    }
}

/// Is an edit of the record still out of its file (its name was taken when
/// the plugin was turned on)?
pub fn config_stuck_off(rec: &ClientRecord) -> bool {
    rec.edits.iter().any(|e| e.off)
}

// -- turn off and on -----------------------------------------------------------------

/// The block of an edit that is being put back: its recorded text, or, with
/// no text (an entry that has been off since its name was taken), a block
/// rendered from the recorded values.
fn block_of(
    key: &str,
    text: &str,
    tables: &[(Vec<String>, Value)],
) -> Result<(Block, Vec<Vec<String>>), String> {
    let paths: Vec<Vec<String>> = tables.iter().map(|t| t.0.clone()).collect();
    if !text.is_empty() {
        if let Some(b) = block_from_text(text) {
            return Ok((b, paths));
        }
    }
    let mut tbls = Vec::new();
    for (p, v) in tables {
        let t = json_to_table(v)
            .ok_or_else(|| "A recorded table cannot be written again.".to_string())?;
        tbls.push((p.clone(), t));
    }
    Ok((toml_block::render(key, &tbls), paths))
}

/// Put an edit back that was taken out (its recorded value, no clash check).
/// The edit is recorded as present-but-unconfirmed from the first save on.
fn put_back(
    home: &Path,
    key: &str,
    rec: &mut ClientRecord,
    idx: usize,
    ledger: &mut CreatedLedger,
    save: Save,
) -> Result<(), Wr> {
    let block = match &rec.edits[idx].op {
        EditOp::TomlBlock { text, tables } => Some(block_of(key, text, tables).map_err(Wr::Other)?),
        _ => None,
    };
    rec.edits[idx].off = false;
    rec.edits[idx].written = false;
    put_edit(home, rec, idx, block, ledger, save)
}

/// A name another market plugin's record owns in this file.
fn owned_by_other(other: &[(PathBuf, String)], file: &Path, key: &str) -> bool {
    other.iter().any(|(f, k)| f == file && k == key)
}

/// Turn the config entries off (taken out of the files, the record keeps
/// them) or on (put back; a name the user or another plugin took meanwhile
/// stays off and is returned). `set_aside` lists what an edited entry was
/// saved to. `key` is the plugin's record key (marker label), `other` the
/// `(file, name)` pairs other plugins' records own.
#[allow(clippy::too_many_arguments)]
pub fn set_config_enabled(
    home: &Path,
    spec: &dyn PartsClient,
    key: &str,
    other: &[(PathBuf, String)],
    rec: &mut ClientRecord,
    ledger: &mut CreatedLedger,
    save: Save,
    set_aside: &mut Vec<String>,
    on: bool,
) -> Result<Vec<String>, String> {
    let home = norm_home(home);
    let plugin = rec.plugin.clone().unwrap_or_else(|| "plugin".into());
    let allowed = spec.config_files(&home);
    if !on {
        let mut done: Vec<usize> = Vec::new();
        for i in (0..rec.edits.len()).rev() {
            if rec.edits[i].off {
                continue;
            }
            let ed = rec.edits[i].clone();
            match remove_edit(
                &home,
                &allowed,
                spec.client(),
                &plugin,
                &ed,
                &rec.edits.clone(),
                ledger,
                set_aside,
            ) {
                Ok(_) => {
                    rec.edits[i].off = true;
                    done.push(i);
                    save(rec, ledger).map_err(|e| {
                        format!(
                            "An entry was taken out but Scenery could not save its record: {e:#}"
                        )
                    })?;
                }
                Err(m) => {
                    // Put back what already went out; each is recorded as in
                    // the file again before it is written.
                    let mut stuck = Vec::new();
                    for j in done.iter().rev() {
                        if put_back(&home, key, rec, *j, ledger, &mut *save).is_err() {
                            rec.edits[*j].off = true;
                            rec.edits[*j].written = true;
                            stuck.push(mask(&home, Path::new(&rec.edits[*j].file)));
                        }
                    }
                    let _ = save(rec, ledger);
                    return Err(if stuck.is_empty() {
                        m
                    } else {
                        format!(
                            "{m} Some entries could not be put back: {}.",
                            stuck.join(", ")
                        )
                    });
                }
            }
        }
        return save(rec, ledger).map(|_| Vec::new()).map_err(|e| {
            format!("The plugin was turned off but Scenery could not save its record: {e:#}")
        });
    }
    // On.
    let mut left_off: Vec<String> = Vec::new();
    let mut going: Vec<usize> = Vec::new();
    let mut extra: Vec<ConfigEdit> = Vec::new();
    for i in 0..rec.edits.len() {
        if !rec.edits[i].off {
            continue;
        }
        let ed = rec.edits[i].clone();
        let file = Path::new(&ed.file);
        let lbl = mask(&home, file);
        match &ed.op {
            EditOp::InsertMember { path, .. } => {
                let name = path.last().cloned().unwrap_or_default();
                if owned_by_other(other, file, &name) {
                    left_off.push(name);
                    continue;
                }
                match read_member(file, &strs(path)) {
                    Err(e) => return Err(e.message(&lbl)),
                    Ok(Some(_)) => {
                        left_off.push(name);
                        continue;
                    }
                    Ok(None) => {}
                }
                going.push(i);
            }
            EditOp::AppendElement { .. } => going.push(i),
            EditOp::TomlBlock { tables, .. } => {
                let st = toml_block::read(file).map_err(|e| e.message(&lbl))?;
                let (keep, taken): (Vec<_>, Vec<_>) = tables.iter().cloned().partition(|(p, _)| {
                    let name = p.last().map(String::as_str).unwrap_or_default();
                    !owned_by_other(other, file, name)
                        && !matches!(&st, TomlState::Text(t) if toml_block::taken(t, p).unwrap_or(true))
                });
                for (p, _) in &taken {
                    left_off.push(p.last().cloned().unwrap_or_default());
                }
                if !taken.is_empty() {
                    let mut stay = ed.clone();
                    stay.op = EditOp::TomlBlock {
                        text: String::new(),
                        tables: taken,
                    };
                    extra.push(stay);
                }
                if keep.is_empty() {
                    rec.edits[i].op = EditOp::TomlBlock {
                        text: String::new(),
                        tables: Vec::new(),
                    };
                    continue;
                }
                if keep.len() != tables.len() {
                    // Some names are taken: the rest is rendered again.
                    let (blk, _) = block_of(key, "", &keep)?;
                    rec.edits[i].op = EditOp::TomlBlock {
                        text: toml_block::preview(&st, &blk),
                        tables: keep,
                    };
                }
                going.push(i);
            }
        }
    }
    // Edits whose every table was taken have nothing left to put back.
    let is_empty_block = |e: &ConfigEdit| {
        e.off && matches!(&e.op, EditOp::TomlBlock { tables, .. } if tables.is_empty())
    };
    let mut remap = BTreeMap::new();
    let mut new_edits = Vec::new();
    for (i, e) in rec.edits.iter().enumerate() {
        if !is_empty_block(e) {
            remap.insert(i, new_edits.len());
            new_edits.push(e.clone());
        }
    }
    let going: Vec<usize> = going.iter().filter_map(|i| remap.get(i).copied()).collect();
    rec.edits = new_edits;
    rec.edits.extend(extra);
    save(rec, ledger).map_err(save_err)?;
    let mut put: Vec<usize> = Vec::new();
    for i in going {
        match put_back(&home, key, rec, i, ledger, &mut *save) {
            Ok(()) => put.push(i),
            Err(Wr::Taken) => {
                rec.edits[i].off = true;
                rec.edits[i].written = true;
                left_off.push(part_of_edit(&rec.edits[i]).1);
                let _ = save(rec, ledger);
            }
            Err(Wr::Other(m)) => {
                // Take everything that went back out again; an entry that
                // cannot be taken out stays recorded as in the file.
                let mut stuck = Vec::new();
                let mut redo = put.clone();
                redo.push(i);
                for j in redo.iter().rev() {
                    let ed = ConfigEdit {
                        written: false,
                        ..rec.edits[*j].clone()
                    };
                    match remove_edit(
                        &home,
                        &allowed,
                        spec.client(),
                        &plugin,
                        &ed,
                        &rec.edits.clone(),
                        ledger,
                        &mut Vec::new(),
                    ) {
                        Ok(_) => {
                            rec.edits[*j].off = true;
                            rec.edits[*j].written = true;
                        }
                        Err(e) => stuck.push(format!("{} ({e})", part_of_edit(&rec.edits[*j]).1)),
                    }
                }
                let _ = save(rec, ledger);
                return Err(if stuck.is_empty() {
                    m
                } else {
                    format!(
                        "{m} These entries could not be taken out again and stay recorded as in the file: {}.",
                        stuck.join("; ")
                    )
                });
            }
        }
    }
    save(rec, ledger).map_err(|e| {
        format!("The plugin was turned on but Scenery could not save its record: {e:#}")
    })?;
    left_off.sort();
    left_off.dedup();
    Ok(left_off)
}

// -- update ---------------------------------------------------------------------------

enum Step {
    /// A member replaced in place (`user_prev`: the user's own value that was
    /// there instead of the recorded one; `kept`: where it was saved).
    Replaced {
        idx: usize,
        old: Value,
        user_prev: Option<Value>,
        kept: Option<String>,
        absent: bool,
    },
    Added(usize),
    /// A dropped entry, with what the user had in its place (saved to a
    /// kept copy before it was taken out).
    Removed(usize, Vec<UserCopy>, Present),
}

/// What was in the file when an update dropped an entry: a rollback puts
/// back only what was there (an entry the user had deleted stays deleted).
enum Present {
    Whole(bool),
    /// The tables of a TOML edit that were in the file.
    Tables(Vec<Vec<String>>),
}

fn present_before(ed: &ConfigEdit, sibs: &[Value]) -> Present {
    let file = Path::new(&ed.file);
    match &ed.op {
        EditOp::InsertMember { path, .. } => {
            Present::Whole(matches!(read_member(file, &strs(path)), Ok(Some(_))))
        }
        EditOp::AppendElement { path, value } => {
            let next = match &ed.next {
                Some(EditOp::AppendElement { value: nv, .. }) => Some(nv),
                _ => None,
            };
            Present::Whole(match elements_at(file, &strs(path)) {
                Ok(Some(arr)) => {
                    arr.contains(value)
                        || next.is_some_and(|n| arr.contains(n))
                        || !candidates(&arr, value, sibs).is_empty()
                }
                _ => false,
            })
        }
        EditOp::TomlBlock { tables, .. } => {
            let cur = match toml_block::read(file) {
                Ok(TomlState::Text(t)) => t,
                _ => return Present::Tables(Vec::new()),
            };
            Present::Tables(
                tables
                    .iter()
                    .filter(|(p, _)| table_value(&cur, p).is_some())
                    .map(|(p, _)| p.clone())
                    .collect(),
            )
        }
    }
}

/// What an update that is not final yet can still do: put every entry back
/// ([`ConfigUndo::rollback`]) or make the update final ([`ConfigUndo::commit`]).
#[must_use]
pub struct ConfigUndo {
    home: PathBuf,
    plugin: String,
    key: String,
    client: ClientId,
    allowed: Vec<PathBuf>,
    steps: Vec<Step>,
    before: Vec<ConfigEdit>,
    aside: Vec<String>,
}

impl ConfigUndo {
    /// Put a dropped entry back as the USER had it (their copy, not Scenery's
    /// old value); an entry that was not in the file when it was dropped
    /// stays out. `Err` when something that was there could not be put back.
    fn put_dropped(
        &self,
        ed: &ConfigEdit,
        copies: &[UserCopy],
        present: &Present,
        rec: &ClientRecord,
        ledger: &mut CreatedLedger,
        save_ledger: &mut dyn FnMut(&CreatedLedger) -> anyhow::Result<()>,
    ) -> Result<(), ()> {
        // A put-back that creates a file records it in the ledger first, like
        // every other path.
        let mut save =
            |_: &ClientRecord, l: &CreatedLedger| -> anyhow::Result<()> { save_ledger(l) };
        let mut tmp = rec.clone();
        tmp.edits = vec![ed.clone()];
        match (&ed.op, present) {
            (EditOp::TomlBlock { tables, .. }, Present::Tables(live)) => {
                let keep: Vec<(Vec<String>, Value)> = tables
                    .iter()
                    .filter(|(p, _)| live.contains(p))
                    .cloned()
                    .collect();
                if keep.is_empty() {
                    return Ok(());
                }
                if keep.len() == tables.len() && copies.is_empty() {
                    return put_back(&self.home, &self.key, &mut tmp, 0, ledger, &mut save)
                        .map_err(|_| ());
                }
                let mut tbls = Vec::new();
                let mut vals = Vec::new();
                for (p, v) in &keep {
                    let mine = copies.iter().find_map(|c| match &c.what {
                        CopyOf::Table(cp, body) if cp == p => table_from_body(body, p),
                        _ => None,
                    });
                    let t = mine.or_else(|| json_to_table(v)).ok_or(())?;
                    vals.push((p.clone(), toml_block::table_json(&t)));
                    tbls.push((p.clone(), t));
                }
                let paths: Vec<Vec<String>> = tbls.iter().map(|t| t.0.clone()).collect();
                tmp.edits[0].op = EditOp::TomlBlock {
                    text: String::new(),
                    tables: vals,
                };
                tmp.edits[0].off = false;
                tmp.edits[0].written = false;
                let blk = toml_block::render(&self.key, &tbls);
                put_edit(
                    &self.home,
                    &mut tmp,
                    0,
                    Some((blk, paths)),
                    ledger,
                    &mut save,
                )
                .map_err(|_| ())
            }
            (_, Present::Whole(false)) | (EditOp::TomlBlock { .. }, _) => Ok(()),
            (op, Present::Whole(true)) | (op, Present::Tables(_)) => {
                match (op, copies.first().map(|c| &c.what)) {
                    (EditOp::InsertMember { path, .. }, Some(CopyOf::Member(v))) => {
                        tmp.edits[0].op = EditOp::InsertMember {
                            path: path.clone(),
                            value: v.clone(),
                            created_parents: 0,
                        };
                    }
                    (EditOp::AppendElement { path, .. }, Some(CopyOf::Element(v))) => {
                        tmp.edits[0].op = EditOp::AppendElement {
                            path: path.clone(),
                            value: v.clone(),
                        };
                    }
                    _ => {}
                }
                put_back(&self.home, &self.key, &mut tmp, 0, ledger, &mut save).map_err(|_| ())
            }
        }
    }

    /// Put the entries back as they were: new ones out, replaced ones back,
    /// dropped ones in again. Returns what could not be put back.
    pub fn rollback(
        self,
        rec: &mut ClientRecord,
        ledger: &mut CreatedLedger,
        save_ledger: &mut dyn FnMut(&CreatedLedger) -> anyhow::Result<()>,
    ) -> Vec<String> {
        let mut stuck = Vec::new();
        for st in self.steps.iter().rev() {
            match st {
                Step::Added(i) => {
                    let ed = rec.edits[*i].clone();
                    if let Err(m) = remove_edit(
                        &self.home,
                        &self.allowed,
                        self.client,
                        &self.plugin,
                        &ed,
                        &rec.edits.clone(),
                        ledger,
                        &mut Vec::new(),
                    ) {
                        stuck.push(m);
                    }
                }
                Step::Removed(i, copies, present) => {
                    let ed = self.before[*i].clone();
                    match self.put_dropped(&ed, copies, present, rec, ledger, save_ledger) {
                        Ok(()) => {
                            for c in copies {
                                let _ = fs::remove_file(&c.kept);
                                if let Some(d) = Path::new(&c.kept).parent() {
                                    let _ = fs::remove_dir(d);
                                }
                            }
                        }
                        Err(()) => {
                            // Nothing was put back: the kept copies stay.
                            stuck.push(mask(&self.home, Path::new(&ed.file)));
                            stuck.extend(copies.iter().map(|c| format!("kept copy {}", c.kept)));
                        }
                    }
                }
                Step::Replaced {
                    idx,
                    old,
                    user_prev,
                    kept,
                    absent,
                } => {
                    let ed = &self.before[*idx];
                    let EditOp::InsertMember { path, .. } = &ed.op else {
                        continue;
                    };
                    let file = Path::new(&ed.file);
                    let want = user_prev.clone().unwrap_or_else(|| old.clone());
                    let p = strs(path);
                    let r = if *absent {
                        remove_member(file, &p).and_then(|()| {
                            settle_after_remove(
                                &ed.file,
                                path,
                                ledger,
                                "hooks",
                                &mask(&self.home, file),
                            )
                            .map_err(EditError::Io)
                        })
                    } else {
                        edit_file(
                            file,
                            &MemberEdit::Replace {
                                path: &p,
                                value: &want,
                            },
                            false,
                            &|_| {},
                        )
                        .map(|_| ())
                    };
                    match r {
                        Ok(()) => {
                            if let Some(k) = kept {
                                let _ = fs::remove_file(k);
                                if let Some(d) = Path::new(k).parent() {
                                    let _ = fs::remove_dir(d);
                                }
                            }
                        }
                        Err(e) => stuck.push(e.message(&mask(&self.home, file))),
                    }
                }
            }
        }
        rec.edits = self.before.clone();
        stuck
    }

    /// Make the update final: `next` becomes the entry, dropped entries leave
    /// the record, what an edited entry was saved to is listed.
    pub fn commit(self, rec: &mut ClientRecord, set_aside: &mut Vec<String>) {
        set_aside.extend(self.aside.iter().cloned());
        let dropped: Vec<usize> = self
            .steps
            .iter()
            .filter_map(|s| match s {
                Step::Removed(i, _, _) => Some(*i),
                _ => None,
            })
            .collect();
        let mut out = Vec::new();
        for (i, mut e) in std::mem::take(&mut rec.edits).into_iter().enumerate() {
            if dropped.contains(&i) {
                continue;
            }
            if let Some(n) = e.next.take() {
                e.op = n;
            }
            out.push(e);
        }
        rec.edits = out;
    }
}

/// Bring the config entries of one client to a new version of the plugin.
/// `next` is recorded on each kept edit and new edits are recorded unwritten
/// (saved) before anything changes; then per file: a member is replaced in
/// place (an edited one is saved first), new entries go in, dropped ones come
/// out, and a TOML block is cut and the new one appended. Any failure puts
/// every file back. The caller commits or rolls back once every client is done.
pub fn update_config_deferred(
    ctx: &ConfigCtx,
    spec: &dyn PartsClient,
    outs: &[(PartPlan, ConfigTranslation)],
    rec: &mut ClientRecord,
    ledger: &mut CreatedLedger,
    save: Save,
) -> Result<ConfigUndo, String> {
    update_config_typed(ctx, spec, outs, rec, ledger, save).map_err(|f| f.message)
}

/// Why [`update_config_typed`] failed. `stuck` names what its own rollback
/// could not put back; then `rec.edits` is the union of the old edits and
/// every edit the update made (some `next` ops still set), so the record
/// still names everything that may be in the files, and a later removal
/// (`remove_config`: an entry equal to the recorded or the next value is
/// Scenery's, a differing one is set aside) takes it out.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfigUpdateFailure {
    pub message: String,
    pub stuck: Vec<String>,
}

/// [`update_config_deferred`] with a typed failure.
pub fn update_config_typed(
    ctx: &ConfigCtx,
    spec: &dyn PartsClient,
    outs: &[(PartPlan, ConfigTranslation)],
    rec: &mut ClientRecord,
    ledger: &mut CreatedLedger,
    save: Save,
) -> Result<ConfigUndo, ConfigUpdateFailure> {
    let plain = |message: String| ConfigUpdateFailure {
        message,
        stuck: Vec::new(),
    };
    let home = norm_home(ctx.home);
    if rec.edits.iter().any(|e| e.off) {
        return Err(plain(
            "Turn it on first: an entry of this plugin is still turned off.".into(),
        ));
    }
    let allowed = spec.config_files(&home);
    let items = items_of(outs);
    if let Some(it) = items.iter().find(|i| !allowed.contains(&i.file)) {
        return Err(plain(format!(
            "{} is not a config file Scenery edits for this client.",
            mask(&home, &it.file)
        )));
    }
    let plugin = rec.plugin.clone().unwrap_or_else(|| "plugin".into());
    let before = rec.edits.clone();
    let mut groups = groups_of(&items);
    // New edits not matched by an old one, per file (consumed as they match).
    enum Act {
        Replace(usize),
        Drop(usize),
        Add(usize),
    }
    let mut acts: Vec<Act> = Vec::new();
    let mut fresh: Vec<ConfigEdit> = Vec::new();
    let mut fresh_tables: Vec<(usize, Tables)> = Vec::new();
    for g in groups.iter_mut() {
        let mut unmatched: Vec<ConfigEdit> = g.edits.clone();
        let gfile = s(&g.file);
        for (i, old) in rec.edits.iter_mut().enumerate() {
            if old.file != gfile {
                continue;
            }
            match old.op.clone() {
                EditOp::InsertMember { path, value, .. } => {
                    let hit = unmatched.iter().position(
                        |n| matches!(&n.op, EditOp::InsertMember { path: np, .. } if *np == path),
                    );
                    match hit {
                        Some(h) => {
                            let n = unmatched.remove(h);
                            if let EditOp::InsertMember { value: nv, .. } = &n.op {
                                if *nv != value {
                                    old.next = Some(n.op.clone());
                                    acts.push(Act::Replace(i));
                                }
                            }
                        }
                        None => acts.push(Act::Drop(i)),
                    }
                }
                EditOp::AppendElement { path, value } => {
                    let hit = unmatched.iter().position(|n| {
                        matches!(&n.op, EditOp::AppendElement { path: np, value: nv } if *np == path && *nv == value)
                    });
                    match hit {
                        Some(h) => {
                            unmatched.remove(h);
                        }
                        None => acts.push(Act::Drop(i)),
                    }
                }
                EditOp::TomlBlock { tables, .. } => {
                    let same = unmatched.iter().position(
                        |n| matches!(&n.op, EditOp::TomlBlock { tables: nt, .. } if *nt == tables),
                    );
                    match same {
                        Some(h) => {
                            unmatched.remove(h);
                        }
                        None => acts.push(Act::Drop(i)),
                    }
                }
            }
        }
        for n in unmatched {
            if matches!(n.op, EditOp::TomlBlock { .. }) {
                fresh_tables.push((fresh.len(), g.tables.clone()));
            }
            fresh.push(n);
        }
    }
    // Old entries of a file the new plan does not touch at all are dropped.
    let touched: BTreeSet<String> = groups.iter().map(|g| s(&g.file)).collect();
    for (i, old) in rec.edits.iter().enumerate() {
        if !touched.contains(&old.file) {
            acts.push(Act::Drop(i));
        }
    }
    let base = rec.edits.len();
    for (n, _) in fresh.iter().enumerate() {
        acts.push(Act::Add(base + n));
    }
    rec.edits.extend(fresh);
    save(rec, ledger).map_err(|e| plain(save_err(e)))?;

    let mut undo = ConfigUndo {
        home: home.clone(),
        plugin: plugin.clone(),
        key: ctx.key.to_string(),
        client: spec.client(),
        allowed: allowed.clone(),
        steps: Vec::new(),
        before,
        aside: Vec::new(),
    };
    let mut failure: Option<String> = None;
    let mut crash = false;
    // Drops first, then replacements, then additions: a cut TOML block makes
    // room for its new one.
    acts.sort_by_key(|a| match a {
        Act::Drop(_) => 0,
        Act::Replace(_) => 1,
        Act::Add(_) => 2,
    });
    for (count, a) in acts.iter().enumerate() {
        let r: Result<(), String> = (|| match a {
            Act::Drop(i) => {
                save(rec, ledger).map_err(save_err)?;
                let ed = rec.edits[*i].clone();
                let sibs = sibling_values(&rec.edits, &ed);
                let present = present_before(&ed, &sibs);
                let copies = remove_edit(
                    &home,
                    &allowed,
                    spec.client(),
                    &plugin,
                    &ed,
                    &rec.edits.clone(),
                    ledger,
                    &mut undo.aside,
                )?;
                undo.steps.push(Step::Removed(*i, copies, present));
                Ok(())
            }
            Act::Replace(i) => {
                save(rec, ledger).map_err(save_err)?;
                let ed = rec.edits[*i].clone();
                let (
                    EditOp::InsertMember { path, value, .. },
                    Some(EditOp::InsertMember { value: nv, .. }),
                ) = (&ed.op, &ed.next)
                else {
                    return Ok(());
                };
                let file = PathBuf::from(&ed.file);
                let lbl = mask(&home, &file);
                let p = strs(path);
                let now = read_member(&file, &p).map_err(|e| e.message(&lbl))?;
                match now {
                    None => {
                        // The user deleted it: the new value goes in as new.
                        let mut tmp = ed.clone();
                        tmp.op = EditOp::InsertMember {
                            path: path.clone(),
                            value: nv.clone(),
                            created_parents: 0,
                        };
                        prepare_json(&home, &mut tmp, ledger).map_err(|w| match w {
                            Wr::Taken => "an entry appeared meanwhile".to_string(),
                            Wr::Other(m) => m,
                        })?;
                        // What the new entry creates is noted before it is written.
                        save(rec, ledger).map_err(save_err)?;
                        do_json(&home, &mut tmp, ledger).map_err(|w| match w {
                            Wr::Taken => "an entry appeared meanwhile".to_string(),
                            Wr::Other(m) => m,
                        })?;
                        undo.steps.push(Step::Replaced {
                            idx: *i,
                            old: value.clone(),
                            user_prev: None,
                            kept: None,
                            absent: true,
                        });
                    }
                    Some(v) => {
                        let mut kept = None;
                        let mut user_prev = None;
                        if &v != value && &v != nv {
                            let (kind, name) = part_of_edit(&ed);
                            let slug = aside_slug(&plugin, spec.client(), kind, &name);
                            let key = path.last().cloned().unwrap_or_default();
                            let mut got = Vec::new();
                            aside_json(
                                &home,
                                &slug,
                                &format!("{key}.json"),
                                &json!({ key.clone(): v }),
                                &mut got,
                            )?;
                            kept = got.first().cloned();
                            undo.aside.extend(got);
                            user_prev = Some(v.clone());
                        }
                        edit_file(
                            &file,
                            &MemberEdit::Replace {
                                path: &p,
                                value: nv,
                            },
                            false,
                            &|_| {},
                        )
                        .map_err(|e| e.message(&lbl))?;
                        undo.steps.push(Step::Replaced {
                            idx: *i,
                            old: value.clone(),
                            user_prev,
                            kept,
                            absent: false,
                        });
                    }
                }
                Ok(())
            }
            Act::Add(i) => {
                let block = match &rec.edits[*i].op {
                    EditOp::TomlBlock { .. } => {
                        let tbls = fresh_tables
                            .iter()
                            .find(|(n, _)| base + n == *i)
                            .map(|(_, t)| t.clone())
                            .unwrap_or_default();
                        let paths = tbls.iter().map(|(p, _)| p.clone()).collect();
                        Some((toml_block::render(ctx.key, &tbls), paths))
                    }
                    _ => None,
                };
                match put_edit(&home, rec, *i, block, ledger, &mut *save) {
                    Ok(()) => {
                        undo.steps.push(Step::Added(*i));
                        Ok(())
                    }
                    Err(Wr::Taken) => Err(format!(
                        "{} already holds an entry of that name",
                        mask(&home, Path::new(&rec.edits[*i].file))
                    )),
                    Err(Wr::Other(m)) => Err(m),
                }
            }
        })();
        if let Err(m) = r {
            failure = Some(m);
            break;
        }
        let i = count;
        match (ctx.hooks.after_edit)(i) {
            StepHook::Go => {}
            StepHook::Fail => {
                failure = Some(format!("Injected failure after edit {i}."));
                break;
            }
            StepHook::Crash => {
                crash = true;
                break;
            }
        }
    }
    if crash {
        return Err(plain(INJECTED_CRASH.into()));
    }
    if let Some(m) = failure {
        // What the record says now names every edit this update made.
        let union = rec.edits.clone();
        let snapshot = rec.clone();
        let stuck = undo.rollback(rec, ledger, &mut |l| save(&snapshot, l));
        if !stuck.is_empty() {
            // Entries that did not come out stay named by the record.
            rec.edits = union;
        }
        let _ = save(rec, ledger);
        return Err(if stuck.is_empty() {
            plain(m)
        } else {
            ConfigUpdateFailure {
                message: format!(
                    "{m} Some entries could not be put back: {}. {}.",
                    stuck.join("; "),
                    super::CLEAN_UP
                ),
                stuck,
            }
        });
    }
    Ok(undo)
}

#[cfg(test)]
#[path = "config_parts_tests.rs"]
mod tests;
