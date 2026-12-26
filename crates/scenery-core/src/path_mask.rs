//! Mask local user names in anything the runner uploads.
//!
//! One shared helper for every upload boundary (audit events, discovery
//! batches, drift reports, the runnerless scan). Values kept in `state.db`
//! stay absolute; only the copy that leaves the machine is masked.
//!
//! Pure functions over an explicit [`MaskContext`]; the old entry points
//! (`mask_user_paths`, `mask_json`) use [`MaskContext::current`].

use crate::mask_context::{is_windows_path, MaskContext};
use crate::upload_guard::FREE_TEXT_KEYS;
use std::path::Path;

/// True when `c` may follow a home prefix without it being a longer name
/// (`/home/alice2` must not match `/home/alice`).
fn ends_component(next: Option<char>) -> bool {
    matches!(next, None | Some('/') | Some('\\'))
        || next.is_some_and(|c| !c.is_alphanumeric() && !matches!(c, '_' | '-' | '.'))
}

fn replace_home(text: &str, home: &str) -> String {
    if home.len() <= 1 || !text.contains(home) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(idx) = rest.find(home) {
        let after = &rest[idx + home.len()..];
        out.push_str(&rest[..idx]);
        if ends_component(after.chars().next()) {
            out.push('~');
        } else {
            out.push_str(home);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Replace `home` and any `/Users/<x>`, `/home/<x>`, `C:\Users\<x>` prefix in
/// `text` with `~`. Text without a user path is returned unchanged.
pub fn mask_user_paths_in(text: &str, home: Option<&Path>) -> String {
    let ctx = home.map(MaskContext::for_home).unwrap_or_default();
    mask_paths_with(text, &ctx)
}

/// [`mask_paths_with`] with the current context.
pub fn mask_user_paths(text: &str) -> String {
    mask_paths_with(text, &MaskContext::current())
}

/// Mask every string inside `value` (keys are left alone).
pub fn mask_json(value: &mut serde_json::Value) {
    mask_json_with(value, &MaskContext::current());
}

pub fn mask_json_in(value: &mut serde_json::Value, home: Option<&Path>) {
    let ctx = home.map(MaskContext::for_home).unwrap_or_default();
    mask_json_with(value, &ctx);
}

/// Paths only, in any string: each home in `ctx.homes` in any Windows spelling (case-insensitive,
/// `\` or `/`, optional `\\?\`, `\??\` or `\\?\UNC\` prefix) becomes `~` and the rest of that path is
/// written with `/`; `X:\Users\<name>` or `X:/Users/<name>` (any drive and case; the name runs to the
/// next separator, quote or line end, so spaces are inside it) becomes `~`, except the system folders
/// Public, Default, Default User and All Users (written `C:/Users/Public/...`); `S-1-5-21-<n>-<n>-<n>[-<n>]`
/// becomes `<sid>`. Never touches a word that is not inside a path.
///
/// A Unix home (`/...` with no `\`) is matched exactly as before, and a
/// `/Users/`, `/users/` or `/home/` path with no drive keeps today's rule
/// (the name ends at a separator, a space or a quote), so Unix output is
/// unchanged.
pub fn mask_paths_with(text: &str, ctx: &MaskContext) -> String {
    let mut out = text.to_string();
    for home in ctx.homes.iter().filter(|h| !is_windows_path(h)) {
        out = replace_home(&out, home);
    }
    let mut win_homes: Vec<String> = ctx
        .homes
        .iter()
        .filter(|h| is_windows_path(h))
        .map(|h| strip_verbatim(h).trim_end_matches(is_sep).to_string())
        // A bare drive (`C:`) would mask every path on it.
        .filter(|h| h.chars().count() > 2)
        .collect();
    win_homes.sort_by_key(|h| std::cmp::Reverse(h.len()));
    if !win_homes.is_empty() {
        out = replace_windows_homes(&out, &win_homes);
    }
    out = collapse_paths(&out);
    mask_sids(&out)
}

/// mask_paths_with, then (Windows) each ctx.user_names entry of 3+ characters as a whole word,
/// case-insensitive, becomes `~`, and each ctx.host_names entry becomes `<host>`.
///
/// "Windows" is [`MaskContext::uses_windows_rules`]: a Unix context never
/// masks its user name as a word (Unix output stays as it was). Host names
/// are masked the same way (whole word, 3+ characters, any case); a Unix
/// context has none. Longer names go first, so `Alice Smith` is masked
/// before `alice`.
pub fn mask_free_text_with(text: &str, ctx: &MaskContext) -> String {
    let out = mask_paths_with(text, ctx);
    let mut names: Vec<(&str, &str)> = Vec::new();
    if ctx.uses_windows_rules() {
        names.extend(ctx.user_names.iter().map(|n| (n.as_str(), "~")));
    }
    names.extend(ctx.host_names.iter().map(|n| (n.as_str(), "<host>")));
    names.retain(|(n, _)| n.chars().count() >= 3);
    if names.is_empty() {
        return out;
    }
    names.sort_by_key(|(n, _)| std::cmp::Reverse(n.chars().count()));
    replace_words(&out, &names)
}

/// mask_paths_with on every string; mask_free_text_with on strings under upload_guard::FREE_TEXT_KEYS.
///
/// "Under" means the string is the value of such a key, or an element of
/// an array that is; a nested object is judged by its own keys.
pub fn mask_json_with(value: &mut serde_json::Value, ctx: &MaskContext) {
    mask_json_value(value, ctx, false);
}

fn mask_json_value(value: &mut serde_json::Value, ctx: &MaskContext, free_text: bool) {
    match value {
        serde_json::Value::String(s) => {
            let masked = if free_text {
                mask_free_text_with(s, ctx)
            } else {
                mask_paths_with(s, ctx)
            };
            if masked != *s {
                *s = masked;
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                mask_json_value(item, ctx, free_text);
            }
        }
        serde_json::Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                mask_json_value(v, ctx, FREE_TEXT_KEYS.contains(&k.as_str()));
            }
        }
        serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {}
    }
}

fn is_sep(c: char) -> bool {
    c == '\\' || c == '/'
}

/// The end of a path's rest: whitespace or a quote.
fn ends_path(c: char) -> bool {
    c.is_whitespace() || c == '"' || c == '\''
}

/// One character of a name, compared the way the masking compares names:
/// `\` equals `/`, and letters compare by their Unicode lowercase mapping
/// (per character, no normalisation).
fn same_char(a: char, b: char) -> bool {
    a == b || (is_sep(a) && is_sep(b)) || a.to_lowercase().eq(b.to_lowercase())
}

/// Byte length of `pattern` at the start of `text`, compared with
/// [`same_char`], or None.
fn match_prefix(text: &str, pattern: &str) -> Option<usize> {
    let mut t = text.char_indices();
    for p in pattern.chars() {
        let (_, c) = t.next()?;
        if !same_char(c, p) {
            return None;
        }
    }
    Some(t.next().map(|(i, _)| i).unwrap_or(text.len()))
}

/// A home given in a verbatim form, written plainly (`\\?\UNC\s\x` is
/// `\\s\x`, `\\?\C:\x` and `\??\C:\x` are `C:\x`).
fn strip_verbatim(home: &str) -> String {
    if let Some(n) = match_prefix(home, r"\\?\UNC\") {
        return format!(r"\\{}", &home[n..]);
    }
    for p in DRIVE_PREFIXES {
        if let Some(n) = match_prefix(home, p) {
            return home[n..].to_string();
        }
    }
    home.to_string()
}

/// Prefixes that may stand before a drive path, and before a UNC path in
/// place of its leading `\\`.
const DRIVE_PREFIXES: &[&str] = &[r"\\?\", r"\??\"];
const UNC_PREFIX: &str = r"\\?\UNC";

/// Copy the rest of a path after a masked prefix, `\` written as `/`, up to
/// whitespace or a quote. Returns the byte index where it stopped.
fn push_rest(out: &mut String, text: &str, mut i: usize) -> usize {
    for c in text[i..].chars() {
        if ends_path(c) {
            break;
        }
        out.push(if c == '\\' { '/' } else { c });
        i += c.len_utf8();
    }
    i
}

/// Each Windows home, in any spelling, becomes `~` and the rest of its path
/// is written with `/`.
fn replace_windows_homes(text: &str, homes: &[String]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    'scan: while i < text.len() {
        let rest = &text[i..];
        for home in homes {
            // A UNC home `\\s\x` also matches as `\\?\UNC\s\x`; a drive
            // home also after `\\?\` or `\??\`.
            let home = home.as_str();
            let unc_body = home.strip_prefix(r"\\").or_else(|| home.strip_prefix("//"));
            let mut spellings: Vec<(Option<&str>, &str)> = Vec::new();
            match unc_body {
                Some(body) => {
                    spellings.push((Some(UNC_PREFIX), body));
                    spellings.push((Some(r"\\"), body));
                }
                None => {
                    for p in DRIVE_PREFIXES {
                        spellings.push((Some(p), home));
                    }
                    spellings.push((None, home));
                }
            }
            for (prefix, body) in spellings {
                let start = match prefix {
                    Some(p) => match match_prefix(rest, p) {
                        Some(n) => n,
                        None => continue,
                    },
                    None => 0,
                };
                // `\\?\UNC` is followed by its own separator before the body.
                let start = if prefix == Some(UNC_PREFIX) {
                    match rest[start..].chars().next() {
                        Some(c) if is_sep(c) => start + 1,
                        _ => continue,
                    }
                } else {
                    start
                };
                let Some(n) = match_prefix(&rest[start..], body) else {
                    continue;
                };
                let end = i + start + n;
                if !ends_component(text[end..].chars().next()) {
                    continue;
                }
                out.push('~');
                i = push_rest(&mut out, text, end);
                continue 'scan;
            }
        }
        let c = rest.chars().next().unwrap_or_default();
        out.push(c);
        i += c.len_utf8().max(1);
    }
    out
}

/// The Users folders Windows itself keeps; they name no person.
const SYSTEM_USERS: &[&str] = &["public", "default", "default user", "all users"];

/// True when `text[..idx]` ends with a drive (`X:`), and its start.
fn drive_before(text: &str, idx: usize) -> Option<usize> {
    match text.as_bytes()[..idx] {
        [.., d, b':'] if d.is_ascii_alphabetic() => Some(idx - 2),
        _ => None,
    }
}

/// `/Users/<x>`, `/users/<x>`, `/home/<x>` (today's rule, byte for byte)
/// and, written the Windows way (after a drive or with a `\`), any-case
/// `\Users\<name>` with the name running to a separator, a quote or the
/// end of the line.
fn collapse_paths(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let Some(off) = text[i..].find(['/', '\\']) else {
            out.push_str(&text[i..]);
            break;
        };
        let idx = i + off;
        let at = &text[idx..];
        let b = at.as_bytes();
        let users = b.len() >= 7
            && is_sep(b[0] as char)
            && b[1..6].eq_ignore_ascii_case(b"users")
            && is_sep(b[6] as char);
        let windows =
            users && (b[0] == b'\\' || b[6] == b'\\' || drive_before(text, idx).is_some());
        if windows {
            // Windows rule.
            let mut start = drive_before(text, idx).unwrap_or(idx);
            if start < idx {
                for p in DRIVE_PREFIXES {
                    if start >= p.len()
                        && text.is_char_boundary(start - p.len())
                        && match_prefix(&text[start - p.len()..start], p) == Some(p.len())
                    {
                        start -= p.len();
                        break;
                    }
                }
            }
            let tail = &at[7..];
            let name_len = tail
                .find(|c: char| is_sep(c) || c == '"' || c == '\'' || c == '\n' || c == '\r')
                .unwrap_or(tail.len());
            let name = &tail[..name_len];
            if name.is_empty() {
                out.push_str(&text[i..idx + 7]);
                i = idx + 7;
                continue;
            }
            if start < i {
                // The drive or its prefix was already copied through as
                // plain text; take it back out.
                if out.ends_with(&text[start..i]) {
                    out.truncate(out.len() - (i - start));
                } else {
                    start = i;
                }
            }
            out.push_str(&text[i.min(start)..start]);
            let after = idx + 7 + name_len;
            if SYSTEM_USERS.contains(&name.to_ascii_lowercase().as_str()) {
                let drive = drive_before(text, idx).map(|d| &text[d..idx]).unwrap_or("");
                out.push_str(drive);
                out.push('/');
                out.push_str(&at[1..6]);
                out.push('/');
                out.push_str(name);
            } else {
                out.push('~');
            }
            i = push_rest(&mut out, text, after);
            continue;
        }
        let unix = ["/Users/", "/home/", "/users/"]
            .iter()
            .find(|m| at.starts_with(**m))
            .map(|m| m.len());
        let Some(mlen) = unix else {
            out.push_str(&text[i..=idx]);
            i = idx + 1;
            continue;
        };
        // Today's rule: drop a drive before the match, then `~` and the
        // name up to a separator, whitespace or a quote.
        let before = &text[i..idx];
        let before = match before.as_bytes() {
            [.., d, b':'] if d.is_ascii_alphabetic() => &before[..before.len() - 2],
            _ => before,
        };
        out.push_str(before);
        out.push('~');
        let tail = &at[mlen..];
        let end = tail
            .find(|c: char| matches!(c, '/' | '\\') || c.is_whitespace() || c == '"' || c == '\'')
            .unwrap_or(tail.len());
        i = idx + mlen + end;
    }
    out
}

