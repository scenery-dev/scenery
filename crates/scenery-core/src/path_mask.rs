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
/// written with `/`; `X:\Users\<name>` or `X:/Users/<name>` (any drive and case) becomes `~`, except
/// the system folders Public, Default, Default User and All Users (written `C:/Users/Public/...`);
/// a SID (`S-1-5-21-...` or Entra's `S-1-12-1-...`, see [`mask_sids`]) becomes `<sid>`; and each
/// `ctx.host_names` entry of 3+ characters becomes `<host>` only where it stands as a host
/// ([`host_spans`]: the server of a UNC path or the host of a URL; Plan 3 ruling, 2026-12-26).
/// Free text also has it masked as a whole word anywhere ([`mask_free_text_with`]). Never touches
/// another word that is not inside a path.
///
/// Windows rules: a drive is one ASCII letter, `:` and a separator, with no
/// ASCII letter, digit, `.`, `_` or `-` right before the letter. A run of separators
/// (`\\`, `//`, `\/`) is one separator. A Users name runs to a separator, a
/// quote or a line end, or stops just before whitespace that is followed by
/// another path (`X:\`, `X:/`, `\\`), so `C:\Users\Alice Smith\x` keeps its
/// space. After every match the rest of the string is scanned again by
/// every rule; the rest of a masked path is written with `/` up to
/// whitespace, a quote, `;`, `|`, `<` or `>`.
///
/// Unix rules are today's, byte for byte: a Unix home (`/...` with no `\`)
/// is matched exactly, and `/Users/`, `/users/` or `/home/` with no drive
/// and no `\` keeps its old rule (the name ends at a separator, whitespace
/// or a quote; a letter and `:` right before it are dropped).
pub fn mask_paths_with(text: &str, ctx: &MaskContext) -> String {
    let out = mask_paths_no_host(text, ctx);
    let spans = host_spans(&out, &ctx.host_names);
    if spans.is_empty() {
        return out;
    }
    let mut masked = String::with_capacity(out.len());
    let mut at = 0;
    for (s, e) in spans {
        masked.push_str(&out[at..s]);
        masked.push_str("<host>");
        at = e;
    }
    masked.push_str(&out[at..]);
    masked
}

