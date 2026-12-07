//! The pure half of translating a Claude Code command or agent for another
//! client: reading the source file safely, splitting frontmatter, rewriting
//! plugin variables and listing what a client cannot carry over. Nothing here
//! writes.

use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde_json::{Map, Value};

use super::{FilePart, Loss, SkipReason};

/// The largest command or agent file Scenery translates.
pub const MAX_SOURCE_BYTES: u64 = 1024 * 1024;

pub struct Source<'a> {
    pub plugin: &'a str,
    pub name: &'a str,
    pub text: &'a str,
    /// Absolute path of Scenery's copy of the plugin (what
    /// `${CLAUDE_PLUGIN_ROOT}` becomes).
    pub plugin_root: &'a str,
}

pub struct Parsed {
    pub front: Map<String, Value>,
    pub body: String,
    /// The frontmatter was not valid YAML (or not a mapping) and was read
    /// line by line instead; each spec adds the `settings_loose` loss.
    pub front_lenient: bool,
    /// A frontmatter block exists but not one setting could be read from it.
    pub front_unreadable: bool,
}

pub enum Output {
    File {
        path: PathBuf,
        bytes: Vec<u8>,
    },
    Dir {
        path: PathBuf,
        /// Relative path and content.
        files: Vec<(String, Vec<u8>)>,
    },
}

impl Output {
    pub fn path(&self) -> &Path {
        match self {
            Output::File { path, .. } | Output::Dir { path, .. } => path,
        }
    }
}

pub enum Translation {
    Write {
        out: Output,
        losses: Vec<Loss>,
    },
    Skip {
        reason: SkipReason,
        note: Option<String>,
    },
}

/// Read one source file of the plugin tree. Anything unusual (missing, a link
/// anywhere on the way, over 1 MiB, not UTF-8, a NUL byte) is `Unreadable`.
pub fn read_source(tree: &Path, part: &FilePart) -> Result<String, SkipReason> {
    let rel = Path::new(&part.dest);
    if part.dest.is_empty() || !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(SkipReason::Unreadable);
    }
    // No link on the way down, the file itself included.
    let mut cur = tree.to_path_buf();
    for c in rel.components() {
        cur.push(c);
        match fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() => return Err(SkipReason::Unreadable),
            Ok(_) => {}
            Err(_) => return Err(SkipReason::Unreadable),
        }
    }
    let meta = fs::symlink_metadata(&cur).map_err(|_| SkipReason::Unreadable)?;
    if !meta.is_file() || meta.len() > MAX_SOURCE_BYTES {
        return Err(SkipReason::Unreadable);
    }
    let mut bytes = Vec::new();
    fs::File::open(&cur)
        .and_then(|f| f.take(MAX_SOURCE_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|_| SkipReason::Unreadable)?;
    if bytes.len() as u64 > MAX_SOURCE_BYTES || bytes.contains(&0) {
        return Err(SkipReason::Unreadable);
    }
    String::from_utf8(bytes).map_err(|_| SkipReason::Unreadable)
}

