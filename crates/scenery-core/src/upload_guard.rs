//! What every upload is checked against before it leaves the machine.
//!
//! Masking (`path_mask`) hides this machine's home, account name, computer
//! name and SIDs in what is uploaded. On Windows the guard is the last step
//! before a request is sent: it masks the body again (`mask_json_with`) and
//! then replaces every string that still names this computer's user (a home
//! spelled the way masking missed it, percent-encoded for example) with
//! [`CUT_TEXT`]. The rest of the body is sent, and the device logs one warn
//! line per cut naming the upload and the JSON pointer of the value, never
//! the value (owner answer 8: nothing is held forever, so no queue grows).
//! Object keys are guarded too: a key is path-masked, and a key that still
//! leaks becomes [`CUT_KEY`], reported and logged by the pointer of the
//! object that holds it (no pointer segment that leaks is ever logged). Two
//! keys that mask to the same text are both kept, the later one numbered.
//! On macOS and Linux the guard does nothing: those bodies are sent byte for
//! byte as before.
//!
//! Every request body the runner sends goes through here
//! ([`GuardedJsonExt::guarded_json`], or [`guard_free_text`] /
//! [`guard_path_text`] for a multipart text field), except these, which are
//! not guarded on purpose:
//!
//! - Device registration (`scenery-daemon` `register_device`, the CLI's
//!   `auth pair` confirm and the MCP listener's device exchange): they send
//!   `hostname` as the device label (owner answer 1; on Windows
//!   `scan_identity::hostname` reads only `HOSTNAME`, so it is `unknown`
//!   there until Plan 4) and no path.
//! - Sign-in and token requests (`auth.rs`: code exchange, refresh, revoke):
//!   they carry no path.
//! - GETs: they carry no body.
//! - MCP tool calls forwarded to the gateway or the backend's `/mcp`
//!   (`scenery-mcp` `http_rpc`, `mcp_governance::call_remote_skills_tool`)
//!   and model requests (`gateway_model`, and Ollama on the IT-run host):
//!   they are the user's own request to that tool or model and are passed as
//!   they are.
//! - Skill tarballs (multipart `file` parts): they are the user's files and
//!   are not rewritten; their tar member names are relative paths.
//! - URL paths and query strings: `server_status` sends the backend's
//!   `device_id` (a UUID) as a query; `migrate rollback`
//!   (`managed_paths::rollback`) puts a skill's local slug in a DELETE path,
//!   and is refused on Windows. A slug keeps the account and computer names
//!   (a name, not a path).

use crate::mask_context::MaskContext;
use crate::path_mask::{mask_free_text_with, mask_paths_with};
use std::collections::HashMap;

/// JSON keys whose string values are free text (error words a failing code
/// path wrote), masked with `path_mask::mask_free_text_with`: the account
/// and computer names are masked there as words, never in tool names,
/// slugs or keys. `not_uploaded` is the drift report's error words for an
/// edit that could not be uploaded.
pub const FREE_TEXT_KEYS: &[&str] = &[
    "error",
    "error_message",
    "message",
    "detail",
    "reason",
    "text",
    "summary",
    "not_uploaded",
];

/// Replaces a string that still leaks after masking.
pub const CUT_TEXT: &str = "[removed by Scenery: it named this computer's user]";

/// Replaces an object key that still leaks after masking (`[removed 2]`,
/// ... when the object already has one).
pub const CUT_KEY: &str = "[removed]";

#[derive(Debug, Default, PartialEq)]
pub struct Guarded {
    /// JSON pointers of the values replaced; for a replaced key, the pointer
    /// of the object that holds it.
    pub cut: Vec<String>,
}

