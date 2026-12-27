//! Argument redaction for MCP server discovery (plan 4.2.1).
//!
//! `args` leave the machine only after the backend has said
//! `policy.auto_submit_mcp = true`, and only after passing through
//! [`redact_args`]. The rules are SHAPE-based and OVER-redact: a denylist can
//! only be as complete as the patterns someone wrote down, so nothing is kept
//! on the strength of "it did not look secret".
//!
//! Kept verbatim:
//! - flags with no value, and `--flag=word` / `--flag word` for the small
//!   benign set ([`BENIGN_FLAGS`]) when the value is itself safe: `--port`
//!   takes only a port number, `--transport` only a known word
//!   ([`TRANSPORT_WORDS`]), `-y` / `--yes` / `--stdio` no value at all, and only
//!   `--from` may carry a package identifier;
//! - package or image identifiers that pass the per-launcher grammar
//!   (`mcp_discovery::validate_identifier`), version pins included;
//! - a handful of structural words (`run`, `dlx`, `exec`, `serve`...), bare
//!   port numbers, and paths (a home directory masked to `~`, see [`mask_path`]).
//!
//! Redacted:
//! - the value after any other flag (`--token opaque`, `-p pw`);
//! - `-pSECRET` style attached values, `--flag=value` for any other flag;
//! - any `KEY=VALUE` (`KEY=<redacted>`; the whole argument when `KEY` is not a
//!   plain env-style name of at most 64 chars, or is secret- or high-entropy
//!   shaped: `c2VjcmV0...==`, `/Users/a/x=1`, `=x`; and when only `=`
//!   characters or nothing follow the first `=`: `aGVsbG8=`, `TOKEN=`);
//! - any URL (reduced to its origin, never userinfo, path or query);
//! - anything credential-shaped ([`scenery_core::skill_tree::looks_like_secret_token`])
//!   or high-entropy;
//! - any single argument containing whitespace (`Authorization: Bearer x`,
//!   `Authorization: Bearer x`), and EVERYTHING after `-c`, `-e` or `--eval`;
//! - every other bare positional, including a SECOND identifier-shaped one
//!   (`npx -y pkg hunter2` keeps `pkg` only);
//! - a long flag whose name is not a plain word (`--token:abc`, `--ghp_...`).
//!
//! A command string's leading `KEY=VALUE` words are assignments
//! (`TOKEN=x node srv` -> `TOKEN=<redacted>`, executable `node`).
//!
//! `-p` is deliberately NOT benign: `mysql -pSECRET`, `sshpass -p pw`.
//!
//! The backend applies the same rules again (shared golden vectors in
//! `mcp_args_golden.json`).

use scenery_core::mask_context::MaskContext;
use scenery_core::skill_tree::looks_like_secret_token;
use std::path::Path;

pub const REDACTED: &str = "<redacted>";

/// Flags that carry no secret on their own and whose (safe) value may stay.
/// `-p` is NOT here.
const BENIGN_FLAGS: &[&str] = &["-y", "--yes", "--stdio", "--port", "--transport", "--from"];

/// What `--transport` may be set to.
const TRANSPORT_WORDS: &[&str] = &["stdio", "sse", "http", "streamable-http"];

/// Valueless docker/launcher switches that are safe to show. Not value-taking.
const BENIGN_BOOLEANS: &[&str] = &["-i", "-t", "-it", "-ti", "--rm", "--quiet", "-q"];

/// After one of these, everything is a script or a secret-bearing string.
const EVAL_FLAGS: &[&str] = &["-c", "-e", "--eval"];

const SAFE_WORDS: &[&str] = &[
    "run", "dlx", "exec", "x", "serve", "start", "mcp", "stdio", "server", "--",
];

fn is_flag(a: &str) -> bool {
    a.len() > 1 && a.starts_with('-') && !is_number(a)
}

fn is_number(a: &str) -> bool {
    a.strip_prefix('-')
        .unwrap_or(a)
        .bytes()
        .all(|b| b.is_ascii_digit())
}

fn is_port(a: &str) -> bool {
    !a.is_empty() && a.len() <= 5 && a.bytes().all(|b| b.is_ascii_digit())
}

/// Reduce a URL (optionally `git+https://...`) to `scheme://host[:port]`.
fn url_origin(a: &str) -> Option<String> {
    let (prefix, rest) = match a.split_once('+') {
        Some((p, r)) if r.contains("://") && p.bytes().all(|b| b.is_ascii_alphabetic()) => {
            (format!("{p}+"), r)
        }
        _ => (String::new(), a),
    };
    let origin = super::mcp_discovery::safe_url_origin(rest)?;
    Some(format!("{prefix}{origin}"))
}

/// Shannon entropy in bits per character.
fn entropy(s: &str) -> f64 {
    let mut counts = [0usize; 256];
    for b in s.bytes() {
        counts[b as usize] += 1;
    }
    let n = s.len() as f64;
    counts
        .iter()
        .filter(|&&c| c > 0)
        .map(|&c| {
            let p = c as f64 / n;
            -p * p.log2()
        })
        .sum()
}

fn high_entropy(a: &str) -> bool {
    a.len() >= 20 && entropy(a) >= 4.0
}

fn looks_like_path(a: &str) -> bool {
    a.starts_with('/')
        || a.starts_with("./")
        || a.starts_with("../")
        || a.starts_with("~/")
        || a == "~"
        || windows_path(a).is_some()
}