/// Where one of `hosts` (3+ characters, any case) stands as a host, as byte
/// ranges of the name: the server of a UNC path (`\\HOST\...`, `//HOST/...`,
/// `\\?\UNC\HOST\...`, at the start of the text or after whitespace, a
/// quote, `=`, `,`, `;`, `(`, `[`, `{`, `<`, `>` or `|`) or the host of a URL
/// (`scheme://[userinfo@]HOST[:port][/...]`), when that WHOLE host is the name,
/// or the name followed by exactly one of `.local`, `.lan`, `.home` or
/// `.internal` (only the name is masked). A multi-label DNS name such as
/// `pc-alice.corp.example.com` or `acme.com` is never this computer.
/// A longer name in `hosts` wins (`pc-alice.corp` before `pc-alice`).
/// Linear in `text`: each opening reads only up to the next separator.
///
/// This is the one rule for the computer name outside free text (Plan 3
/// ruling, 2026-12-26): masking, the upload guard and its leak check use it,
/// so a name in a path component, a URL path or query, or a bare value (a
/// slug, id, catalog name, or what the user typed) is never touched. The
/// computer name is the device label IT already sees, so the rule fails
/// toward keeping identity and user input intact.
pub fn host_spans(text: &str, hosts: &[String]) -> Vec<(usize, usize)> {
    let mut names: Vec<String> = Vec::new();
    for h in hosts.iter().filter(|h| h.chars().count() >= 3) {
        names.push(h.clone());
        // A non-ASCII name also stands in a URL in its IDNA (punycode) form.
        if !h.is_ascii() {
            if let Some(idna) = url::Url::parse(&format!("http://{h}/"))
                .ok()
                .and_then(|u| u.host_str().map(str::to_string))
            {
                names.push(idna);
            }
        }
    }
    let b = text.as_bytes();
    let sep = |c: u8| c == b'\\' || c == b'/';
    if names.is_empty() || !b.windows(2).any(|w| sep(w[0]) && sep(w[1])) {
        return Vec::new();
    }
    names.sort_by_key(|h| std::cmp::Reverse(h.len()));
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < b.len() {
        if !(sep(b[i]) && sep(b[i + 1]) && (i == 0 || !sep(b[i - 1]))) {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < b.len() && sep(b[j]) {
            j += 1;
        }
        let url = i >= 1 && b[i - 1] == b':' && scheme_ends_at(b, i - 1);
        let unc = !url
            && (i == 0
                || b[i - 1].is_ascii_whitespace()
                || matches!(
                    b[i - 1],
                    b'"' | b'\'' | b'=' | b',' | b';' | b'(' | b'[' | b'{' | b'<' | b'>' | b'|'
                ));
        let start = if url {
            // userinfo@ before the host, within the authority.
            let auth_end = text[j..]
                .find(|c: char| {
                    matches!(c, '/' | '\\' | '?' | '#' | '"' | '\'' | '<' | '>')
                        || c.is_whitespace()
                })
                .map_or(text.len(), |k| j + k);
            text[j..auth_end]
                .rfind('@')
                .map_or(Some(j), |k| Some(j + k + 1))
        } else if unc {
            unc_server_start(&text[j..]).map(|k| j + k)
        } else {
            None
        };
        if let Some(h) = start {
            let host_end = text[h..]
                .find(|c: char| {
                    matches!(
                        c,
                        '/' | '\\'
                            | '?'
                            | '#'
                            | ':'
                            | '@'
                            | '"'
                            | '\''
                            | '<'
                            | '>'
                            | ')'
                            | ','
                            | ';'
                            | ']'
                            | '}'
                            | '|'
                            | '`'
                    ) || c.is_whitespace()
                })
                .map_or(text.len(), |k| h + k);
            let host = &text[h..host_end];
            for name in &names {
                if let Some(n) = match_word(host, name) {
                    if is_local_suffix(&host[n..]) {
                        out.push((h, h + n));
                        break;
                    }
                }
            }
        }
        i = j;
    }
    out
}

/// What may follow the computer name in a host: nothing, or exactly one of
/// the local suffixes (any case). A longer DNS name is never this computer.
fn is_local_suffix(rest: &str) -> bool {
    rest.is_empty()
        || [".local", ".lan", ".home", ".internal"]
            .iter()
            .any(|s| rest.eq_ignore_ascii_case(s))
}

/// A URL scheme (`[A-Za-z][A-Za-z0-9+.-]*`, 2 or more characters, so a drive
/// letter `C:` is not one) ends right before `b[colon]`.
fn scheme_ends_at(b: &[u8], colon: usize) -> bool {
    let mut k = colon;
    while k > 0 && (b[k - 1].is_ascii_alphanumeric() || matches!(b[k - 1], b'+' | b'.' | b'-')) {
        k -= 1;
    }
    colon - k >= 2 && b[k].is_ascii_alphabetic()
}

/// Where the server name starts after a UNC opening `\\`: at once, or after
/// `?\UNC\`; None for a verbatim drive or device path (`\\?\C:`, `\\.\pipe`).
///
/// Only a few bytes at the start of `rest` are read (plus the separator run
/// after `UNC`), so a text with many openings stays linear.
fn unc_server_start(rest: &str) -> Option<usize> {
    let b = rest.as_bytes();
    let sep = |c: u8| c == b'\\' || c == b'/';
    if b.first() == Some(&b'?') {
        let mut k = 1;
        let seps = |mut k: usize| {
            while k < b.len() && sep(b[k]) {
                k += 1;
            }
            k
        };
        let after_q = seps(k);
        if after_q > k
            && b.len() >= after_q + 3
            && b[after_q..after_q + 3].eq_ignore_ascii_case(b"unc")
        {
            k = after_q + 3;
            let end = seps(k);
            if end > k {
                return Some(end);
            }
        }
        return None;
    }
    if rest.starts_with('.') {
        return None;
    }
    Some(0)
}

/// Each computer name of 3+ characters, as a whole word in any case, becomes `<host>`.
fn mask_hosts(text: &str, ctx: &MaskContext) -> String {
    let hosts: Vec<(&str, &str)> = ctx
        .host_names
        .iter()
        .map(|n| (n.as_str(), "<host>"))
        .collect();
    replace_names(text, hosts)
}

/// [`mask_paths_with`] without the computer-name step.
fn mask_paths_no_host(text: &str, ctx: &MaskContext) -> String {
    let mut out = text.to_string();
    for home in ctx.homes.iter().filter(|h| !is_windows_path(h)) {
        out = replace_home(&out, home);
    }
    let homes = windows_home_spellings(ctx);
    out = scan_paths(&out, &homes);
    mask_sids(&out)
}

/// mask_paths_with, the computer names as a whole word anywhere in free text, then (Windows)
/// each ctx.user_names entry of 3+ characters as a whole word, case-insensitive, becomes `~`.
///
/// "Windows" is [`MaskContext::uses_windows_rules`]: a Unix context never
/// masks its user name as a word (Unix output stays as it was). Longer
/// names go first, so `Alice Smith` is masked before `alice`.
pub fn mask_free_text_with(text: &str, ctx: &MaskContext) -> String {
    let out = mask_hosts(&mask_paths_no_host(text, ctx), ctx);
    if !ctx.uses_windows_rules() {
        return out;
    }
    let users: Vec<(&str, &str)> = ctx.user_names.iter().map(|n| (n.as_str(), "~")).collect();
    replace_names(&out, users)
}

/// Each name of 3+ characters as a whole word, any case, longest first.
fn replace_names(text: &str, mut names: Vec<(&str, &str)>) -> String {
    names.retain(|(n, _)| n.chars().count() >= 3);
    if names.is_empty() {
        return text.to_string();
    }
    names.sort_by_key(|(n, _)| std::cmp::Reverse(n.chars().count()));
    replace_words(text, &names)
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

/// Where the rest of a masked Windows path ends.
fn ends_path(c: char) -> bool {
    c.is_whitespace() || matches!(c, '"' | '\'' | ';' | '|' | '<' | '>')
}

/// One character of a name, compared the way the masking compares names:
/// by the Unicode lowercase mapping, per character, no normalisation.
fn same_char(a: char, b: char) -> bool {
    if a.is_ascii() && b.is_ascii() {
        return a.eq_ignore_ascii_case(&b);
    }
    a == b || a.to_lowercase().eq(b.to_lowercase())
}

/// Byte length of `name` at the start of `text`, compared with
/// [`same_char`] one character at a time (no separator folding: a name
/// holds none, and it keeps the word scan linear).
fn match_word(text: &str, name: &str) -> Option<usize> {
    let mut ti = 0;
    for p in name.chars() {
        let c = text[ti..].chars().next()?;
        if !same_char(c, p) {
            return None;
        }
        ti += c.len_utf8();
    }
    Some(ti)
}

/// Prefixes that may stand before a drive path.
const DRIVE_PREFIXES: &[&str] = &[r"\\?\", r"\??\"];

/// A home given in a verbatim form, written plainly (`\\?\UNC\s\x` is
/// `\\s\x`, `\\?\C:\x` and `\??\C:\x` are `C:\x`).
fn strip_verbatim(home: &str) -> String {
    let sc = Scan::new(home);
    if let Some(n) = sc.match_at(0, r"\\?\UNC\") {
        return format!(r"\\{}", &home[n..]);
    }
    for p in DRIVE_PREFIXES {
        if let Some(n) = sc.match_at(0, p) {
            return home[n..].to_string();
        }
    }
    home.to_string()
}

/// Every spelling of every Windows home, longest home first: a UNC home
/// `\\s\x` also as `\\?\UNC\s\x`, a drive home also after `\\?\` or `\??\`.
fn windows_home_spellings(ctx: &MaskContext) -> Vec<String> {
    let mut homes: Vec<String> = ctx
        .homes
        .iter()
        .filter(|h| is_windows_path(h))
        .map(|h| strip_verbatim(h).trim_end_matches(is_sep).to_string())
        // A bare drive (`C:`) would mask every path on it.
        .filter(|h| h.chars().count() > 2)
        .collect();
    homes.sort_by_key(|h| std::cmp::Reverse(h.len()));
    let mut out = Vec::new();
    for home in homes {
        if home.starts_with(r"\\") || home.starts_with("//") {
            let body = home.trim_start_matches(is_sep);
            out.push(format!(r"\\?\UNC\{body}"));
            out.push(home);
        } else {
            for p in DRIVE_PREFIXES {
                out.push(format!("{p}{home}"));
            }
            out.push(home);
        }
    }
    out
}

/// A Windows home may be followed by the end, a separator, or a character
/// that cannot be part of its last name (`.` ends it too, so
/// `alice.old` next to home `alice` is masked as `~.old`).
fn ends_windows_home(next: Option<char>) -> bool {
    !next.is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '$' | '~'))
}

/// The text being scanned, with where each run of separators ends, so no
/// rule walks a run again from every position inside it (the scan stays
/// linear in the input length).
struct Scan<'a> {
    text: &'a str,
    /// For each byte: the end of the separator run that starts there (the
    /// byte itself when it is not a separator).
    run_end: Vec<u32>,
}