/// A value of a body that is not ordinary upload text, by JSON pointer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Keep {
    /// A name that is its tool's identity, sent as the user wrote it (an MCP
    /// server's `slug` and `server_key`, Plan 3 ruling 2026-12-26): homes
    /// and SIDs are masked and checked as everywhere, the computer name is
    /// kept and not checked.
    Name(String),
    /// A `<config path>#<key>` source path: the `#<key>` end is a
    /// [`Keep::Name`], the config path before it is ordinary text.
    NameAfterHash { pointer: String, key: String },
    /// Sent as written, neither masked nor checked: the user's own file
    /// bytes, or the device label.
    AsIs(String),
    /// Masked and checked as free text whatever its key.
    Words(String),
}

impl Keep {
    fn pointer(&self) -> &str {
        match self {
            Keep::Name(p) | Keep::AsIs(p) | Keep::Words(p) => p,
            Keep::NameAfterHash { pointer, .. } => pointer,
        }
    }
}

/// The [`Keep`]s of an upload's MCP items: for each element of the array at
/// `items_pointer` whose `kind` is `mcp`, its `slug`, `detail.server_key` and
/// the `#<server_key>` end of its `source_path` are the server's identity
/// (see `scenery-daemon` `mcp_discovery::mask_item_hosts`).
pub fn mcp_item_keeps(body: &serde_json::Value, items_pointer: &str) -> Vec<Keep> {
    let Some(items) = body.pointer(items_pointer).and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (i, item) in items.iter().enumerate() {
        if item.get("kind").and_then(|k| k.as_str()) != Some("mcp") {
            continue;
        }
        let at = format!("{items_pointer}/{i}");
        out.push(Keep::Name(format!("{at}/slug")));
        out.push(Keep::Name(format!("{at}/detail/server_key")));
        if let Some(key) = item.pointer("/detail/server_key").and_then(|k| k.as_str()) {
            out.push(Keep::NameAfterHash {
                pointer: format!("{at}/source_path"),
                key: key.to_string(),
            });
        }
    }
    out
}

/// Last step before a JSON body leaves the machine. Windows: mask_json_with(ctx), then every
/// string that still leaks is replaced by CUT_TEXT and one warn line per cut is logged with `what`
/// and the JSON pointer, never the value. Unix: returns Guarded::default() and leaves `body` untouched.
pub fn guard_json(what: &'static str, body: &mut serde_json::Value, ctx: &MaskContext) -> Guarded {
    guard_json_keeping(what, body, ctx, &[])
}

/// [`guard_json`] with the values `keeps` names treated as they say.
pub fn guard_json_keeping(
    what: &'static str,
    body: &mut serde_json::Value,
    ctx: &MaskContext,
    keeps: &[Keep],
) -> Guarded {
    if cfg!(windows) {
        guard_value(what, body, ctx, keeps)
    } else {
        Guarded::default()
    }
}

/// The same for one text form field: free text (names masked as words) or a path field.
pub fn guard_free_text(what: &'static str, text: &str, ctx: &MaskContext) -> String {
    if cfg!(windows) {
        guard_text(what, text, ctx, true)
    } else {
        text.to_string()
    }
}

pub fn guard_path_text(what: &'static str, text: &str, ctx: &MaskContext) -> String {
    if cfg!(windows) {
        guard_text(what, text, ctx, false)
    } else {
        text.to_string()
    }
}

/// A string leaks when it contains (case-insensitive) a home of ctx in any spelling, an
/// `X:\Users\<name>` path whose name is not a system folder, or `S-1-5-21-\d+-\d+-\d+`;
/// a free-text string also leaks when it holds a ctx user or host name of 3+ characters as a whole word.
///
/// As landed (Plan 3 rulings): Entra's `S-1-12-1-\d+-\d+-\d+-\d+` is a SID too; a computer name
/// of 3+ characters is a leak as a whole word in free text, and elsewhere only where it stands
/// as a host (`path_mask::host_spans`: the server of a UNC path or the host of a URL, also
/// percent-encoded), never in a path component, a URL path or query, or a bare value such as a
/// slug, id, catalog name or what the user typed, which is the rule masking follows (Plan 3
/// ruling, 2026-12-26; a [`Keep::Name`] keeps it even in a host position); `X:` may also be an admin share
/// (`\\pc\c$\Users\<name>`).
/// "Any spelling" is read after one pass of percent-decoding, any case, with every run of `\`
/// and `/` read as one `/` (so `\\?\`, `\??\`, `file:///` and doubled separators all match).
/// A home whose last folder has a space also leaks when cut at that space
/// (`D:\Profiles\Jean` for the home `D:\Profiles\Jean -Luc`): that is what is left when a
/// command line is split there. A part of the account name standing alone (`Jean`) is not a
/// leak: it cannot be told from any other word.
pub fn leaks(text: &str, ctx: &MaskContext, free_text: bool) -> bool {
    Detector::new(ctx).leaks(text, free_text, true)
}