/// Frontmatter and body. The block is always taken out of the body. Valid
/// YAML is read strictly; anything else (a plain scalar holding `: `, say, as
/// Claude Code itself accepts) is read by [`lenient_front`] and flagged with
/// `front_lenient`. The governing rule: a tool limit that a reader of the
/// block can see is either read cleanly or the part is unreadable
/// (`front_unreadable`): no readable setting at all, a tool limit that cannot
/// be read with certainty, a YAML merge key, a tool key spelled in another
/// case, or an opening fence with no closing one.
pub fn parse(text: &str) -> Parsed {
    // A leading BOM and CRLF line ends would hide the frontmatter.
    let normalised = text
        .strip_prefix('\u{feff}')
        .unwrap_or(text)
        .replace("\r\n", "\n");
    let text = normalised.as_str();
    let Some((yaml, body)) = scenery_manifest::skill_md::split_frontmatter(text) else {
        // An opening fence with no closing one: the block cannot be told
        // from the body, so any tool limit in it cannot be read.
        let rest = text.strip_prefix("---\n");
        // `---\n---\n` is an empty block, not an unclosed one.
        let open_no_close = rest.is_some_and(|r| !(r.starts_with("---\n") || r == "---"));
        let mut front = Map::new();
        if open_no_close {
            // The limit still counts as present, so a command reports it.
            for line in rest.unwrap_or("").lines() {
                if let Some((canon, _, _)) = tool_spelling(line.trim(), false) {
                    // `allowed-tools` is the one a command reads.
                    for k in [canon, "allowed-tools"] {
                        front
                            .entry(k.to_string())
                            .or_insert_with(|| Value::String(String::new()));
                    }
                }
            }
        }
        return Parsed {
            front,
            body: text.to_string(),
            front_lenient: false,
            front_unreadable: open_no_close,
        };
    };
    let strict = match serde_yaml::from_str::<serde_yaml::Value>(yaml) {
        Ok(v @ serde_yaml::Value::Mapping(_)) => match serde_json::to_value(&v) {
            Ok(Value::Object(front)) => Some(front),
            _ => None,
        },
        // An empty block is an empty mapping for our purposes.
        Ok(serde_yaml::Value::Null) => Some(Map::new()),
        _ => None,
    };
    if let Some(front) = strict {
        // A merge key may pull `tools` in from an anchor; a tool key in
        // another case is a limit this reader would not see.
        let unclear = front.keys().any(|k| {
            k == "<<"
                || TOOL_KEYS
                    .iter()
                    .any(|t| t.eq_ignore_ascii_case(k.trim()) && *t != k)
        });
        return Parsed {
            front,
            body: body.to_string(),
            front_lenient: false,
            front_unreadable: unclear,
        };
    }
    let (front, tools_unreadable) = lenient_front(yaml);
    Parsed {
        front_unreadable: front.is_empty() || tools_unreadable,
        front_lenient: !front.is_empty(),
        front,
        body: body.to_string(),
    }
}

fn unquote(v: &str) -> String {
    let v = v.trim();
    for q in ['"', '\''] {
        if v.len() >= 2 && v.starts_with(q) && v.ends_with(q) {
            return v[1..v.len() - 1].to_string();
        }
    }
    v.to_string()
}

/// The keys that carry a tool limit.
const TOOL_KEYS: [&str; 3] = ["tools", "allowed-tools", "disallowedTools"];

/// A value of a tool key: a closing quote may be followed by ` #comment`; an
/// unquoted value loses a trailing ` #comment`.
fn tool_value(raw: &str) -> String {
    let v = raw.trim();
    for q in ['"', '\''] {
        if let Some(rest) = v.strip_prefix(q) {
            if let Some(end) = rest.find(q) {
                let after = rest[end + 1..].trim();
                if after.is_empty() || after.starts_with('#') {
                    return rest[..end].to_string();
                }
            }
            return unquote(v);
        }
    }
    let cut = [" #", "\t#"]
        .iter()
        .filter_map(|m| v.find(m))
        .min()
        .unwrap_or(v.len());
    v[..cut].trim().to_string()
}

/// A cleaned tool value that still holds quote, comment, bracket or brace
/// characters was not read faithfully.
fn tool_text_clean(v: &str) -> bool {
    !v.contains(['"', '\'', '#', '[', ']', '{', '}'])
}

/// `- item` (also `-` then a tab): the item text.
fn item_of(t: &str) -> Option<&str> {
    let t = t.trim_start();
    if t == "-" {
        Some("")
    } else if t.starts_with("- ") || t.starts_with("-\t") {
        Some(t[2..].trim())
    } else {
        None
    }
}

/// A line that spells a tool key (any case, optionally quoted, spaces or tabs
/// before the colon). With `need_colon` false a bare key word also counts.
/// Returns the canonical key, whether the spelling is exactly the canonical
/// one, and what follows the colon.
fn tool_spelling(line: &str, need_colon: bool) -> Option<(&'static str, bool, Option<&str>)> {
    let (k, rest) = match line.split_once(':') {
        Some((k, rest)) => (k, Some(rest)),
        None if need_colon => return None,
        None => (line, None),
    };
    let norm = unquote(k.trim());
    let norm = norm.trim();
    let canon = TOOL_KEYS
        .iter()
        .find(|t| t.eq_ignore_ascii_case(norm))
        .copied()?;
    Some((canon, norm == canon, rest))
}