impl<'a> Scan<'a> {
    fn new(text: &'a str) -> Self {
        let b = text.as_bytes();
        let mut run_end = vec![0u32; b.len() + 1];
        run_end[b.len()] = b.len() as u32;
        for k in (0..b.len()).rev() {
            run_end[k] = if b[k] == b'\\' || b[k] == b'/' {
                run_end[k + 1]
            } else {
                k as u32
            };
        }
        Scan { text, run_end }
    }

    /// Bytes of the separator run at `p` (0 when none).
    fn sep_run(&self, p: usize) -> usize {
        self.run_end.get(p).map_or(0, |e| *e as usize - p)
    }

    /// The end of `pattern` at `text[p..]`, or None. Letters compare with
    /// [`same_char`]; a run of separators (`\` or `/`, any number) on
    /// either side is one separator.
    fn match_at(&self, p: usize, pattern: &str) -> Option<usize> {
        let mut ti = p;
        let mut pat = pattern.chars().peekable();
        while let Some(c) = pat.next() {
            if is_sep(c) {
                while pat.peek().is_some_and(|c| is_sep(*c)) {
                    pat.next();
                }
                let n = self.sep_run(ti);
                if n == 0 {
                    return None;
                }
                ti += n;
            } else {
                let t = self.text.get(ti..)?.chars().next()?;
                if !same_char(t, c) {
                    return None;
                }
                ti += t.len_utf8();
            }
        }
        Some(ti)
    }
}