/// The guard's work, on every platform (tests run it on any host).
pub(crate) fn guard_value(
    what: &'static str,
    body: &mut serde_json::Value,
    ctx: &MaskContext,
    keeps: &[Keep],
) -> Guarded {
    let names = MaskContext {
        host_names: Vec::new(),
        ..ctx.clone()
    };
    let mut walk = Walk {
        what,
        ctx,
        names: &names,
        detector: Detector::new(ctx),
        keeps: keeps.iter().map(|k| (k.pointer(), k)).collect(),
        cut: Vec::new(),
    };
    let mut pointer = String::new();
    walk.value(body, &mut pointer, false);
    Guarded { cut: walk.cut }
}

pub(crate) fn guard_text(what: &'static str, text: &str, ctx: &MaskContext, free: bool) -> String {
    let masked = if free {
        mask_free_text_with(text, ctx)
    } else {
        mask_paths_with(text, ctx)
    };
    if Detector::new(ctx).leaks(&masked, free, true) {
        tracing::warn!(
            what,
            "upload guard: a field still named this computer's user after masking; it was replaced"
        );
        return CUT_TEXT.to_string();
    }
    masked
}

struct Walk<'a> {
    what: &'static str,
    ctx: &'a MaskContext,
    /// `ctx` without the computer name: what a kept name is masked with.
    names: &'a MaskContext,
    detector: Detector,
    keeps: HashMap<&'a str, &'a Keep>,
    cut: Vec<String>,
}