/// `S-1-5-21-<n>-<n>-<n>[-<n>]` becomes `<sid>`, in paths and text.
fn mask_sids(text: &str) -> String {
    if !text.contains("-1-5-21-") {
        return text.to_string();
    }
    static SID: std::sync::OnceLock<Option<regex::Regex>> = std::sync::OnceLock::new();
    let re = SID.get_or_init(|| regex::Regex::new(r"[Ss]-1-5-21-\d+-\d+-\d+(?:-\d+)?").ok());
    match re {
        Some(re) => re.replace_all(text, "<sid>").into_owned(),
        // The pattern is a constant; failing to build it would be a bug.
        // Mask the whole text rather than let a SID through.
        None => "<sid>".to_string(),
    }
}

/// A character that joins a word: a name next to one is part of a longer
/// word and is left alone (`alice-notes`).
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-'
}

/// Each name as a whole word, any case, becomes its replacement.
fn replace_words(text: &str, names: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut prev: Option<char> = None;
    'scan: while i < text.len() {
        let rest = &text[i..];
        if !prev.is_some_and(is_word_char) {
            for (name, with) in names {
                if let Some(n) = match_prefix(rest, name) {
                    if !rest[n..].chars().next().is_some_and(is_word_char) {
                        out.push_str(with);
                        i += n;
                        prev = with.chars().last();
                        continue 'scan;
                    }
                }
            }
        }
        let c = rest.chars().next().unwrap_or_default();
        out.push(c);
        i += c.len_utf8().max(1);
        prev = Some(c);
    }
    out
}

#[cfg(test)]
#[path = "path_mask_tests.rs"]
mod tests;