/// An absolute path written the Windows way, read as text on every host (the
/// golden vectors are the same on macOS, Linux, Windows and the backend).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WindowsPath<'a> {
    /// `X:\...` or `X:/...`, the verbatim `\\?\` prefix dropped; starts at
    /// the drive letter.
    Drive(&'a str),
    /// `\\server\...`, `\\?\UNC\...`, `\\.\...` or another verbatim form.
    Unc,
}

fn is_win_sep(b: u8) -> bool {
    b == b'\\' || b == b'/'
}

fn is_drive_root(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && is_win_sep(b[2])
}

/// First segments after `//` that the Unix home rule reads (`//Users/adam/x`
/// is `/Users/adam/x`); any other `//<host>/...` is a UNC path written with `/`.
const UNIX_AFTER_DOUBLE_SLASH: &[&str] = &["users", "home", "var", "volumes"];

/// `X:\`, `X:/`, `\\?\X:\`, `//?/X:/`, `\\` or `//<host>/` at the start of `a`
/// (see [`WindowsPath`]). `//` followed by `Users`, `home`, `var` or `Volumes`
/// (any case) stays a Unix path, unless the next segment is a `<x>$` share.
pub(super) fn windows_path(a: &str) -> Option<WindowsPath<'_>> {
    if let Some(rest) = a.strip_prefix(r"\\?\").or_else(|| a.strip_prefix("//?/")) {
        return Some(if is_drive_root(rest) {
            WindowsPath::Drive(rest)
        } else {
            WindowsPath::Unc
        });
    }
    if is_drive_root(a) {
        return Some(WindowsPath::Drive(a));
    }
    if a.starts_with(r"\\") {
        return Some(WindowsPath::Unc);
    }
    let mut segments = a.strip_prefix("//")?.split('/');
    let first = segments.next().unwrap_or("");
    // `//home/c$/...` is the server `home` and its share `c$`.
    let share = segments
        .next()
        .is_some_and(|s| s.len() > 1 && s.ends_with('$'));
    let unix = first.is_empty()
        || (!share
            && UNIX_AFTER_DOUBLE_SLASH
                .iter()
                .any(|r| first.eq_ignore_ascii_case(r)));
    (!unix).then_some(WindowsPath::Unc)
}

/// A word that starts a new Windows path: `X:\`, `X:/`, `\\` or `//`.
fn starts_new_path(w: &str) -> bool {
    is_drive_root(w) || w.starts_with(r"\\") || w.starts_with("//")
}

/// Folders under `X:\Users` that Windows itself keeps; they name no person.
const WINDOWS_SYSTEM_USERS: &[&str] = &["public", "default", "default user", "all users"];