impl Walk<'_> {
    /// Mirrors `path_mask::mask_json_with`: a string is free text when it is
    /// the value of a FREE_TEXT_KEYS key or an element of an array that is.
    fn value(&mut self, v: &mut serde_json::Value, pointer: &mut String, free: bool) {
        let keep = if self.keeps.is_empty() {
            None
        } else {
            self.keeps.get(pointer.as_str()).copied()
        };
        if matches!(keep, Some(Keep::AsIs(_))) {
            return;
        }
        match v {
            serde_json::Value::String(s) => self.string(s, pointer, free, keep),
            serde_json::Value::Array(items) => {
                for (i, item) in items.iter_mut().enumerate() {
                    let len = pointer.len();
                    pointer.push('/');
                    pointer.push_str(&i.to_string());
                    self.value(item, pointer, free);
                    pointer.truncate(len);
                }
            }
            serde_json::Value::Object(map) => {
                let renamed: Vec<Option<String>> =
                    map.keys().map(|k| self.key(k, pointer)).collect();
                if renamed.iter().all(Option::is_none) {
                    for (k, item) in map.iter_mut() {
                        let len = push_segment(pointer, k);
                        self.value(item, pointer, FREE_TEXT_KEYS.contains(&k.as_str()));
                        pointer.truncate(len);
                    }
                } else {
                    // Rebuilt in the same order; a key that masks to one
                    // already there keeps its entry under a numbered name.
                    let old = std::mem::take(map);
                    for ((k, mut item), new) in old.into_iter().zip(renamed) {
                        let name = unique_key(map, new.unwrap_or_else(|| k.clone()));
                        let len = push_segment(pointer, &name);
                        self.value(&mut item, pointer, FREE_TEXT_KEYS.contains(&k.as_str()));
                        pointer.truncate(len);
                        map.insert(name, item);
                    }
                }
            }
            serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {
            }
        }
    }

    /// An object key as it is sent: path-masked, or [`CUT_KEY`] when it still
    /// leaks (reported, and logged, by the pointer of the object holding
    /// it, never by the key). None when it goes up unchanged.
    fn key(&mut self, k: &str, parent: &str) -> Option<String> {
        let masked = mask_paths_with(k, self.ctx);
        if self.detector.leaks(&masked, false, true) {
            tracing::warn!(
                what = self.what,
                pointer = parent,
                "upload guard: a key still named this computer's user after masking; it was replaced"
            );
            self.cut.push(parent.to_string());
            return Some(CUT_KEY.to_string());
        }
        (masked != k).then_some(masked)
    }

    fn string(&mut self, s: &mut String, pointer: &str, free: bool, keep: Option<&Keep>) {
        let (masked, leaked) = match keep {
            Some(Keep::Name(_)) => {
                let m = mask_paths_with(s, self.names);
                let l = self.detector.leaks(&m, false, false);
                (m, l)
            }
            Some(Keep::NameAfterHash { key, .. }) => {
                let split = s
                    .strip_suffix(key.as_str())
                    .and_then(|config| config.strip_suffix('#'))
                    .map(|config| (config, key.as_str()))
                    .or_else(|| s.rsplit_once('#'));
                match split {
                    Some((config, key)) => {
                        let c = mask_paths_with(config, self.ctx);
                        let k = mask_paths_with(key, self.names);
                        let l = self.detector.leaks(&c, false, true)
                            || self.detector.leaks(&k, false, false);
                        (format!("{c}#{k}"), l)
                    }
                    None => self.ordinary(s, false),
                }
            }
            Some(Keep::Words(_)) => self.ordinary(s, true),
            Some(Keep::AsIs(_)) => return,
            None => self.ordinary(s, free),
        };
        if leaked {
            tracing::warn!(
                what = self.what,
                pointer,
                "upload guard: a value still named this computer's user after masking; it was replaced"
            );
            self.cut.push(pointer.to_string());
            *s = CUT_TEXT.to_string();
        } else if masked != *s {
            *s = masked;
        }
    }

    fn ordinary(&self, s: &str, free: bool) -> (String, bool) {
        let m = if free {
            mask_free_text_with(s, self.ctx)
        } else {
            mask_paths_with(s, self.ctx)
        };
        let l = self.detector.leaks(&m, free, true);
        (m, l)
    }
}

/// Appends `/<key>` (JSON-pointer escaped) and returns the length before it.
fn push_segment(pointer: &mut String, key: &str) -> usize {
    let len = pointer.len();
    pointer.push('/');
    for c in key.chars() {
        match c {
            '~' => pointer.push_str("~0"),
            '/' => pointer.push_str("~1"),
            c => pointer.push(c),
        }
    }
    len
}

/// `name`, or the first of `name 2`, `name 3`, ... (`[removed 2]`, ... for
/// [`CUT_KEY`]) that `map` does not hold yet.
fn unique_key(map: &serde_json::Map<String, serde_json::Value>, name: String) -> String {
    if !map.contains_key(&name) {
        return name;
    }
    let base = name.strip_suffix(']').filter(|_| name == CUT_KEY);
    (2..)
        .map(|n| match base {
            Some(b) => format!("{b} {n}]"),
            None => format!("{name} {n}"),
        })
        .find(|c| !map.contains_key(c))
        .unwrap_or(name)
}

/// What a pattern of the detector stands for.
#[derive(Clone, Copy, PartialEq)]
enum Pat {
    /// A home (normalized); `rest` unused.
    Home,
    /// A home cut at the first space of its last folder; the index of the
    /// rest of that folder in `Detector::rests`.
    HomeHead(usize),
    User,
    Host,
    /// `/users/`.
    Users,
}