/// `|`, `>` with an optional `-`, `+` or digit: a block scalar opener.
fn opens_block_scalar(rest: &str) -> bool {
    let tok = rest.split_whitespace().next().unwrap_or("");
    (tok.starts_with('|') || tok.starts_with('>'))
        && tok[1..]
            .chars()
            .all(|c| matches!(c, '-' | '+') || c.is_ascii_digit())
}

/// The pieces of a flow list `[a, b]` (closing bracket last, a comment may
/// follow it). `None` when it holds anything that is not a plain name.
fn flow_pieces(buf: &str) -> Option<Vec<String>> {
    let b = buf.trim();
    let inner = b.strip_prefix('[')?;
    let end = inner.rfind(']')?;
    let after = inner[end + 1..].trim();
    if !(after.is_empty() || after.starts_with('#')) {
        return None;
    }
    let mut out = Vec::new();
    for piece in inner[..end].split(',') {
        let v = tool_value(piece);
        if v.is_empty() {
            if piece.trim().is_empty() {
                continue; // a trailing comma
            }
            return None;
        }
        if !tool_text_clean(&v) {
            return None;
        }
        out.push(v);
    }
    Some(out)
}

/// Read a frontmatter block line by line: top-level `key: value` lines (a key
/// is `[A-Za-z][A-Za-z0-9_-]*`, the value is the rest of the line, trimmed,
/// quotes taken off), `- item` lines under a key forming a list, and other
/// indented lines appended to the value. A `[a, b]` value is a list.
///
/// A tool key (`tools`, `allowed-tools`, `disallowedTools`) is read strictly:
/// the second result is `true` (its settings cannot be read with certainty)
/// unless every tool key is read cleanly exactly once. Accepted forms: an
/// inline value, a block list of `- item` lines directly under an empty key
/// line, a flow list that may close on a later line. A plain continuation
/// line, an item that would join a closed entry, an indented line spelling a
/// tool key (unless it is text inside a block scalar), a duplicate key, a key
/// with both a value and items, odd spellings, and leftover quote, comment or
/// bracket characters all make it `true`.
#[allow(clippy::too_many_lines)]
pub(crate) fn lenient_front(yaml: &str) -> (Map<String, Value>, bool) {
    struct Entry {
        key: String,
        value: String,
        items: Vec<String>,
        tool: bool,
        bad: bool,
        /// A multi-line flow list being collected (tool keys).
        flow: Option<String>,
        flow_items: Option<Vec<String>>,
        /// Opened with `|` / `>` (a non-tool key): its text is text.
        scalar_block: bool,
    }
    let mut entries: Vec<Entry> = Vec::new();
    let mut unreadable = false;
    let mut odd_tool_keys: Vec<&'static str> = Vec::new();
    // The last entry no longer takes continuation or item lines.
    let mut closed = true;
    for line in yaml.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        // A flow list still open takes every line.
        if let Some(e) = entries.last_mut() {
            if !closed && e.flow.is_some() {
                let buf = e.flow.get_or_insert_with(String::new);
                buf.push(' ');
                buf.push_str(t);
                if tool_spelling(t, true).is_some_and(|(_, _, r)| r.is_some()) {
                    e.bad = true;
                }
                if t.contains(']') {
                    let b = e.flow.take().unwrap_or_default();
                    match flow_pieces(&b) {
                        Some(p) => e.flow_items = Some(p),
                        None => e.bad = true,
                    }
                    closed = true;
                }
                continue;
            }
        }
        let indented = line.starts_with([' ', '\t']);
        if indented {
            let in_block = !closed && entries.last().is_some_and(|e| !e.tool && e.scalar_block);
            if in_block {
                continue; // text of a block scalar stays text
            }
            if let Some((canon, _, Some(_))) = tool_spelling(t, true) {
                unreadable = true;
                odd_tool_keys.push(canon);
                continue;
            }
        }
        // Items and continuation lines (indented, or an item at column 0).
        let item = item_of(t);
        if indented || (item.is_some() && !entries.is_empty()) {
            let Some(e) = entries.last_mut() else {
                continue;
            };
            if closed {
                if e.tool {
                    e.bad = true;
                }
                continue;
            }
            if e.tool {
                match item {
                    Some(i) if e.value.is_empty() && e.flow_items.is_none() => {
                        e.items.push(tool_value(i));
                    }
                    _ => e.bad = true,
                }
            } else if let Some(i) = item {
                if !i.is_empty() {
                    e.items.push(unquote(i));
                }
            } else {
                if !e.value.is_empty() {
                    e.value.push(' ');
                }
                e.value.push_str(t);
            }
            continue;
        }
        // A top-level line.
        let (k, rest) = match line.split_once(':') {
            Some((k, rest)) => (k, Some(rest)),
            None => (line, None),
        };
        if let Some((canon, exact, _)) = tool_spelling(line, false) {
            match rest {
                Some(rest) if exact && (rest.is_empty() || rest.starts_with([' ', '\t'])) => {
                    let cleaned = tool_value(rest);
                    let mut e = Entry {
                        key: canon.to_string(),
                        value: String::new(),
                        items: Vec::new(),
                        tool: true,
                        bad: false,
                        flow: None,
                        flow_items: None,
                        scalar_block: false,
                    };
                    if rest.trim_start().starts_with('[') {
                        if cleaned.contains(']') {
                            match flow_pieces(&cleaned) {
                                Some(p) => e.flow_items = Some(p),
                                None => e.bad = true,
                            }
                        } else {
                            e.flow = Some(cleaned);
                        }
                    } else if opens_block_scalar(&cleaned) || !tool_text_clean(&cleaned) {
                        e.bad = true;
                        e.value = cleaned;
                    } else {
                        e.value = cleaned;
                    }
                    entries.push(e);
                    closed = false;
                }
                // Wrong case, no space after the colon, no colon at all.
                _ => {
                    unreadable = true;
                    odd_tool_keys.push(canon);
                    closed = true;
                }
            }
            continue;
        }
        let valid_key = k.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && k.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
        let Some(rest) = rest else {
            closed = true;
            continue;
        };
        if !valid_key || !(rest.is_empty() || rest.starts_with([' ', '\t'])) {
            closed = true;
            continue;
        }
        entries.push(Entry {
            key: k.to_string(),
            value: unquote(rest),
            items: Vec::new(),
            tool: false,
            bad: false,
            flow: None,
            flow_items: None,
            scalar_block: opens_block_scalar(rest),
        });
        closed = false;
    }
    for e in &entries {
        if e.flow.is_some() {
            unreadable = true; // a flow list never closed
        }
    }
    for t in TOOL_KEYS {
        if entries.iter().filter(|e| e.tool && e.key == t).count() > 1 {
            unreadable = true;
        }
    }
    let mut out = Map::new();
    for e in entries {
        let v = if e.tool {
            let items_clean = e.items.iter().all(|i| !i.is_empty() && tool_text_clean(i));
            let mixed = !e.items.is_empty() && (!e.value.is_empty() || e.flow_items.is_some());
            if e.bad || e.flow.is_some() || mixed || !items_clean {
                unreadable = true;
                Value::String(String::new())
            } else if let Some(p) = e.flow_items {
                Value::Array(p.into_iter().map(Value::String).collect())
            } else if !e.items.is_empty() {
                Value::Array(e.items.into_iter().map(Value::String).collect())
            } else {
                Value::String(e.value)
            }
        } else if !e.items.is_empty() {
            Value::Array(e.items.into_iter().map(Value::String).collect())
        } else if e.value.starts_with('[') && e.value.ends_with(']') {
            Value::Array(
                e.value[1..e.value.len() - 1]
                    .split(',')
                    .map(unquote)
                    .filter(|x| !x.is_empty())
                    .map(Value::String)
                    .collect(),
            )
        } else {
            Value::String(e.value)
        };
        out.entry(e.key).or_insert(v);
    }
    // A limit that was named but not read still counts as present.
    for k in odd_tool_keys {
        out.entry(k.to_string())
            .or_insert_with(|| Value::String(String::new()));
    }
    (out, unreadable)
}

