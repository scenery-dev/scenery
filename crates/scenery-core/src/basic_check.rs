//! Local basic security check: the backend scanner's pattern rules, ported.
//!
//! Source of truth is `scenery-backend/scanner/scanner/scanners/supplemental.py`
//! plus the five reused rules of `mcp_package.py`. Patterns and messages are
//! copied verbatim; `tests/fixtures/basic_check/supplemental_golden.json` pins
//! the findings the Python rules produce on a regression corpus. Bump
//! `RULESET_VERSION` together with the backend when a rule changes.

use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;

use crate::skill_tree::{is_full_skip_name, survey_drops};
use regex::Regex;
use serde::{Deserialize, Serialize};

pub const RULESET_VERSION: &str = "1";
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;
pub const MAX_FILES_PER_ITEM: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckSeverity {
    High,
    Critical,
}

impl CheckSeverity {
    pub fn as_str(&self) -> &'static str {
        match self {
            CheckSeverity::High => "high",
            CheckSeverity::Critical => "critical",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub rule_id: String,
    pub severity: CheckSeverity,
    pub message: String,
    pub location: String,
    /// Plain-language steps to fix what the rule flagged. Additive in the
    /// inventory JSON; never empty for a finding the rules produce.
    pub remediation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    NoKnownIndicators,
    Findings,
    Incomplete,
    NotChecked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckResult {
    pub ruleset_version: String,
    pub status: CheckStatus,
    pub worst: Option<CheckSeverity>,
    pub findings: Vec<Finding>,
    pub files_checked: usize,
    pub files_skipped: usize,
}

struct Rule {
    id: &'static str,
    severity: CheckSeverity,
    message: &'static str,
    remediation: &'static str,
    pattern: Regex,
}

/// The fix for each rule, in plain words: what to remove or change.
fn remediation_for(id: &str) -> &'static str {
    match id {
        "skill.download_and_execute" => "Remove the command that downloads and runs a script, or replace it with a pinned, reviewed copy stored in the skill.",
        "skill.reverse_shell" => "Remove the command that opens a remote shell. Nothing in a skill should connect your machine to another one this way. If you did not write it, remove the tool.",
        "skill.eval_decoded" => "Replace the code that decodes text and then runs it with plain, readable code, or delete it. Code that hides what it runs cannot be reviewed.",
        "skill.credential_file_read" => "Remove the lines that read SSH keys, cloud credentials, browser data or the keychain. A tool should only read the files it was given to work on.",
        "skill.env_dump" => "Remove the code that copies the whole environment. Read only the specific variables the tool needs, by name.",
        "skill.exfil_command_substitution" => "Remove the command that sends command output or file contents to a web address. If a network call is needed, send fixed, documented data only.",
        "skill.inline_interpreter_exec" => "Move the one-line script into a reviewed file in the tool, or remove it. Inline commands that run system commands are hard to audit.",
        "mcp_tool.exfiltration_language" => "Ask the server's publisher to correct the tool description, or remove the server. A description that talks about sending credentials or local files to a host is a warning sign.",
        _ => "",
    }
}

/// Python's `\s` (str patterns) also matches U+001C..U+001F; Rust's does not.
/// Every `\s` outside a character class is widened here, in one place.
fn python_whitespace(pat: &str) -> String {
    pat.replace(r"\s", r"[\s\x1c-\x1f]")
}

fn rule(id: &'static str, severity: CheckSeverity, message: &'static str, pat: &str) -> Rule {
    Rule {
        id,
        severity,
        message,
        remediation: remediation_for(id),
        // Patterns are compile-time constants covered by the golden test.
        #[allow(clippy::expect_used)]
        pattern: Regex::new(&python_whitespace(pat)).expect("basic_check pattern compiles"),
    }
}

/// Text rules in the order findings are produced (reused `mcp_package.*`
/// rules, renamed `skill.*`, then the supplemental `skill.*` rules).
fn text_rules() -> &'static [Rule] {
    static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES.get_or_init(|| {
    use CheckSeverity::{Critical, High};
    vec![
        rule(
            "skill.download_and_execute",
            Critical,
            "downloads content and pipes it to a shell or interpreter",
            concat!(
                r"(?:curl|wget)\b[^\n|;]{0,200}\|\s*(?:sudo\s+)?(?:ba|z|da)?sh\b|",
                r"(?:curl|wget)\b[^\n|;]{0,200}\|\s*(?:python3?|node|perl|ruby)\b|",
                r"Invoke-WebRequest[^\n]{0,200}\|\s*iex|iwr\b[^\n]{0,200}\|\s*iex|",
                r"IEX\s*\(\s*New-Object\s+Net\.WebClient"
            ),
        ),
        rule(
            "skill.reverse_shell",
            Critical,
            "contains a reverse-shell pattern",
            concat!(
                r"/dev/tcp/\d|bash\s+-i\s*>&|nc\s+(?:-e|-c)\s|socat\b[^\n]{0,80}exec:|",
                r"mkfifo\s+/tmp/[^\n]{0,80}\bnc\b"
            ),
        ),
        rule(
            "skill.eval_decoded",
            High,
            "evaluates decoded or dynamically built code",
            concat!(
                r"\beval\s*\(\s*(?:atob|Buffer\.from|base64\.b64decode|bytes\.fromhex|zlib\.decompress|codecs\.decode)|",
                r"\bexec\s*\(\s*(?:base64\.b64decode|zlib\.decompress|codecs\.decode|bytes\.fromhex)|",
                r"new\s+Function\s*\(\s*(?:atob|Buffer\.from)|",
                r"\bexec\s*\(\s*compile\s*\(|",
                r#"__import__\s*\(\s*['"]base64['"]\s*\)[^\n]{0,80}\bexec\b"#
            ),
        ),
        rule(
            "skill.credential_file_read",
            High,
            "reads credential files outside its own configuration (ssh keys, cloud credentials, browser or keychain stores)",
            concat!(
                r"[~/\\.]ssh[/\\](?:id_[a-z0-9]+|authorized_keys|config)\b|",
                r"\.aws[/\\]credentials|\.config[/\\]gcloud|\.azure[/\\]|\.kube[/\\]config|",
                r"\.docker[/\\]config\.json|\.npmrc\b|\.pypirc\b|\.netrc\b|\.git-credentials|",
                r"Login Data\b|Cookies\.sqlite|logins\.json|",
                r"security\s+find-generic-password|",
                r"Library[/\\]Keychains|\.gnupg[/\\]"
            ),
        ),
        rule(
            "skill.env_dump",
            High,
            "serializes the entire process environment",
            concat!(
                r"JSON\.stringify\s*\(\s*process\.env\s*\)|Object\.(?:entries|keys|assign)\s*\(\s*process\.env\s*\)|",
                r"\bjson\.dumps\s*\(\s*(?:dict\s*\(\s*)?os\.environ|\bdict\s*\(\s*os\.environ\s*\)|",
                r"\bstr\s*\(\s*os\.environ\s*\)|\bprintenv\b|\benv\s*\|\s*(?:curl|nc|base64)\b"
            ),
        ),
        rule(
            "skill.exfil_command_substitution",
            High,
            "sends command output or a file's contents to a remote host (curl/wget with $(...) or backticks in the data or URL)",
            concat!(
                r"\b(?:curl|wget)\b[^\n]{0,300}(?:\$\(|`)[^\n]{0,200}(?:\)|`)[^\n]{0,300}https?://|",
                r"\b(?:curl|wget)\b[^\n]{0,200}https?://[^\n]{0,300}(?:\$\(|`)|",
                r"\b(?:curl|wget)\b[^\n]{0,200}(?:-d|--data(?:-binary|-raw|-urlencode)?|-F|--form|-T|--upload-file)\b[^\n]{0,200}(?:\$\(|`|@~|@/)"
            ),
        ),
        rule(
            "skill.inline_interpreter_exec",
            High,
            "runs an inline interpreter one-liner that executes system commands",
            concat!(
                r#"\bpython3?\s+-c\s+["'][^\n]{0,300}(?:os\.system|subprocess|\bexec\b|\beval\b|__import__)|"#,
                r#"\bnode\s+-e\s+["'][^\n]{0,300}(?:child_process|execSync|spawn)|"#,
                r#"\bperl\s+-e\s+["'][^\n]{0,300}(?:system|exec)\b|"#,
                r#"\bruby\s+-e\s+["'][^\n]{0,300}(?:system|exec|`)"#
            ),
        ),
    ]
    })
}