/// Every name of one context, found in one pass over a normalized string.
struct Detector {
    /// None when there is nothing to look for but SIDs, or when building the
    /// automaton failed (then every string counts as a leak: fail closed).
    ac: Option<aho_corasick::AhoCorasick>,
    failed: bool,
    pats: Vec<Pat>,
    /// For a HomeHead: the rest of the home's last folder (` -luc`).
    rests: Vec<String>,
    /// The computer names, for [`crate::path_mask::host_spans`].
    hosts: Vec<String>,
}

/// The Users folders Windows itself keeps; they name no person.
const SYSTEM_USERS: &[&str] = &["public", "default", "default user", "all users"];

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-'
}

/// One pass: what masking wrote (`<host>`, `<sid>`) becomes `<>`, `%XX` is
/// decoded once, every run of `\` and `/` becomes one `/`, then lowercase.
fn normalize(text: &str) -> String {
    let b = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut last_sep = false;
    while i < b.len() {
        let rest = &b[i..];
        if rest.starts_with(b"<host>") || rest.starts_with(b"<sid>") {
            out.extend_from_slice(b"<>");
            i += if rest.starts_with(b"<host>") { 6 } else { 5 };
            last_sep = false;
            continue;
        }
        let mut c = b[i];
        let mut n = 1;
        if c == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                c = h * 16 + l;
                n = 3;
            }
        }
        i += n;
        if c == b'\\' || c == b'/' {
            if !last_sep {
                out.push(b'/');
            }
            last_sep = true;
            continue;
        }
        last_sep = false;
        out.push(c);
    }
    String::from_utf8_lossy(&out).to_lowercase()
}