/// The losses every spec adds for how the frontmatter was read:
/// `settings_loose` when it was read line by line, `settings_unreadable` when
/// nothing could be read from a block that exists.
pub(crate) fn front_losses(parsed: &Parsed, losses: &mut Vec<Loss>) {
    if parsed.front_lenient {
        losses.push(Loss {
            code: "settings_loose".into(),
            detail: None,
        });
    }
    if parsed.front_unreadable {
        losses.push(Loss {
            code: "settings_unreadable".into(),
            detail: None,
        });
    }
}

/// An agent whose settings cannot be read at all is not written: it might
/// have had a tool limit, and writing it would hand it every tool.
pub(crate) fn unreadable_agent(parsed: &Parsed) -> Option<Translation> {
    parsed.front_unreadable.then(|| Translation::Skip {
        reason: SkipReason::Unreadable,
        note: Some("its settings could not be read".into()),
    })
}

/// `${CLAUDE_PLUGIN_ROOT}` becomes `plugin_root`; any other `${CLAUDE_*}` stays
/// and is one `claude_variables` loss naming them. A root written inside a
/// `` !`...` `` shell span is one `plugin_root_space` loss (the path can hold
/// a space that splits the command).
pub fn rewrite_vars(body: &str, plugin_root: &str, losses: &mut Vec<Loss>) -> String {
    // Byte ranges of !`...` spans.
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while let Some(p) = body[i..].find("!`") {
        let start = i + p;
        match body[start + 2..].find('`') {
            Some(e) => {
                let end = start + 2 + e;
                spans.push((start, end));
                i = end + 1;
            }
            None => break,
        }
    }
    let in_span = |at: usize| spans.iter().any(|&(s, e)| at > s && at < e);

    let mut out = String::with_capacity(body.len());
    let mut other: Vec<String> = Vec::new();
    let mut root_in_span = false;
    let mut rest = 0;
    let mut i = 0;
    while let Some(p) = body[i..].find("${CLAUDE_") {
        let at = i + p;
        let name_start = at + 2;
        let tail = &body[name_start..];
        let name_len = tail
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(tail.len());
        let closes = tail[name_len..].starts_with('}');
        if !closes {
            i = at + 2;
            continue;
        }
        let name = &tail[..name_len];
        let end = name_start + name_len + 1;
        out.push_str(&body[rest..at]);
        if name == "CLAUDE_PLUGIN_ROOT" {
            out.push_str(plugin_root);
            root_in_span |= in_span(at);
        } else {
            out.push_str(&body[at..end]);
            if !other.iter().any(|n| n == name) {
                other.push(name.to_string());
            }
        }
        rest = end;
        i = end;
    }
    out.push_str(&body[rest..]);
    if !other.is_empty() {
        other.sort();
        losses.push(Loss {
            code: "claude_variables".into(),
            detail: Some(other.join(", ")),
        });
    }
    if root_in_span {
        losses.push(Loss {
            code: "plugin_root_space".into(),
            detail: None,
        });
    }
    out
}