/// `X:/a/b` from a [`WindowsPath::Drive`] text: `/` separators, the drive
/// upper-case, repeated separators, `.` and `..` resolved lexically (`..` at
/// the root stays at the root), a trailing separator kept.
pub(super) fn normalize_windows_drive(p: &str) -> String {
    let drive = p[..1].to_ascii_uppercase();
    let mut out: Vec<&str> = Vec::new();
    for seg in p[2..].split(['\\', '/']) {
        match seg {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    let trailing = if p.ends_with(['\\', '/']) && !out.is_empty() {
        "/"
    } else {
        ""
    };
    format!("{drive}:/{}{trailing}", out.join("/"))
}

/// [`mask_path`] for a Windows path. `home` is the device's own home (the
/// current one in production; explicit so a test needs no environment).
pub(super) fn mask_windows_path(a: &str, kind: WindowsPath<'_>, home: Option<&Path>) -> String {
    let out = match kind {
        // A UNC path's server name can be this computer's name: redacted
        // whole unless it is under the device's own home.
        WindowsPath::Unc => match super::mcp_discovery::mask_home_dir_in(a, home) {
            m if m == "~" || m.starts_with("~/") => m,
            _ => return REDACTED.to_string(),
        },
        WindowsPath::Drive(p) => {
            let norm = normalize_windows_drive(p);
            let parts: Vec<&str> = norm.split('/').collect();
            let user_home = parts.len() >= 3
                && parts[1].eq_ignore_ascii_case("users")
                && !parts[2].is_empty()
                && !WINDOWS_SYSTEM_USERS.contains(&parts[2].to_lowercase().as_str());
            if user_home {
                let mut out = vec!["~"];
                out.extend_from_slice(&parts[3..]);
                out.join("/")
            } else {
                super::mcp_discovery::mask_home_dir_in(&norm, home)
            }
        }
    };
    scenery_core::path_mask::mask_sids(&out)
}

/// A Windows home written the Unix way: `/<letter>/Users/<u>/...` (Git Bash,
/// MSYS) or `/mnt/<letter>/Users/<u>/...` (WSL), on normalised `parts`. The
/// index of `<u>`, unless it is a Windows system folder.
fn unix_spelled_windows_home(parts: &[&str]) -> Option<usize> {
    let at = |i: usize| {
        let drive = parts
            .get(i)
            .is_some_and(|d| d.len() == 1 && d.as_bytes()[0].is_ascii_alphabetic());
        let users = parts
            .get(i + 1)
            .is_some_and(|u| u.eq_ignore_ascii_case("users"));
        let person = parts.get(i + 2).is_some_and(|n| {
            !n.is_empty() && !WINDOWS_SYSTEM_USERS.contains(&n.to_lowercase().as_str())
        });
        drive && users && person
    };
    if at(1) {
        Some(3)
    } else if parts.get(1).is_some_and(|m| m.eq_ignore_ascii_case("mnt")) && at(2) {
        Some(4)
    } else {
        None
    }
}

/// Directories under `/Users` or `/home` that are not a person's home.
const SYSTEM_HOMES: &[&str] = &[
    "shared",
    "guest",
    "deleted users",
    ".localized",
    "linuxbrew",
];

fn is_home_root(parts: &[&str], i: usize) -> bool {
    parts.get(i + 1).is_some_and(|u| !u.is_empty())
        && parts
            .get(i)
            .is_some_and(|d| d.eq_ignore_ascii_case("users") || d.eq_ignore_ascii_case("home"))
}

/// Lexical normalisation of an absolute path, no filesystem access: repeated
/// slashes, `.` and `..` segments go (`..` at the root stays at the root); a
/// trailing slash stays.
fn normalize_path(a: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for seg in a.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    let trailing = if a.ends_with('/') && !out.is_empty() {
        "/"
    } else {
        ""
    };
    format!("/{}{trailing}", out.join("/"))
}

/// Mask a person's home directory to `~` in an absolute path.
///
/// The path is normalised first (`//Users/adam/x`, `/./Users/adam/x`,
/// `/Users/../Users/adam/x`, `/home/linuxbrew/../adam/x`). Handles `/Users/<u>`,
/// `/home/<u>`, `/var/home/<u>`, `/Volumes/<vol>/Users|home/<u>` and a volume
/// that is itself named `home` or `Users` (`/Volumes/home/<u>`). `/Users/Shared`,
/// `/Guest`, `/home/linuxbrew` and similar system directories are not a person's
/// home and are kept. The current `$HOME` is masked as well (a home outside
/// these layouts). Same rules as the backend's `_mask_home`, tested by the
/// shared golden vectors.
///
/// A Windows path (see [`windows_path`]) is masked by [`mask_windows_path`]:
/// normalised to `X:/...`, `X:/Users/<u>/rest` becomes `~/rest` unless `<u>`
/// is a Windows system folder (Public, Default, Default User, All Users), a
/// UNC path (also `//host/...`) is `<redacted>` unless it is under the current
/// home, and a SID becomes `<sid>`. `/<letter>/Users/<u>` and
/// `/mnt/<letter>/Users/<u>` are Windows homes too.
pub(super) fn mask_path(a: &str) -> String {
    if let Some(kind) = windows_path(a) {
        let home = scenery_core::home::home_dir();
        return mask_windows_path(a, kind, home.as_deref());
    }
    if !a.starts_with('/') {
        return a.to_string();
    }
    let norm = normalize_path(a);
    let parts: Vec<&str> = norm.split('/').collect();
    if let Some(user) = unix_spelled_windows_home(&parts) {
        let mut out = vec!["~"];
        out.extend_from_slice(&parts[user + 1..]);
        return scenery_core::path_mask::mask_sids(&out.join("/"));
    }
    let start = if is_home_root(&parts, 1) {
        Some(1)
    } else if parts.len() > 3 && parts[1].eq_ignore_ascii_case("var") && is_home_root(&parts, 2) {
        Some(2)
    } else if parts.len() > 2 && parts[1].eq_ignore_ascii_case("volumes") {
        if is_home_root(&parts, 3) {
            Some(3)
        } else if is_home_root(&parts, 2) {
            Some(2)
        } else {
            None
        }
    } else {
        None
    };
    match start {
        Some(i) if !SYSTEM_HOMES.contains(&parts[i + 1].to_lowercase().as_str()) => {
            let mut out = vec!["~"];
            out.extend_from_slice(&parts[i + 2..]);
            out.join("/")
        }
        Some(_) => norm,
        None => super::mcp_discovery::mask_home_dir(&norm),
    }
}

/// No name, version, path segment or identifier is this long in one run of
/// token characters; and the offset scan is quadratic in a run, so a longer run
/// counts as a secret. Same limit as the backend's `MAX_RUN`.
const MAX_RUN: usize = 256;

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-'
}

/// `text` cut into runs of token characters (`[A-Za-z0-9_.-]+`, flagged
/// `true`) and the text between them (`false`, kept verbatim by callers).
fn token_runs(text: &str) -> Vec<(&str, bool)> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let is_run = rest.starts_with(is_token_char);
        let len: usize = rest
            .chars()
            .take_while(|&c| is_token_char(c) == is_run)
            .map(char::len_utf8)
            .sum();
        let (piece, tail) = rest.split_at(len);
        out.push((piece, is_run));
        rest = tail;
    }
    out
}

/// Where in a run a credential-shaped token starts, trying every offset (the
/// run is ASCII): `pkg@1.0.0-ghp_...` has one in `1.0.0-ghp_...`, at offset 6.
fn secret_offset(run: &str) -> Option<usize> {
    (0..run.len()).find(|&i| looks_like_secret_token(&run[i..]))
}

fn has_private_key(text: &str) -> bool {
    text.contains("-----BEGIN") && text.contains("PRIVATE KEY-----")
}

/// A credential-shaped token anywhere in `a`, whatever it follows
/// (`pkg@1.0.0-ghp_...`, `/tmp/x-ghp_...`, `cfg.ghp_...`): not only at the start
/// of a run. Same rule as the backend's `text_has_secret`.
pub(super) fn secret_shaped(a: &str) -> bool {
    has_private_key(a)
        || token_runs(a)
            .into_iter()
            .any(|(run, is_run)| is_run && (run.len() > MAX_RUN || secret_offset(run).is_some()))
}