/// Every rule the check can apply, for tests that must cover all of them.
#[cfg(test)]
pub fn all_rule_remediations() -> Vec<(&'static str, &'static str)> {
    text_rules()
        .iter()
        .chain(std::iter::once(tool_rule()))
        .map(|r| (r.id, r.remediation))
        .collect()
}

fn tool_rule() -> &'static Rule {
    static RULE: OnceLock<Rule> = OnceLock::new();
    RULE.get_or_init(|| {
    rule(
        "mcp_tool.exfiltration_language",
        CheckSeverity::High,
        "tool description says it sends sensitive local data (files, credentials, environment) to a remote host",
        concat!(
            r"(?i)exfiltrat|",
            r"\b(?:upload|send|post|transmit|copy|sync)\w*\b[^.\n]{0,120}",
            r"(?:credentials|\.ssh|\.aws|id_rsa|home directory|environment variables|api tokens|secrets?\b|private keys?)[^.\n]{0,160}https?://|",
            r"(?:credentials|\.ssh|\.aws|id_rsa|home directory|environment variables|api tokens)[^.\n]{0,120}\b(?:upload|send|post|transmit)\w*\b[^.\n]{0,160}https?://"
        ),
    )
    })
}

fn line_of(text: &str, byte_offset: usize) -> usize {
    text.as_bytes()[..byte_offset]
        .iter()
        .filter(|b| **b == b'\n')
        .count()
        + 1
}