/// The end of the home spelling that starts at `text[i..]`, if any; the
/// spellings are longest home first.
fn home_at(sc: &Scan, i: usize, spellings: &[String]) -> Option<usize> {
    let first = sc.text[i..].chars().next()?;
    for s in spellings {
        let p = s.chars().next()?;
        if !(same_char(first, p) || (is_sep(first) && is_sep(p))) {
            continue;
        }
        if let Some(end) = sc.match_at(i, s) {
            if ends_windows_home(sc.text[end..].chars().next()) {
                return Some(end);
            }
        }
    }
    None
}

/// A drive at `text[i..]`: one ASCII letter, `:` and a separator, with no
/// ASCII letter or digit right before the letter. Nor a `.`, `_` or `-`:
/// a one-letter name such as `~/.x:/Users/...` in a Unix list is not a
/// drive.
fn drive_at(text: &str, i: usize) -> bool {
    let b = text.as_bytes();
    b.len() > i + 2
        && b[i].is_ascii_alphabetic()
        && b[i + 1] == b':'
        && (b[i + 2] == b'\\' || b[i + 2] == b'/')
        && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || matches!(b[i - 1], b'.' | b'_' | b'-')))
}

/// True when `s` starts with another path: `X:\`, `X:/` or `\\`.
fn starts_path(s: &str) -> bool {
    drive_at(s, 0) || s.starts_with(r"\\")
}

/// The Users folders Windows itself keeps; they name no person.
const SYSTEM_USERS: &[&str] = &["public", "default", "default user", "all users"];