/// The tools a command or agent names (`tools` or `allowed-tools`), as a
/// comma list or a YAML list. `None`: neither key is there.
pub fn tools_of(front: &Map<String, Value>) -> Option<Vec<String>> {
    let v = front.get("tools").or_else(|| front.get("allowed-tools"))?;
    Some(match v {
        Value::String(s) => split_tools(s),
        Value::Array(a) => a
            .iter()
            .filter_map(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        _ => Vec::new(),
    })
}

/// Split on commas outside parentheses (`Bash(git add:*)` stays whole).
fn split_tools(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut cur = String::new();
    for c in s.chars() {
        match c {
            '(' => {
                depth += 1;
                cur.push(c);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                cur.push(c);
            }
            ',' if depth == 0 => {
                out.push(std::mem::take(&mut cur));
            }
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out.into_iter()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect()
}

/// `(^|\s)@[\w./~-]+` anywhere in `body`.
pub(crate) fn has_file_ref(body: &str) -> bool {
    let mut prev_ws = true;
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '@' && prev_ws {
            if let Some(&n) = chars.peek() {
                if n.is_alphanumeric() || matches!(n, '_' | '.' | '/' | '~' | '-') {
                    return true;
                }
            }
        }
        prev_ws = c.is_whitespace();
    }
    false
}

/// `$ARGUMENTS` or `$1`..`$9`.
pub(crate) fn has_argument_vars(body: &str) -> bool {
    body.contains("$ARGUMENTS") || has_positional(body)
}

/// A `` !`...` `` span.
pub(crate) fn has_shell_line(body: &str) -> bool {
    body.find("!`").is_some_and(|p| body[p + 2..].contains('`'))
}

/// `model` is set to something other than `inherit`.
pub(crate) fn names_a_model(front: &Map<String, Value>) -> bool {
    match front.get("model") {
        None => false,
        Some(Value::String(m)) => !m.trim().eq_ignore_ascii_case("inherit"),
        Some(_) => true,
    }
}

pub(crate) fn front_str<'a>(front: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    front
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// `^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$`
pub(crate) fn valid_agent_name(n: &str) -> bool {
    n.len() <= 64
        && n.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

/// `key` holds a string or a list of only strings. A list with any other
/// entry (a map, a number) cannot be read faithfully.
pub(crate) fn is_plain_list(front: &Map<String, Value>, key: &str) -> bool {
    match front.get(key) {
        Some(Value::String(_)) => true,
        Some(Value::Array(a)) => a.iter().all(Value::is_string),
        _ => false,
    }
}

/// `$1`..`$9`.
pub(crate) fn has_positional(body: &str) -> bool {
    body.as_bytes()
        .windows(2)
        .any(|w| w[0] == b'$' && (b'1'..=b'9').contains(&w[1]))
}

/// The frontmatter `name` of an agent file, if it parses and has one.
pub(crate) fn front_name(text: &str) -> Option<String> {
    parse(text)
        .front
        .get("name")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Read a file for a read-only name scan: a symlink is followed (a dotfiles
/// manager links agents in), but the target must be a regular file (never a
/// FIFO or a device, which are not even opened) of at most `MAX_SOURCE_BYTES`.
pub(crate) fn read_following(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_SOURCE_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(MAX_SOURCE_BYTES + 1).read_to_end(&mut bytes))
        .ok()?;
    if bytes.len() as u64 > MAX_SOURCE_BYTES {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// Does any `*.md` file in `dir` name the agent `wanted` (its frontmatter
/// `name`, else its file stem)? A linked file is followed for this read;
/// unreadable, oversized or non-regular files are skipped.
pub(crate) fn dir_has_agent(dir: &Path, wanted: &str) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|e| {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("md") {
            return false;
        }
        let Some(text) = read_following(&p) else {
            return false;
        };
        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        front_name(&text).as_deref().unwrap_or(stem) == wanted
    })
}

/// One `other_settings` loss naming every frontmatter key the translation did
/// not use, sorted.
pub fn other_settings(front: &Map<String, Value>, handled: &[&str]) -> Option<Loss> {
    let mut keys: Vec<&str> = front
        .keys()
        .map(String::as_str)
        .filter(|k| !handled.contains(k))
        .collect();
    if keys.is_empty() {
        return None;
    }
    keys.sort_unstable();
    Some(Loss {
        code: "other_settings".into(),
        detail: Some(keys.join(", ")),
    })
}

#[cfg(test)]
#[path = "translate_tests.rs"]
pub(crate) mod translate_tests;