/// A long flag is kept only when it is a plain `--[A-Za-z0-9][A-Za-z0-9_-]*`
/// word (<= 64 chars after `--`) that is neither secret- nor high-entropy
/// shaped. `--token:abc` and `--ghp_...` carry data in the name itself.
/// Short flags are always fine here (attached values are handled apart).
fn flag_name_ok(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("--") else {
        return true;
    };
    let mut bytes = rest.bytes();
    let plain = rest.len() <= 64
        && bytes.next().is_some_and(|b| b.is_ascii_alphanumeric())
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    plain && !secret_shaped(rest) && !high_entropy(rest)
}

/// A positional `KEY=VALUE`'s name may be shown only when it is a plain
/// env-style name (`^[A-Za-z_][A-Za-z0-9_]{0,63}$`) that is neither secret-
/// nor high-entropy shaped (the same checks as a flag name). Same rule as the
/// backend's `_env_key_ok`.
fn env_key_ok(k: &str) -> bool {
    let mut bytes = k.bytes();
    let plain = k.len() <= 64
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_');
    plain && !secret_shaped(k) && !high_entropy(k)
}

/// A bare positional or a benign flag's value: keep it only if it is provably
/// harmless, else `<redacted>`.
///
/// Only the FIRST identifier-shaped positional is kept (`ident_kept`):
/// `npx -y pkg hunter2` keeps `pkg` and redacts `hunter2`. A benign flag's
/// value (`--from pkg`) never uses the slot up.
fn keep_or_redact_value(
    command_basename: &str,
    a: &str,
    ident_kept: &mut bool,
    consume_identifier: bool,
    ctx: Option<&MaskContext>,
) -> String {
    if a.chars().any(char::is_whitespace) || secret_shaped(a) {
        return REDACTED.to_string();
    }
    if a.contains("://") {
        return url_origin(a).unwrap_or_else(|| REDACTED.to_string());
    }
    if SAFE_WORDS.contains(&a) || is_port(a) {
        return a.to_string();
    }
    if !*ident_kept && super::mcp_discovery::validate_identifier(a, command_basename).is_some() {
        if consume_identifier {
            *ident_kept = true;
        }
        return a.to_string();
    }
    if windows_path(a).is_some() {
        return mask_windows_value(a, ctx);
    }
    if looks_like_path(a) && !high_entropy(a) {
        let masked = mask_path(a);
        return match ctx {
            Some(ctx) => mask_path_for_device(a, masked, ctx),
            None => masked,
        };
    }
    REDACTED.to_string()
}

/// Redact one launcher's `args` (see the module docs). The result has one
/// element per input element, so the shape of the command line stays legible
/// to the reviewer.
/// The value of a benign flag. Only `--from` may carry a package identifier; a
/// port is a number and a transport one of a few words, so `--port=pw` and
/// `--transport pw` (which would pass as an npm package name) are redacted.
/// `-y`, `--yes` and `--stdio` take no value.
fn benign_flag_value(
    command_basename: &str,
    flag: &str,
    value: &str,
    ident_kept: &mut bool,
    ctx: Option<&MaskContext>,
) -> String {
    match flag {
        "--port" if is_port(value) => value.to_string(),
        "--transport" if TRANSPORT_WORDS.contains(&value) => value.to_string(),
        "--from" => keep_or_redact_value(command_basename, value, ident_kept, false, ctx),
        _ => REDACTED.to_string(),
    }
}

/// Mask any credential-shaped token inside `text` with `<redacted>`, wherever
/// the token starts: `gh-ghp_<36 chars>` keeps `gh-` (a token usually sits
/// after a separator). For the identifying names a device reports (server key,
/// client name, env and header key names, the discovery slug and source path),
/// which are kept for IT to read but must not carry a secret. A private key
/// block, or a run longer than `MAX_RUN`, is redacted whole. Same rules as the
/// backend's `mask_secret_text`, tested by the golden `field_vectors`.
pub fn mask_secret_text(text: &str) -> String {
    if has_private_key(text) {
        return REDACTED.to_string();
    }
    let mut out = String::with_capacity(text.len());
    for (piece, is_run) in token_runs(text) {
        if !is_run {
            out.push_str(piece);
        } else if piece.len() > MAX_RUN {
            out.push_str(REDACTED);
        } else if let Some(i) = secret_offset(piece) {
            out.push_str(&piece[..i]);
            out.push_str(REDACTED);
        } else {
            out.push_str(piece);
        }
    }
    out
}

/// [`redact_args`] for what this device uploads: after the shared (golden)
/// rules, which know nothing of a device, each PATH argument of a Windows
/// shape (any argument on a Windows host) also has this device's names
/// masked ([`mask_path_for_device`], with [`MaskContext::current`]).
///
/// The computer name is masked in the upload body in one place,
/// `mcp_discovery::mask_item_hosts`, not here.
pub fn redact_args_for_upload(command_basename: &str, args: &[String]) -> Vec<String> {
    redact_args_with(command_basename, args, Some(&MaskContext::current()))
}