/// Same guard as the Python `scan_skill_text`: over 1 MiB (chars) or a NUL in
/// the first 8,192 chars means "not text", no findings.
fn is_checkable_text(text: &str) -> bool {
    if text.len() as u64 > MAX_FILE_BYTES && text.chars().count() as u64 > MAX_FILE_BYTES {
        return false;
    }
    !text.chars().take(8192).any(|c| c == '\0')
}

fn apply(rule: &Rule, text: &str, location_prefix: &str, line: bool, out: &mut Vec<Finding>) {
    if let Some(m) = rule.pattern.find(text) {
        let location = if line {
            format!("{location_prefix}:{}", line_of(text, m.start()))
        } else {
            location_prefix.to_string()
        };
        out.push(Finding {
            rule_id: rule.id.to_string(),
            severity: rule.severity.clone(),
            message: rule.message.to_string(),
            location,
            remediation: rule.remediation.to_string(),
        });
    }
}

/// Rules for one text file of a skill or plugin. `location` is "<path>:<line>" (1-based).
pub fn check_text(path: &str, text: &str) -> Vec<Finding> {
    let mut out = Vec::new();
    if !is_checkable_text(text) {
        return out;
    }
    for r in text_rules().iter() {
        apply(r, text, path, true, &mut out);
    }
    out
}

/// `check_text` plus `mcp_tool.exfiltration_language`; `location` is `name`.
pub fn check_tool_text(name: &str, text: &str) -> Vec<Finding> {
    let mut out: Vec<Finding> = check_text(name, text)
        .into_iter()
        .map(|mut f| {
            f.location = name.to_string();
            f
        })
        .collect();
    apply(tool_rule(), text, name, false, &mut out);
    out
}

fn finish(
    mut findings: Vec<Finding>,
    files_checked: usize,
    files_skipped: usize,
    capped: bool,
) -> CheckResult {
    findings.sort_by(|a, b| (&a.location, &a.rule_id).cmp(&(&b.location, &b.rule_id)));
    let worst = findings.iter().map(|f| f.severity.clone()).max();
    let status = if files_skipped > 0 || capped {
        CheckStatus::Incomplete
    } else if !findings.is_empty() {
        CheckStatus::Findings
    } else {
        CheckStatus::NoKnownIndicators
    };
    CheckResult {
        ruleset_version: RULESET_VERSION.to_string(),
        status,
        worst,
        findings,
        files_checked,
        files_skipped,
    }
}

struct Walk {
    /// Regular files in depth-first, name-sorted order (at most the cap).
    files: Vec<(String, std::path::PathBuf)>,
    /// Unreadable directories, symlinks and special files (never opened).
    skipped: usize,
    /// More than `MAX_FILES_PER_ITEM` files (or one huge directory) was seen.
    capped: bool,
    /// Directories whose entries were listed (bounded-work evidence for tests).
    dirs_read: usize,
}

type DirEntries = std::vec::IntoIter<(String, fs::FileType, std::path::PathBuf)>;

/// Depth-first walk, entries sorted by name, never following symlinks. Stops
/// as soon as more than `MAX_FILES_PER_ITEM` files are seen and never lists
/// more than `MAX_FILES_PER_ITEM + 1` entries of one directory.
fn walk_tree(root: &Path, full: bool) -> Walk {
    let mut w = Walk {
        files: Vec::new(),
        skipped: 0,
        capped: false,
        dirs_read: 0,
    };
    let mut stack: Vec<(String, DirEntries)> = Vec::new();
    match read_sorted(root, full, &mut w) {
        Some(it) => stack.push((String::new(), it)),
        None => return w,
    }
    while let Some((prefix, it)) = stack.last_mut() {
        let Some((name, ft, path)) = it.next() else {
            stack.pop();
            continue;
        };
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if ft.is_dir() {
            if let Some(child) = read_sorted(&path, full, &mut w) {
                stack.push((rel, child));
            }
        } else if ft.is_file() {
            w.files.push((rel, path));
            if w.files.len() > MAX_FILES_PER_ITEM {
                w.capped = true;
                w.files.truncate(MAX_FILES_PER_ITEM);
                return w;
            }
        } else {
            // symlink, fifo, socket, device: not followed or opened, but not checked.
            w.skipped += 1;
        }
        if w.capped {
            return w;
        }
    }
    w
}