/// `%XX` decoded once (as [`normalize`] does), nothing else changed.
fn percent_decode_once(text: &str) -> String {
    if !text.contains('%') {
        return text.to_string();
    }
    let b = text.as_bytes();
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A home as the detector reads it: plain (no verbatim prefix), normalized,
/// no trailing separator.
fn normalize_home(home: &str) -> String {
    let n = normalize(home);
    let n = n
        .strip_prefix("/?/unc/")
        .map(|s| format!("/{s}"))
        .unwrap_or(n);
    let n = n
        .strip_prefix("/?/")
        .or_else(|| n.strip_prefix("/??/"))
        .map(str::to_string)
        .unwrap_or_else(|| n.clone());
    n.trim_end_matches('/').to_string()
}

impl Detector {
    fn new(ctx: &MaskContext) -> Detector {
        let mut patterns: Vec<String> = Vec::new();
        let mut pats = Vec::new();
        let mut rests = Vec::new();
        let add = |p: String, k: Pat, patterns: &mut Vec<String>, pats: &mut Vec<Pat>| {
            if !p.is_empty() && !patterns.contains(&p) {
                patterns.push(p);
                pats.push(k);
            }
        };
        for home in &ctx.homes {
            let h = normalize_home(home);
            // A bare drive (`c:`) or root would match every path on it.
            if h.chars().count() <= 2 {
                continue;
            }
            if let Some((parent, last)) = h.rsplit_once('/') {
                if let Some(space) = last.find(char::is_whitespace) {
                    if space > 0 {
                        rests.push(last[space..].to_string());
                        let head = format!("{parent}/{}", &last[..space]);
                        add(
                            head,
                            Pat::HomeHead(rests.len() - 1),
                            &mut patterns,
                            &mut pats,
                        );
                    }
                }
            }
            add(h, Pat::Home, &mut patterns, &mut pats);
        }
        for name in &ctx.user_names {
            if name.chars().count() >= 3 {
                add(name.to_lowercase(), Pat::User, &mut patterns, &mut pats);
            }
        }
        for name in &ctx.host_names {
            if name.chars().count() >= 3 {
                add(name.to_lowercase(), Pat::Host, &mut patterns, &mut pats);
            }
        }
        add("/users/".to_string(), Pat::Users, &mut patterns, &mut pats);
        match aho_corasick::AhoCorasick::new(&patterns) {
            Ok(ac) => Detector {
                ac: Some(ac),
                failed: false,
                pats,
                rests,
                hosts: ctx.host_names.clone(),
            },
            Err(_) => Detector {
                ac: None,
                failed: true,
                pats,
                rests,
                hosts: ctx.host_names.clone(),
            },
        }
    }

    /// `hosts`: whether the computer name counts (not in a kept name).
    fn leaks(&self, text: &str, free: bool, hosts: bool) -> bool {
        if self.failed {
            return true;
        }
        // Outside free text the computer name counts only as a UNC server or
        // a URL host (`path_mask::host_spans`, the rule masking follows), also
        // when percent-encoded; in free text, as a whole word anywhere.
        if hosts
            && !free
            && !crate::path_mask::host_spans(&percent_decode_once(text), &self.hosts).is_empty()
        {
            return true;
        }
        let n = normalize(text);
        if has_sid(&n) {
            return true;
        }
        let Some(ac) = &self.ac else {
            return false;
        };
        let prev = |at: usize| n[..at].chars().next_back();
        let next = |at: usize| n[at..].chars().next();
        for m in ac.find_overlapping_iter(&n) {
            let (s, e) = (m.start(), m.end());
            let whole_word =
                !prev(s).is_some_and(is_word_char) && !next(e).is_some_and(is_word_char);
            let hit = match self.pats[m.pattern().as_usize()] {
                Pat::Home => !next(e).is_some_and(|c| is_word_char(c) || matches!(c, '$' | '~')),
                Pat::HomeHead(r) => {
                    let after = &n[e..];
                    let rest = &self.rests[r];
                    let longer = after
                        .strip_prefix(rest.as_str())
                        .is_some_and(|tail| tail.chars().next().is_some_and(is_word_char));
                    !longer && !next(e).is_some_and(is_word_char)
                }
                Pat::User => free && whole_word,
                Pat::Host => hosts && free && whole_word,
                Pat::Users => users_leak(&n, s, e),
            };
            if hit {
                return true;
            }
        }
        false
    }
}

/// `x:/users/<name>` or `x$/users/<name>` at `n[s..e]` (`/users/`) names a
/// person: a drive or admin share before it, and a name that is not empty,
/// not what masking wrote (`~`, `<`) and not a system folder (unless a `..`
/// steps out of it).
fn users_leak(n: &str, s: usize, e: usize) -> bool {
    let b = n.as_bytes();
    if s < 2 || !matches!(b[s - 1], b':' | b'$') || !b[s - 2].is_ascii_alphabetic() {
        return false;
    }
    let end = n[e..]
        .find(['/', '"', '\'', '\n', '\r'])
        .map_or(n.len(), |k| e + k);
    let name = n[e..end].trim_end();
    if name.is_empty() || name.starts_with(['~', '<']) {
        return false;
    }
    let system = SYSTEM_USERS.iter().any(|sys| {
        name == *sys
            || name
                .strip_prefix(sys)
                .is_some_and(|t| t.chars().next().is_some_and(|c| !is_word_char(c)))
    });
    if !system {
        return true;
    }
    // `public/../bob` steps out of the system folder into a person's.
    let after = &n[end..];
    after
        .strip_prefix("/..")
        .and_then(|t| t.strip_prefix('/'))
        .is_some_and(|t| {
            t.chars()
                .next()
                .is_some_and(|c| !matches!(c, '/' | '"' | '\''))
        })
}

/// `s-1-5-21-<n>-<n>-<n>` or Entra's `s-1-12-1-<n>-<n>-<n>-<n>` in a
/// normalized (lowercase) string.
fn has_sid(n: &str) -> bool {
    if !n.contains("s-1-5-21-") && !n.contains("s-1-12-1-") {
        return false;
    }
    static SID: std::sync::OnceLock<Option<regex::Regex>> = std::sync::OnceLock::new();
    match SID
        .get_or_init(|| regex::Regex::new(r"s-1-(?:5-21-\d+-\d+-\d+|12-1-\d+-\d+-\d+-\d+)").ok())
    {
        Some(re) => re.is_match(n),
        // The pattern is a constant; failing to build it would be a bug.
        // Count it as a leak rather than let a SID through.
        None => true,
    }
}

// ── Request builders ────────────────────────────────────────────────────────

/// `.json(body)` with the guard as its last step: on Windows the body is
/// turned into a JSON value, guarded with [`MaskContext::current`] and sent;
/// on macOS and Linux it is exactly `.json(body)`.
pub trait GuardedJsonExt: Sized {
    fn guarded_json<T: serde::Serialize + ?Sized>(self, what: &'static str, body: &T) -> Self {
        self.guarded_json_keeping(what, body, |_| Vec::new())
    }

    /// `keeps` is called with the body as JSON (Windows only) and returns
    /// its [`Keep`]s.
    fn guarded_json_keeping<T, F>(self, what: &'static str, body: &T, keeps: F) -> Self
    where
        T: serde::Serialize + ?Sized,
        F: FnOnce(&serde_json::Value) -> Vec<Keep>;
}

/// A body that cannot be serialized: the request fails to build, so a body
/// the guard could not read is never sent.
#[cfg(windows)]
struct Unreadable;

#[cfg(windows)]
impl serde::Serialize for Unreadable {
    fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
        Err(serde::ser::Error::custom(
            "upload guard: the body could not be read as JSON",
        ))
    }
}

/// The guarded JSON of `body`, or None when it is not JSON.
#[cfg(windows)]
fn guarded_body<T, F>(what: &'static str, body: &T, keeps: F) -> Option<serde_json::Value>
where
    T: serde::Serialize + ?Sized,
    F: FnOnce(&serde_json::Value) -> Vec<Keep>,
{
    let mut v = serde_json::to_value(body).ok()?;
    let keeps = keeps(&v);
    guard_json_keeping(what, &mut v, &MaskContext::current(), &keeps);
    Some(v)
}

macro_rules! guarded_json_impl {
    ($builder:ty) => {
        impl GuardedJsonExt for $builder {
            #[cfg(windows)]
            fn guarded_json_keeping<T, F>(self, what: &'static str, body: &T, keeps: F) -> Self
            where
                T: serde::Serialize + ?Sized,
                F: FnOnce(&serde_json::Value) -> Vec<Keep>,
            {
                match guarded_body(what, body, keeps) {
                    Some(v) => self.json(&v),
                    None => self.json(&Unreadable),
                }
            }

            #[cfg(not(windows))]
            fn guarded_json_keeping<T, F>(self, _what: &'static str, body: &T, _keeps: F) -> Self
            where
                T: serde::Serialize + ?Sized,
                F: FnOnce(&serde_json::Value) -> Vec<Keep>,
            {
                self.json(body)
            }
        }
    };
}

guarded_json_impl!(reqwest::RequestBuilder);
guarded_json_impl!(reqwest::blocking::RequestBuilder);

/// Guards an already-serialized JSON body (the runnerless scan re-posts
/// saved bytes): Windows parses, guards with `keeps` and serializes again,
/// None when the bytes are not JSON; macOS and Linux return the bytes as
/// they are.
pub fn guard_json_bytes<F>(what: &'static str, body: Vec<u8>, keeps: F) -> Option<Vec<u8>>
where
    F: FnOnce(&serde_json::Value) -> Vec<Keep>,
{
    if !cfg!(windows) {
        let _ = (what, keeps);
        return Some(body);
    }
    let mut v: serde_json::Value = serde_json::from_slice(&body).ok()?;
    let keeps = keeps(&v);
    guard_json_keeping(what, &mut v, &MaskContext::current(), &keeps);
    serde_json::to_vec(&v).ok()
}

#[cfg(test)]
#[path = "upload_guard_tests.rs"]
mod tests;