/// This device's names in an already masked path `masked` (from `original`):
/// each home in any spelling becomes `~` and a computer name standing as a
/// UNC server or URL host `<host>` (`path_mask::mask_paths_with`), and a path component that equals an
/// account name of 3 or more characters (whole component, any case) becomes
/// `~`. Only for a Windows-shaped `original`, or any path on a Windows host:
/// a Unix path on macOS or Linux is left as the shared rules give it.
fn mask_path_for_device(original: &str, masked: String, ctx: &MaskContext) -> String {
    if masked == REDACTED || !(cfg!(windows) || windows_path(original).is_some()) {
        return masked;
    }
    let out = scenery_core::path_mask::mask_paths_with(&masked, ctx);
    let names: Vec<String> = ctx
        .user_names
        .iter()
        .filter(|n| n.chars().count() >= 3)
        .map(|n| n.to_lowercase())
        .collect();
    out.split('/')
        .map(|seg| {
            if names.contains(&seg.to_lowercase()) {
                "~"
            } else {
                seg
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// A Windows switch `/<name>:<value>` or `/<name>=<value>`, `<name>` only
/// ASCII letters, digits, `-` and `_`: `(name, separator, value)`. A Unix path
/// (`/usr/bin/x`) has a `/` right after its first name, so it is never one.
fn windows_switch(a: &str) -> Option<(&str, char, &str)> {
    let rest = a.strip_prefix('/')?;
    let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))?;
    let sep = rest[end..].chars().next()?;
    (end > 0 && (sep == ':' || sep == '=')).then(|| (&rest[..end], sep, &rest[end + 1..]))
}

/// A Windows path argument. `<redacted>` whenever its Unix spelling (see
/// [`unix_spelling`]) would be redacted by the Unix rule (high-entropy, judged
/// on the raw text before any masking), when any one of its raw `\\` or
/// `/` segments is high-entropy, or when it holds a `:` after the drive's
/// (illegal in a Windows file name, so what follows it is a switch value, a
/// stream name or a secret: `C:\token:hunter2`); otherwise masked.
fn mask_windows_value(a: &str, ctx: Option<&MaskContext>) -> String {
    let unix = unix_spelling(a);
    if unix.contains(':') || high_entropy(&unix) || a.split(['\\', '/']).any(high_entropy) {
        return REDACTED.to_string();
    }
    let masked = mask_path(a);
    match ctx {
        Some(ctx) => mask_path_for_device(a, masked, ctx),
        None => masked,
    }
}

/// The Unix spelling of a Windows path, before any masking: the verbatim
/// prefix (`\\?\`, `//?/`) and the drive (`X:`) dropped, every `\\` written
/// `/`. `C:\Users\alice\x` is `/Users/alice/x`, `\\srv\sh\x` is `//srv/sh/x`.
fn unix_spelling(a: &str) -> String {
    let rest = a
        .strip_prefix(r"\\?\")
        .or_else(|| a.strip_prefix("//?/"))
        .unwrap_or(a);
    let rest = if is_drive_root(rest) {
        &rest[2..]
    } else {
        rest
    };
    rest.replace('\\', "/")
}

/// [`mask_host_words`] over every string in `value` (object keys left as
/// they are).
pub(super) fn mask_host_words_in_json(value: &mut serde_json::Value, hosts: &[String]) {
    match value {
        serde_json::Value::String(s) => *s = mask_host_words(s, hosts),
        serde_json::Value::Array(a) => a.iter_mut().for_each(|v| mask_host_words_in_json(v, hosts)),
        serde_json::Value::Object(o) => o
            .values_mut()
            .for_each(|v| mask_host_words_in_json(v, hosts)),
        _ => {}
    }
}

/// Each of `hosts` (3+ characters) as a whole word (a word joins letters,
/// digits, `_` and `-`), any case (Unicode lower-case, compared character by
/// character), becomes `<host>`. A non-ASCII name is also matched in its IDNA
/// (punycode) form, which a parsed URL holds.
pub(super) fn mask_host_words(text: &str, hosts: &[String]) -> String {
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
    let mut names: Vec<Vec<char>> = Vec::new();
    for h in hosts.iter().filter(|h| h.chars().count() >= 3) {
        names.push(h.chars().collect());
        if !h.is_ascii() {
            if let Some(idna) = reqwest::Url::parse(&format!("http://{h}/"))
                .ok()
                .and_then(|u| u.host_str().map(str::to_string))
            {
                names.push(idna.chars().collect());
            }
        }
    }
    if names.is_empty() {
        return text.to_string();
    }
    names.sort_by_key(|h| std::cmp::Reverse(h.len()));
    let same = |a: char, b: char| a == b || a.to_lowercase().eq(b.to_lowercase());
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    'scan: while i < chars.len() {
        if i == 0 || !is_word(chars[i - 1]) {
            for h in &names {
                let end = i + h.len();
                if end <= chars.len()
                    && chars[i..end].iter().zip(h).all(|(a, b)| same(*a, *b))
                    && !chars.get(end).copied().is_some_and(is_word)
                {
                    out.push_str("<host>");
                    i = end;
                    continue 'scan;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// The shared rules (golden vectors), the same on every device and on the
/// backend: see the module docs.
pub fn redact_args(command_basename: &str, args: &[String]) -> Vec<String> {
    redact_args_with(command_basename, args, None)
}

fn redact_args_with(
    command_basename: &str,
    args: &[String],
    ctx: Option<&MaskContext>,
) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    let mut ident_kept = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();

        // Whitespace-bearing arguments are shell strings or headers.
        if a.chars().any(char::is_whitespace) {
            out.push(REDACTED.to_string());
            i += 1;
            continue;
        }

        // A Windows switch is a flag: `/name:value` is `--name=value`.
        if let Some((name, sep, value)) = windows_switch(a) {
            let flag = format!("--{name}");
            out.push(if !flag_name_ok(&flag) {
                REDACTED.to_string()
            } else if BENIGN_FLAGS.contains(&flag.as_str()) {
                let v = benign_flag_value(command_basename, &flag, value, &mut ident_kept, ctx);
                format!("/{name}{sep}{v}")
            } else {
                format!("/{name}{sep}{REDACTED}")
            });
            i += 1;
            continue;
        }

        // A bare URL: origin only. Checked before `KEY=VALUE` because a query
        // string is full of `=`.
        if !is_flag(a) && a.contains("://") {
            out.push(url_origin(a).unwrap_or_else(|| REDACTED.to_string()));
            i += 1;
            continue;
        }

        if EVAL_FLAGS.contains(&a) {
            out.push(a.to_string());
            out.extend(args[i + 1..].iter().map(|_| REDACTED.to_string()));
            break;
        }

        if is_flag(a) {
            if BENIGN_BOOLEANS.contains(&a) || (BENIGN_FLAGS.contains(&a) && !takes_value(a)) {
                out.push(a.to_string());
                i += 1;
                continue;
            }
            if let Some((flag, value)) = a.split_once('=') {
                // An attached single-dash value (`-pMy=Pass`, `-pc2Vj..==`) is
                // checked BEFORE the split, which would otherwise leak the part
                // before `=`: the whole token is the secret. A bare `-p=x`
                // keeps only its name. A long flag whose name is not a plain
                // word (`--api-key:abc=xyz`) is redacted whole.
                if (!flag.starts_with("--") && flag.len() > 2) || !flag_name_ok(flag) {
                    out.push(REDACTED.to_string());
                } else if BENIGN_FLAGS.contains(&flag) {
                    out.push(format!(
                        "{flag}={}",
                        benign_flag_value(command_basename, flag, value, &mut ident_kept, ctx)
                    ));
                } else {
                    out.push(format!("{flag}={REDACTED}"));
                }
                i += 1;
                continue;
            }
            if BENIGN_BOOLEANS.contains(&a) || (BENIGN_FLAGS.contains(&a) && !takes_value(a)) {
                out.push(a.to_string());
                i += 1;
                continue;
            }
            if BENIGN_FLAGS.contains(&a) {
                out.push(a.to_string());
                if let Some(v) = args.get(i + 1).filter(|v| !is_flag(v)) {
                    out.push(benign_flag_value(
                        command_basename,
                        a,
                        v,
                        &mut ident_kept,
                        ctx,
                    ));
                    i += 2;
                } else {
                    i += 1;
                }
                continue;
            }
            // Single-dash flag with an attached value (`-pSECRET`): all secret.
            if !a.starts_with("--") && a.len() > 2 {
                out.push(REDACTED.to_string());
                i += 1;
                continue;
            }
            // Any other flag: keep the name (if it is a plain word), redact a
            // following value.
            out.push(if flag_name_ok(a) {
                a.to_string()
            } else {
                REDACTED.to_string()
            });
            if args.get(i + 1).is_some_and(|v| !is_flag(v)) {
                out.push(REDACTED.to_string());
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }

        // `KEY=VALUE`: the name stays only when it is a plain env-style name
        // that is not secret-shaped; anything else before the `=` (a base64
        // secret ending in `==`, a path, an empty name) goes whole. Nothing
        // but `=` after the first `=` is base64 padding or a bare trailing
        // `=`, not an assignment: whole too (`aGVsbG8=`, `TOKEN=`).
        if let Some((k, v)) = a.split_once('=') {
            out.push(if env_key_ok(k) && !v.bytes().all(|b| b == b'=') {
                format!("{k}={REDACTED}")
            } else {
                REDACTED.to_string()
            });
            i += 1;
            continue;
        }

        out.push(keep_or_redact_value(
            command_basename,
            a,
            &mut ident_kept,
            true,
            ctx,
        ));
        i += 1;
    }
    out
}

/// Flags in the benign set that take a value (the rest are switches).
fn takes_value(flag: &str) -> bool {
    matches!(flag, "--port" | "--transport" | "--from")
}

/// A leading `KEY=VALUE` word (an environment assignment, not an executable).
fn is_env_assignment(w: &str) -> bool {
    let Some((k, _)) = w.split_once('=') else {
        return false;
    };
    let mut b = k.bytes();
    b.next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        && b.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

/// Split a `command` string that carries its own arguments (`npx -y pkg
/// --api-key sk-...`, or Codex's `TOKEN=x node srv`) into `(executable, extra
/// args)`. Leading `KEY=VALUE` words are assignments, not the executable: they
/// become the first extra args (so they come out `KEY=<redacted>`). A command
/// with no whitespace is returned unchanged with no extras. The executable is
/// empty when nothing usable is left (only assignments, or a name that looks
/// like a credential); the caller then has no launcher context.
///
/// A quoted Windows path (`"C:\Program Files\...\node.exe" srv.js`) is the
/// executable. An UNQUOTED command whose first word is a Windows path (not a
/// `//` one): see [`take_executable`]. When a Windows command is ambiguous the
/// result has no executable and every word of the command (assignments
/// included) is kept as an extra, for the caller to upload as `<redacted>`
/// each. An executable whose file name holds a word starting with `-` is
/// never used. A Windows program whose file name is not a plain name
/// ([`plain_exe_name`]; `"C:\x\My Tool.exe" --port 3000`) is `unnamed`: no
/// executable, the words after it as extras to mask like any arguments.
pub fn split_command(command: &str) -> (String, Vec<String>) {
    let split = split_command_full(command);
    (split.exe, split.extras)
}

/// What [`split_command`] makes of a command string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitCommand {
    /// The executable; empty when there is no usable one.
    pub exe: String,
    pub extras: Vec<String>,
    /// A Windows command whose program cannot be told from its arguments, or
    /// whose file name cannot be shown: `exe` is empty and the caller uploads
    /// every word of the command and every arg as `<redacted>`.
    pub ambiguous: bool,
    /// A Windows program that is told apart from its arguments but whose
    /// file name cannot be shown (it holds a space, or is not a plain name
    /// the backend accepts): `exe` is empty, and the caller uploads no
    /// command and no package, and the args masked as for any command.
    pub unnamed: bool,
}

/// [`split_command`] with the ambiguous case told apart.
pub fn split_command_full(command: &str) -> SplitCommand {
    let done = |exe: String, extras: Vec<String>| SplitCommand {
        exe,
        extras,
        ambiguous: false,
        unnamed: false,
    };
    let mut rest_text = command.trim_start();
    let mut extras: Vec<String> = Vec::new();
    loop {
        let (w, after) = next_word(rest_text);
        if w.is_empty() || !is_env_assignment(w) {
            break;
        }
        extras.push(w.to_string());
        rest_text = after.trim_start();
    }
    let Some((first, after)) = take_executable(rest_text) else {
        // Ambiguous: every word is kept, to be redacted.
        extras.extend(rest_text.split_whitespace().map(str::to_string));
        return SplitCommand {
            exe: String::new(),
            extras,
            ambiguous: true,
            unnamed: false,
        };
    };
    if first.is_empty() {
        if extras.is_empty() {
            return done(command.to_string(), Vec::new());
        }
        return done(String::new(), extras);
    }
    let rest: Vec<String> = after.split_whitespace().map(str::to_string).collect();
    let base = first.rsplit(['/', '\\']).next().unwrap_or(first);
    // A token-shaped executable name (`/Users/a/bin/ghp_...`) is no executable,
    // with or without arguments next to it.
    // Nor is one holding a word that starts with `-` (`"C:\x\My -Tool.exe"`):
    // a flag never rides in the command name.
    if secret_shaped(base) || base.split_whitespace().any(|w| w.starts_with('-')) {
        extras.extend(rest);
        return done(String::new(), extras);
    }
    extras.extend(rest);
    // A Windows program is told apart from its arguments here, but its file
    // name is shown only when it is a plain name. `"C:\x\My Tool.exe"` would
    // go up as `My Tool.exe`, which the backend reads again as the command
    // `My` and an argument (and `npx tool.exe` as a launcher and a package).
    if is_windows_exe(first) && !plain_exe_name(base) {
        return SplitCommand {
            exe: String::new(),
            extras,
            ambiguous: false,
            unnamed: true,
        };
    }
    done(first.to_string(), extras)
}

/// A file name the backend accepts as a command (its `_EXE_NAME`,
/// `^[A-Za-z0-9_.+@-]{1,128}$`): ASCII letters, digits, `_`, `.`, `+`, `@`
/// and `-` only, so no whitespace. The backend sanitizes an uploaded command
/// again and splits or drops any other name.
fn plain_exe_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.+@-".contains(&b))
}

/// The first whitespace-separated word of `s` (which starts with no
/// whitespace) and what follows it.
fn next_word(s: &str) -> (&str, &str) {
    let end = s.find(char::is_whitespace).unwrap_or(s.len());
    s.split_at(end)
}

/// What ends a join across spaces. Not `.com`: a joined word ending in it is
/// far more often a host name or an email address than a program.
const JOIN_EXTENSIONS: &[&str] = &[".exe", ".cmd", ".bat"];

/// What makes the first word alone the program.
const PROGRAM_EXTENSIONS: &[&str] = &[".exe", ".cmd", ".bat", ".com"];

fn ends_in(w: &str, extensions: &[&str]) -> bool {
    let lower = w.to_ascii_lowercase();
    extensions.iter().any(|e| lower.ends_with(e))
}

/// The text after the last `\\` or `/` of a Windows path.
fn windows_file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// Can the file name of the Windows path `exe` be shown as a command? Not
/// when there is none (`C:\tools\`, `C:\x\..`), when it holds `=`, when the
/// path holds a `:` after the drive's (illegal in a file name, so it is a
/// switch or a secret), or when the path is a person's home folder itself
/// (`C:\Users\Alice`, this device's own home): its last segment is then the
/// account name, not a program.
fn windows_exe_usable(exe: &str) -> bool {
    let name = windows_file_name(exe);
    let home = mask_path(exe);
    !(name.is_empty() || name == "." || name == "..")
        && !name.contains('=')
        && !unix_spelling(exe).contains(':')
        && home.trim_end_matches('/') != "~"
}

/// `words` start under `<drive>:\Program Files`, `<drive>:\Program Files (x86)`
/// or `<drive>:\ProgramData` (any case, either separator), the folders where a
/// program's path holds spaces by design.
///
/// A test on the RAW words, nothing normalised: the first word is `X:` and
/// one separator, then exactly `Program` (the second word then starts with
/// `Files` and a separator, or is exactly `Files` and the third starts with
/// `(x86)` and a separator), or starts with `ProgramData` and a separator.
/// So `\\?\C:\Program Files\...` and `C:\\Program Files\...` are not under a
/// root (ambiguous), and `C:\ProgramData\..\x y\t.exe` is: whatever the
/// folders are, only the file name is uploaded.
fn under_program_root(words: &[&str]) -> bool {
    let is_sep = |c: char| c == '\\' || c == '/';
    let Some(first) = words.first() else {
        return false;
    };
    if !is_drive_root(first) {
        return false;
    }
    let after_drive = &first[3..];
    let lower = after_drive.to_ascii_lowercase();
    if lower
        .strip_prefix("programdata")
        .is_some_and(|r| r.starts_with(is_sep))
    {
        return true;
    }
    if lower != "program" {
        return false;
    }
    let Some(second) = words.get(1).map(|w| w.to_ascii_lowercase()) else {
        return false;
    };
    if second
        .strip_prefix("files")
        .is_some_and(|r| r.starts_with(is_sep))
    {
        return true;
    }
    second == "files"
        && words
            .get(2)
            .map(|w| w.to_ascii_lowercase())
            .is_some_and(|w| {
                w.strip_prefix("(x86)")
                    .is_some_and(|r| r.starts_with(is_sep))
            })
}

/// The executable at the start of `s` and the text after it (see
/// [`split_command`]). `None`: an ambiguous Windows command.
///
/// What a Windows command may upload is ONE FILE NAME: the text after the
/// last `\` or `/` of the executable's path, and only a plain one
/// ([`plain_exe_name`], checked by [`split_command_full`]). Folder names
/// never leave the device, so a space is accepted only inside them.
///
/// Unquoted, with a Windows path (not a `//` one) as the first word:
/// - the first word is the executable when it ends in `.exe`, `.cmd`, `.bat`
///   or `.com`, when it is the last word, or when the next word starts with
///   `-` or `/` or starts a new path (`X:\`, `X:/`, `\\`, `//`);
/// - otherwise words are joined across spaces only when the first words lie
///   under `X:\Program Files`, `X:\Program Files (x86)` or `X:\ProgramData`
///   (a test on the raw words, see [`under_program_root`]): up to the first
///   word that ends in `.exe`, `.cmd` or `.bat` (not `.com`), no joined word
///   holding `=` or starting with `-` (or `/`, or a new path), and the joined
///   path's file name holding no whitespace
///   (`C:\Program Files\App\run hunter2 x.exe` would name the program
///   `run hunter2 x.exe`);
/// - anything else is ambiguous (`None`): a word may be part of an account
///   name or a secret.
///
/// Quoted or not, a Windows executable that [`windows_exe_usable`] refuses is
/// ambiguous too.
///
/// Whitespace of any kind (tabs too) separates words.
fn take_executable(s: &str) -> Option<(&str, &str)> {
    let found = find_executable(s)?;
    (!is_windows_exe(found.0) || windows_exe_usable(found.0)).then_some(found)
}

/// A Windows path that is read as a Windows executable. `//...` stays a Unix
/// command, split as before.
fn is_windows_exe(w: &str) -> bool {
    windows_path(w).is_some() && !w.starts_with("//")
}

fn find_executable(s: &str) -> Option<(&str, &str)> {
    if let Some(inner) = s.strip_prefix('"') {
        if let Some(close) = inner.find('"') {
            let path = &inner[..close];
            if is_windows_exe(path) {
                return Some((path, &inner[close + 1..]));
            }
        }
    }
    let (word, after) = next_word(s);
    if !is_windows_exe(word) || after.trim().is_empty() || ends_in(word, PROGRAM_EXTENSIONS) {
        return Some((word, after));
    }
    let words: Vec<&str> = s.split_whitespace().collect();
    let next = words.get(1).copied().unwrap_or_default();
    if next.starts_with(['-', '/']) || starts_new_path(next) {
        return Some((word, after));
    }
    if !under_program_root(&words) {
        return None;
    }
    let mut end = word.len();
    loop {
        let tail = &s[end..];
        let skip = tail.len() - tail.trim_start().len();
        if skip == tail.len() {
            return None;
        }
        let (w, _) = next_word(&s[end + skip..]);
        if w.contains('=') || w.starts_with(['-', '/']) || starts_new_path(w) {
            return None;
        }
        end += skip + w.len();
        if ends_in(w, JOIN_EXTENSIONS) {
            let joined = &s[..end];
            // Only folder names may hold a space: they are never uploaded.
            let plain = !windows_file_name(joined).contains(char::is_whitespace);
            return plain.then_some((joined, &s[end..]));
        }
    }
}

/// Public package a launcher invocation names, split for the registry fetch.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PackageRef {
    /// `npm` | `pypi` | `docker`
    pub ecosystem: String,
    pub name: String,
    /// Pinned version, tag or digest when the identifier carries one.
    pub version: Option<String>,
}

/// Split a validated `package_identifier` for `command_basename`.
pub fn package_of(command_basename: &str, identifier: &str) -> Option<PackageRef> {
    match command_basename {
        "npx" | "bunx" | "pnpm" => {
            let at = identifier.rfind('@').filter(|&i| i > 0);
            let (name, version) = match at {
                Some(i) => (&identifier[..i], Some(identifier[i + 1..].to_string())),
                None => (identifier, None),
            };
            Some(PackageRef {
                ecosystem: "npm".into(),
                name: name.into(),
                version,
            })
        }
        "uvx" | "pipx" => {
            let (name, version) = match identifier.split_once("==") {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (identifier, None),
            };
            Some(PackageRef {
                ecosystem: "pypi".into(),
                name: name.into(),
                version,
            })
        }
        "docker" => {
            let (base, digest) = match identifier.split_once('@') {
                Some((b, d)) => (b, Some(d.to_string())),
                None => (identifier, None),
            };
            let last_slash = base.rfind('/').map_or(0, |i| i + 1);
            let (name, tag) = match base[last_slash..].rfind(':') {
                Some(i) => (
                    &base[..last_slash + i],
                    Some(base[last_slash + i + 1..].to_string()),
                ),
                None => (base, None),
            };
            Some(PackageRef {
                ecosystem: "docker".into(),
                name: name.into(),
                version: digest.or(tag),
            })
        }
        _ => None,
    }
}

#[cfg(test)]
#[path = "mcp_args_tests.rs"]
mod tests;