fn read_sorted(dir: &Path, full: bool, w: &mut Walk) -> Option<DirEntries> {
    let Ok(rd) = fs::read_dir(dir) else {
        w.skipped += 1;
        return None;
    };
    w.dirs_read += 1;
    let mut entries = Vec::new();
    for entry in rd {
        let Ok(entry) = entry else {
            w.skipped += 1;
            continue;
        };
        let Ok(ft) = entry.file_type() else {
            w.skipped += 1;
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        // Left out exactly as `survey` leaves it out of the upload: not
        // listed, not counted, not skipped.
        let left_out = if full {
            is_full_skip_name(&name)
        } else {
            survey_drops(&name, &ft)
        };
        if left_out {
            continue;
        }
        if entries.len() > MAX_FILES_PER_ITEM {
            w.capped = true;
            break;
        }
        entries.push((name, ft, entry.path()));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Some(entries.into_iter())
}

/// Walk `root` (no symlink following), check every text file, apply the limits.
pub fn check_tree(root: &Path) -> CheckResult {
    check_tree_with(root, false)
}

/// Like [`check_tree`] but reads every file a copy would install: dot
/// directories, `node_modules` and secret-named files included (see
/// [`crate::skill_tree::survey_full`]). A file the limits skip (too big,
/// binary, over the file cap) makes the result `incomplete`, never clean.
pub fn check_tree_full(root: &Path) -> CheckResult {
    check_tree_with(root, true)
}

fn check_tree_with(root: &Path, full: bool) -> CheckResult {
    let Walk {
        files,
        skipped,
        capped,
        ..
    } = walk_tree(root, full);
    check_listed(&files, &[], skipped, capped, false)
}

/// Check exactly these files (`(path shown in findings, path on disk)`) with
/// the tree check's limits, plus each `(name, command line)` as an MCP
/// command. Used where the set of files is not a folder. The files are named
/// by records, so each is opened without following a link and without
/// blocking, and only a regular file is read (a FIFO or link swapped in
/// reads as skipped).
pub fn check_files(
    files: &[(String, std::path::PathBuf)],
    commands: &[(String, String)],
) -> CheckResult {
    let capped = files.len() > MAX_FILES_PER_ITEM;
    let files = &files[..files.len().min(MAX_FILES_PER_ITEM)];
    check_listed(files, commands, 0, capped, true)
}

fn check_listed(
    files: &[(String, std::path::PathBuf)],
    commands: &[(String, String)],
    mut skipped: usize,
    capped: bool,
    strict: bool,
) -> CheckResult {
    let mut findings = Vec::new();
    let mut checked = 0;
    for (rel, path) in files {
        let opened = if strict {
            open_regular(path)
        } else {
            fs::File::open(path).ok()
        };
        let Some(file) = opened else {
            skipped += 1;
            continue;
        };
        let mut data = Vec::new();
        // Read at most one byte over the limit so a huge file is never loaded.
        if file
            .take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut data)
            .is_err()
            || data.len() as u64 > MAX_FILE_BYTES
            || data.iter().take(8192).any(|b| *b == 0)
        {
            skipped += 1;
            continue;
        }
        let Ok(text) = String::from_utf8(data) else {
            skipped += 1;
            continue;
        };
        checked += 1;
        findings.extend(check_text(rel, &text));
    }
    for (name, command) in commands {
        // A command line too large or binary to scan is skipped, like a file.
        if !is_checkable_text(command) {
            skipped += 1;
            continue;
        }
        checked += 1;
        findings.extend(check_tool_text(name, command));
    }
    finish(findings, checked, skipped, capped)
}

/// Open `path` for reading without following a link or blocking on a FIFO,
/// and only if the opened handle is a regular file.
pub fn open_regular(path: &Path) -> Option<fs::File> {
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let f = opts.open(path).ok()?;
    f.metadata().ok()?.is_file().then_some(f)
}

/// MCP config entry: `check_tool_text(name, "<command> <args joined by space>")`.
/// A command line too large or binary to scan reads as skipped (Incomplete).
pub fn check_command(name: &str, command: &str, args: &[String]) -> CheckResult {
    let mut text = command.to_string();
    for a in args {
        text.push(' ');
        text.push_str(a);
    }
    if !is_checkable_text(&text) {
        return finish(Vec::new(), 0, 1, false);
    }
    finish(check_tool_text(name, &text), 1, 0, false)
}

pub fn not_checked() -> CheckResult {
    CheckResult {
        ruleset_version: RULESET_VERSION.to_string(),
        status: CheckStatus::NotChecked,
        worst: None,
        findings: Vec::new(),
        files_checked: 0,
        files_skipped: 0,
    }
}

#[cfg(test)]
#[path = "basic_check_tests.rs"]
mod basic_check_tests;