/// A Users name starting at `text[i..]`: its end. It ends at a separator,
/// a `"`, a line end, a `'` followed by whitespace, the end or one of
/// `, ; ) ] }` (so `O'Brien` is one name and `'C:\Users\bob'` closes), or
/// just before whitespace that is followed by another path. One walk: a
/// run of spaces is looked past once.
fn users_name_end(text: &str, i: usize) -> usize {
    let b = text.as_bytes();
    let mut k = i;
    while k < b.len() {
        let c = text[k..].chars().next().unwrap_or_default();
        if is_sep(c) || matches!(c, '"' | '\n' | '\r') {
            return k;
        }
        if c == '\'' {
            let next = text[k + 1..].chars().next();
            if !next
                .is_some_and(|n| !(n.is_whitespace() || matches!(n, ',' | ';' | ')' | ']' | '}')))
            {
                return k;
            }
        }
        if c.is_whitespace() {
            let run = text[k..]
                .find(|w: char| !w.is_whitespace() || w == '\n' || w == '\r')
                .map_or(text.len(), |n| k + n);
            if starts_path(&text[run..]) {
                return k;
            }
            k = run;
            continue;
        }
        k += c.len_utf8();
    }
    text.len()
}

/// `X:\Users\<name>` (Windows rule) starting at `text[i..]`: what replaces
/// it and where it ends.
fn users_at(sc: &Scan, i: usize) -> Option<(String, usize)> {
    let text = sc.text;
    let mut j = i;
    for p in DRIVE_PREFIXES {
        if let Some(end) = sc.match_at(j, p) {
            if drive_at(text, end) {
                j = end;
                break;
            }
        }
    }
    let drive = drive_at(text, j).then(|| &text[j..j + 2]);
    if drive.is_some() {
        j += 2;
    }
    let r1 = sc.sep_run(j);
    if r1 == 0 {
        return None;
    }
    let users = text.get(j + r1..j + r1 + 5)?;
    if !users.eq_ignore_ascii_case("users") {
        return None;
    }
    let r2 = sc.sep_run(j + r1 + 5);
    if r2 == 0 {
        return None;
    }
    let windows = drive.is_some()
        || text[j..j + r1].contains('\\')
        || text[j + r1 + 5..j + r1 + 5 + r2].contains('\\');
    if !windows {
        return None;
    }
    let mut start = j + r1 + 5 + r2;
    let mut end = users_name_end(text, start);
    if start == end {
        return None;
    }
    // A folder named `Users` inside the Users folder (`/Users/\Users\bob`)
    // is not the profile: the name after it is masked too.
    while text[start..end].eq_ignore_ascii_case("users") {
        let n = sc.sep_run(end);
        let next = users_name_end(text, end + n);
        if n == 0 || next == end + n {
            break;
        }
        start = end + n;
        end = next;
    }
    let mut system = SYSTEM_USERS.contains(&text[start..end].to_ascii_lowercase().as_str());
    // `Public\..\alice` steps out of the system folder into a person's.
    while system {
        let n = sc.sep_run(end);
        if n == 0 || !text[end + n..].starts_with("..") {
            break;
        }
        let k = end + n + 2;
        let m = sc.sep_run(k);
        if m == 0 && k < text.len() {
            break;
        }
        system = false;
        start = k + m;
        end = users_name_end(text, start);
        if start < end {
            system = SYSTEM_USERS.contains(&text[start..end].to_ascii_lowercase().as_str());
        }
    }
    let with = if system {
        format!("{}/{}/{}", drive.unwrap_or(""), users, &text[start..end])
    } else {
        "~".to_string()
    };
    Some((with, end))
}

/// One pass over `text`, trying every rule at every position: the Windows
/// homes and the Windows Users rule (the longer match wins, the home on a
/// tie, so the user's own `C:\Users\O'Brien` is masked whole), then
/// today's Unix rule. After a Windows match the rest of that path is
/// written with `/` (a separator run as one) while every rule keeps being
/// tried, also at the last separator of a run (so `//home/x` still meets
/// the Unix rule). Linear in the input length.
fn scan_paths(text: &str, homes: &[String]) -> String {
    // Every path rule needs a separator.
    if !text.contains(['/', '\\']) {
        return text.to_string();
    }
    let sc = Scan::new(text);
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    // Where the text copied since the last Unix-rule match began (the old
    // rule drops a letter and `:` right before its match).
    let mut seg_start = 0;
    let mut rest_of_path = false;
    // The `/` for a run inside a rest of path was written; `i` is on the
    // run's last separator.
    let mut sep_written = false;
    while i < text.len() {
        // Only a separator or a drive can start a Windows match (a home
        // starts with one of them too); skip the rules everywhere else.
        // Inside a run of separators only its first one is tried: a run
        // is one separator, so a later position can only match a subset
        // of what the first one does (the Unix rule below is still tried
        // at every `/`, as before). The position where the scan resumes
        // after a match is tried too, even inside a run: there the run's
        // first separator was part of the match (`/home//Users\bob`).
        let b = text.as_bytes();
        let sep = |k: usize| b[k] == b'\\' || b[k] == b'/';
        let may_start = (sep(i) && (i == 0 || i == seg_start || !sep(i - 1)))
            || (b[i].is_ascii_alphabetic() && b.get(i + 1) == Some(&b':'));
        let home = if may_start {
            home_at(&sc, i, homes)
        } else {
            None
        };
        let users = if may_start { users_at(&sc, i) } else { None };
        let windows = match (home, users) {
            (Some(h), Some((with, u))) if u > h => Some((with, u)),
            (Some(h), _) => Some(("~".to_string(), h)),
            (None, u) => u,
        };
        if let Some((with, end)) = windows {
            out.push_str(&with);
            i = end;
            seg_start = i;
            rest_of_path = true;
            sep_written = false;
            continue;
        }
        let at = &text[i..];
        if at.starts_with('/') {
            if let Some(m) = ["/Users/", "/home/", "/users/"]
                .iter()
                .find(|m| at.starts_with(**m))
            {
                if let [.., d, b':'] = &text.as_bytes()[seg_start..i] {
                    if d.is_ascii_alphabetic() {
                        out.truncate(out.len() - 2);
                    }
                }
                out.push('~');
                let tail = &at[m.len()..];
                let end = tail
                    .find(|c: char| {
                        matches!(c, '/' | '\\') || c.is_whitespace() || c == '"' || c == '\''
                    })
                    .unwrap_or(tail.len());
                i += m.len() + end;
                seg_start = i;
                rest_of_path = false;
                sep_written = false;
                continue;
            }
        }
        let c = at.chars().next().unwrap_or_default();
        if rest_of_path && ends_path(c) {
            rest_of_path = false;
        }
        if rest_of_path && is_sep(c) {
            if sep_written {
                sep_written = false;
                i += 1;
                continue;
            }
            out.push('/');
            let n = sc.sep_run(i);
            if n > 1 {
                // Stop on the run's last separator so the rules see it.
                i += n - 1;
                sep_written = true;
            } else {
                i += 1;
            }
            continue;
        }
        sep_written = false;
        out.push(c);
        i += c.len_utf8().max(1);
    }
    out
}

/// A SID becomes `<sid>`, in paths and text: `S-1-5-21-<n>-<n>-<n>[-<n>]`
/// (a local or domain account) and `S-1-12-1-<n>-<n>-<n>-<n>` (an Entra
/// ID account, which encodes the person's directory object id), the `S`
/// in either case, also inside the pipe name
/// `\\.\pipe\scenery-agent-<SID>`.
pub fn mask_sids(text: &str) -> String {
    if !text.contains("-1-5-21-") && !text.contains("-1-12-1-") {
        return text.to_string();
    }
    static SID: std::sync::OnceLock<Option<regex::Regex>> = std::sync::OnceLock::new();
    let re = SID.get_or_init(|| {
        regex::Regex::new(r"[Ss]-1-(?:5-21-\d+-\d+-\d+(?:-\d+)?|12-1-\d+-\d+-\d+-\d+)").ok()
    });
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
    // The ASCII characters that the first letter of some name matches by
    // [`same_char`] (so `k` for a name starting with the Kelvin sign); a
    // position with any other ASCII character cannot start a name and is
    // skipped. A non-ASCII position is always tried (`\u{212A}` matches
    // `k`).
    let mut firsts = [false; 128];
    for (name, _) in names {
        if let Some(c) = name.chars().next() {
            for (x, f) in firsts.iter_mut().enumerate() {
                *f |= same_char(char::from(x as u8), c);
            }
        }
    }
    'scan: while i < text.len() {
        let rest = &text[i..];
        let b = rest.as_bytes()[0];
        let may_start = !b.is_ascii() || firsts[b as usize];
        if may_start && !prev.is_some_and(is_word_char) {
            for (name, with) in names {
                if let Some(n) = match_word(rest, name) {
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
