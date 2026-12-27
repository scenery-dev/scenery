//! Symlink- and special-file-safe tree copy and fingerprint.
//!
//! Every place that backs up, restores or stages a user's directory goes
//! through here. The naive recursive copy these replace used `metadata()`
//! (which follows links) and `fs::copy` (which opens FIFOs and blocks
//! forever), so a symlink loop recursed until the stack overflowed (an abort,
//! not a panic: the daemon died, and since the skill was retried every tick it
//! crash-looped) and a FIFO hung the thread.
//!
//! Rules:
//! - Walk with `symlink_metadata`. Never follow a link.
//! - A symlink is copied as a symlink (same target text), never as the
//!   content it points at. Backup and restore therefore round-trip links.
//! - Anything that is not a regular file, directory or symlink (FIFO, socket,
//!   device) is skipped and reported in [`CopyStats::skipped_special`].
//! - File count, total bytes and depth are capped ([`CopyLimits`]); exceeding
//!   a cap is an error, so a backup that could not be completed is never
//!   mistaken for a full one.
//!
//! Windows (decided through [`crate::reparse::classify`], never followed):
//! - A junction is copied as a junction to the same target (its absolute
//!   `X:\...` path, as an absolute Unix symlink keeps its text), and a folder
//!   symlink is made as a junction to the same target (a relative target is
//!   resolved against the copy's folder, so it points inside the copy as the
//!   Unix copy's relative link does). Links are made after every file and
//!   folder is copied, so a relative target exists by then. A junction whose
//!   target is inside the source still points into the source, so it
//!   dangles once the source is gone (a link is never followed or written
//!   through, so nothing is lost but the link). A folder link
//!   that cannot be made (a target on another computer, a missing target) is
//!   left out and recorded as `dir_link_not_possible`, never copied deep.
//! - A file symlink is made as a file symlink with the same text. Without the
//!   symlink privilege (ERROR_PRIVILEGE_NOT_HELD) it is copied as its
//!   target's content when the target resolves to a plain file inside the
//!   copied tree, otherwise left out and recorded as
//!   `file_link_needs_privilege`.
//! - Any other reparse point (an online-only file, a volume mount point and
//!   so on) is never opened: left out and recorded as
//!   `not_a_link_reparse_point`.
//! - Nothing is written through a link at the destination.
//!
//! Everything left out on Windows is in [`CopyStats::skipped`] as
//! `"<relative / path> (<reason>)"` and logged at warn with those relative
//! paths only.

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Caps applied to every tree walk.
#[derive(Debug, Clone, Copy)]
pub struct CopyLimits {
    pub max_files: usize,
    pub max_bytes: u64,
    pub max_depth: usize,
}

impl Default for CopyLimits {
    fn default() -> Self {
        Self {
            max_files: 50_000,
            max_bytes: 1024 * 1024 * 1024,
            max_depth: 64,
        }
    }
}

/// What a copy did.
#[derive(Debug, Default, Clone)]
pub struct CopyStats {
    /// Regular files copied.
    pub files: usize,
    /// Bytes of regular-file content copied.
    pub bytes: u64,
    /// Symlinks recreated as symlinks.
    pub symlinks: usize,
    /// FIFOs, sockets and devices that were left out.
    pub skipped_special: Vec<PathBuf>,
    /// Windows: entries left out, each `"<relative / path> (<reason>)"`
    /// (reasons [`SKIP_FILE_LINK_NEEDS_PRIVILEGE`],
    /// [`SKIP_NOT_A_LINK_REPARSE_POINT`], [`SKIP_DIR_LINK_NOT_POSSIBLE`]).
    /// Always empty on macOS and Linux.
    pub skipped: Vec<String>,
}

/// A file symlink Windows would not make (no symlink privilege) whose target
/// is not a plain file inside the copied tree.
pub const SKIP_FILE_LINK_NEEDS_PRIVILEGE: &str = "file_link_needs_privilege";
/// A reparse point that is not a link: never opened, so never copied.
pub const SKIP_NOT_A_LINK_REPARSE_POINT: &str = "not_a_link_reparse_point";
/// A junction or folder symlink whose copy could not be made as a junction.
pub const SKIP_DIR_LINK_NOT_POSSIBLE: &str = "dir_link_not_possible";

/// A short token that is unique across processes and calls: nanoseconds, pid
/// and a process-wide counter. Used for staging dirs and backup dir names so
/// two attempts in the same second never share a directory.
pub fn unique_token() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!(
        "{:x}-{}-{}",
        nanos,
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

/// Copy `src` (file, directory or symlink) to `dest` with the default caps.
pub fn copy_tree(src: &Path, dest: &Path) -> Result<CopyStats> {
    copy_tree_with(src, dest, &CopyLimits::default())
}

/// [`copy_tree`] with explicit caps.
///
/// Windows: after a successful copy the executable bits recorded under `src`
/// are recorded under `dest` too ([`crate::exec_bit::copied`]; a no-op on
/// macOS and Linux, where the mode travels with the file).
pub fn copy_tree_with(src: &Path, dest: &Path, limits: &CopyLimits) -> Result<CopyStats> {
    let stats = copy_tree_inner(src, dest, limits)?;
    crate::exec_bit::copied(src, dest);
    Ok(stats)
}

fn copy_tree_inner(src: &Path, dest: &Path, limits: &CopyLimits) -> Result<CopyStats> {
    let mut c = Copier {
        #[cfg(windows)]
        root: src,
        limits,
        stats: CopyStats::default(),
        #[cfg(windows)]
        root_is_dir: false,
        #[cfg(windows)]
        links: Vec::new(),
    };
    #[cfg(windows)]
    {
        use crate::reparse::Entry;
        match crate::reparse::classify(src).with_context(|| format!("stat {}", src.display()))? {
            Entry::OtherReparse { .. } => bail!(
                "refusing to copy {}: not a regular file, directory or symlink",
                src.display()
            ),
            Entry::Link(kind) => {
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent)
                        .with_context(|| format!("creating {}", parent.display()))?;
                }
                c.defer_link(src, dest, kind)?;
                c.make_links()?;
                return Ok(c.finish());
            }
            _ => {}
        }
    }
    let meta = fs::symlink_metadata(src).with_context(|| format!("stat {}", src.display()))?;
    let ft = meta.file_type();
    if ft.is_dir() {
        #[cfg(windows)]
        {
            c.root_is_dir = true;
        }
        c.copy_dir(src, dest, 0)?;
    } else if ft.is_symlink() || ft.is_file() {
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        c.copy_leaf(src, dest, &meta)?;
    } else {
        bail!(
            "refusing to copy {}: not a regular file, directory or symlink",
            src.display()
        );
    }
    #[cfg(windows)]
    c.make_links()?;
    Ok(c.finish())
}

/// One copy in progress.
struct Copier<'a> {
    /// Windows: what `copy_tree` was asked to copy; entries are named
    /// relative to it.
    #[cfg(windows)]
    root: &'a Path,
    limits: &'a CopyLimits,
    stats: CopyStats,
    /// Windows: `root` is a folder, so a link target can be inside it.
    #[cfg(windows)]
    root_is_dir: bool,
    /// Windows: links found, made once every file and folder is in place.
    #[cfg(windows)]
    links: Vec<(PathBuf, PathBuf, crate::reparse::LinkKind)>,
}

impl Copier<'_> {
    fn finish(self) -> CopyStats {
        if !self.stats.skipped.is_empty() {
            tracing::warn!(
                skipped = ?self.stats.skipped,
                "safe_copy: some entries were left out of the copy"
            );
        }
        self.stats
    }

    fn copy_dir(&mut self, src: &Path, dest: &Path, depth: usize) -> Result<()> {
        if depth > self.limits.max_depth {
            bail!(
                "refusing to copy {}: directory nesting deeper than {}",
                src.display(),
                self.limits.max_depth
            );
        }
        #[cfg(windows)]
        refuse_link_at(dest)?;
        fs::create_dir_all(dest).with_context(|| format!("creating {}", dest.display()))?;
        for entry in fs::read_dir(src).with_context(|| format!("reading {}", src.display()))? {
            let entry = entry.with_context(|| format!("reading entry in {}", src.display()))?;
            let from = entry.path();
            let to = dest.join(entry.file_name());
            #[cfg(windows)]
            if self.windows_entry(&from, &to)? {
                continue;
            }
            let meta =
                fs::symlink_metadata(&from).with_context(|| format!("stat {}", from.display()))?;
            if meta.file_type().is_dir() {
                self.copy_dir(&from, &to, depth + 1)?;
            } else {
                self.copy_leaf(&from, &to, &meta)?;
            }
        }
        Ok(())
    }

    fn copy_leaf(&mut self, from: &Path, to: &Path, meta: &fs::Metadata) -> Result<()> {
        let limits = self.limits;
        let ft = meta.file_type();
        #[cfg(windows)]
        if ft.is_symlink() {
            // Classified as a link a moment ago in `windows_entry`, or a
            // single-entry copy: made with the other links at the end.
            return self.defer_link(from, to, crate::reparse::LinkKind::Symlink);
        }
        let stats = &mut self.stats;
        if !ft.is_symlink() && !ft.is_file() {
            tracing::warn!(path = %from.display(), "safe_copy: skipping special file (FIFO/socket/device)");
            stats.skipped_special.push(from.to_path_buf());
            return Ok(());
        }
        if stats.files + stats.symlinks + 1 > limits.max_files {
            bail!(
                "refusing to copy {}: more than {} files",
                from.display(),
                limits.max_files
            );
        }
        #[cfg(not(windows))]
        if ft.is_symlink() {
            let target =
                fs::read_link(from).with_context(|| format!("readlink {}", from.display()))?;
            replace_with_symlink(&target, to)?;
            stats.symlinks += 1;
            return Ok(());
        }
        if stats.bytes.saturating_add(meta.len()) > limits.max_bytes {
            bail!(
                "refusing to copy {}: more than {} bytes",
                from.display(),
                limits.max_bytes
            );
        }
        // `to` may already be a symlink (merge into an existing tree): `fs::copy`
        // would write THROUGH it.
        #[cfg(not(windows))]
        if let Ok(existing) = fs::symlink_metadata(to) {
            if existing.file_type().is_symlink() {
                fs::remove_file(to).with_context(|| format!("removing {}", to.display()))?;
            }
        }
        #[cfg(windows)]
        clear_link_at(to)?;
        fs::copy(from, to)
            .with_context(|| format!("copying {} to {}", from.display(), to.display()))?;
        stats.files += 1;
        stats.bytes += meta.len();
        Ok(())
    }
}

#[cfg(not(windows))]
fn replace_with_symlink(target: &Path, link: &Path) -> Result<()> {
    if let Ok(existing) = fs::symlink_metadata(link) {
        if existing.file_type().is_dir() {
            bail!(
                "cannot create symlink {}: a directory is in the way",
                link.display()
            );
        }
        fs::remove_file(link).with_context(|| format!("removing {}", link.display()))?;
    }
    make_symlink(target, link)
        .with_context(|| format!("symlink {} -> {}", link.display(), target.display()))
}

/// A link inside a copied tree, made as a link with its target exactly as
/// read (not a folder link to a skill, so not `crate::links`; tree copying
/// has its own plan).
#[cfg(unix)]
#[allow(clippy::disallowed_methods)]
fn make_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
impl Copier<'_> {
    /// `from` relative to what is being copied, `/`-separated (the name
    /// alone for a single entry), for [`CopyStats::skipped`].
    fn rel(&self, from: &Path) -> String {
        let rel = from
            .strip_prefix(self.root)
            .ok()
            .filter(|r| !r.as_os_str().is_empty())
            .or_else(|| from.file_name().map(Path::new))
            .unwrap_or(from);
        rel.components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/")
    }

    fn skip(&mut self, from: &Path, reason: &str) {
        let entry = format!("{} ({reason})", self.rel(from));
        tracing::warn!(entry = %entry, "safe_copy: left out of the copy");
        self.stats.skipped.push(entry);
    }

    /// A link or a non-link reparse point at `from`: handled here (true).
    /// Anything else is copied by the std file type (false).
    fn windows_entry(&mut self, from: &Path, to: &Path) -> Result<bool> {
        use crate::reparse::Entry;
        // Through skill_tree's seam, so a test can stand in an entry no test
        // can make; outside tests it is `reparse::classify`.
        let kind = crate::skill_tree::walk_kind(from)
            .with_context(|| format!("stat {}", from.display()))?;
        match kind.unwrap_or(Entry::File) {
            Entry::OtherReparse { .. } => {
                self.skip(from, SKIP_NOT_A_LINK_REPARSE_POINT);
                Ok(true)
            }
            Entry::Link(kind) => {
                self.defer_link(from, to, kind)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn defer_link(&mut self, from: &Path, to: &Path, kind: crate::reparse::LinkKind) -> Result<()> {
        let pending = self.links.len();
        if self.stats.files + self.stats.symlinks + pending + 1 > self.limits.max_files {
            bail!(
                "refusing to copy {}: more than {} files",
                from.display(),
                self.limits.max_files
            );
        }
        self.links
            .push((from.to_path_buf(), to.to_path_buf(), kind));
        Ok(())
    }

    /// Makes every link found, now that the files and folders they may point
    /// at are copied (see the module doc).
    fn make_links(&mut self) -> Result<()> {
        use crate::reparse::LinkKind;
        use std::os::windows::fs::FileTypeExt;
        for (from, to, kind) in std::mem::take(&mut self.links) {
            let dir_link = match kind {
                LinkKind::Junction => true,
                LinkKind::Symlink => fs::symlink_metadata(&from)
                    .with_context(|| format!("stat {}", from.display()))?
                    .file_type()
                    .is_symlink_dir(),
            };
            clear_link_at(&to)?;
            if let Ok(crate::reparse::Entry::Dir) = crate::reparse::classify(&to) {
                bail!(
                    "cannot create symlink {}: a directory is in the way",
                    to.display()
                );
            }
            if dir_link {
                let target = crate::links::read_target(&from)
                    .with_context(|| format!("readlink {}", from.display()))?;
                match crate::links::create_dir_link(&target, &to) {
                    Ok(()) => self.stats.symlinks += 1,
                    Err(e) => {
                        tracing::debug!(error = %e, "safe_copy: folder link not made");
                        self.skip(&from, SKIP_DIR_LINK_NOT_POSSIBLE);
                    }
                }
                continue;
            }
            let target =
                fs::read_link(&from).with_context(|| format!("readlink {}", from.display()))?;
            if crate::reparse::classify(&to)? == crate::reparse::Entry::File {
                crate::fs_retry::remove_file(&to)
                    .with_context(|| format!("removing {}", to.display()))?;
            }
            match crate::links::create_file_link(&target, &to) {
                Ok(()) => self.stats.symlinks += 1,
                Err(e) if e.raw_os_error() == Some(crate::links::PRIVILEGE_NOT_HELD) => {
                    match self.inside_target(&from, &target) {
                        Some((real, crate::reparse::Entry::File)) => {
                            self.copy_target_content(&real, &to)?
                        }
                        // An online-only file (or any other non-link reparse
                        // point) inside the tree is never opened.
                        Some((_, crate::reparse::Entry::OtherReparse { .. })) => {
                            self.skip(&from, SKIP_NOT_A_LINK_REPARSE_POINT)
                        }
                        _ => self.skip(&from, SKIP_FILE_LINK_NEEDS_PRIVILEGE),
                    }
                }
                Err(e) => {
                    return Err(e).with_context(|| {
                        format!("symlink {} -> {}", to.display(), target.display())
                    })
                }
            }
        }
        Ok(())
    }

    /// What a file link at `from` (text `target`) resolves to, with its
    /// classification, when that is inside the copied folder; `None`
    /// otherwise (a single-entry copy has no inside). Classified through
    /// skill_tree's seam, so a test can stand in an online-only target.
    fn inside_target(
        &self,
        from: &Path,
        target: &Path,
    ) -> Option<(PathBuf, crate::reparse::Entry)> {
        if !self.root_is_dir {
            return None;
        }
        let root = crate::path_key::canonical(self.root).ok()?;
        let resolved = from.parent()?.join(target);
        let real = crate::path_key::canonical(&resolved).ok()?;
        if !crate::path_key::starts_with(&real, &root) {
            return None;
        }
        let kind = crate::skill_tree::walk_kind(&real).ok()??;
        Some((real, kind))
    }

    fn copy_target_content(&mut self, real: &Path, to: &Path) -> Result<()> {
        let len = fs::metadata(real)
            .with_context(|| format!("stat {}", real.display()))?
            .len();
        if self.stats.bytes.saturating_add(len) > self.limits.max_bytes {
            bail!(
                "refusing to copy {}: more than {} bytes",
                real.display(),
                self.limits.max_bytes
            );
        }
        fs::copy(real, to)
            .with_context(|| format!("copying {} to {}", real.display(), to.display()))?;
        self.stats.files += 1;
        self.stats.bytes += len;
        Ok(())
    }
}

/// Windows: a link or another reparse point at `dest` is never copied into.
#[cfg(windows)]
fn refuse_link_at(dest: &Path) -> Result<()> {
    use crate::reparse::Entry;
    match crate::reparse::classify(dest).with_context(|| format!("stat {}", dest.display()))? {
        Entry::Link(_) | Entry::OtherReparse { .. } => bail!(
            "refusing to copy into {}: it is a link or a special entry, and nothing is written through one",
            dest.display()
        ),
        _ => Ok(()),
    }
}

/// Windows: a link at `to` (merge into an existing tree) is removed as a
/// link so nothing is written through it; a non-link reparse point there is
/// never touched and stops the copy.
#[cfg(windows)]
fn clear_link_at(to: &Path) -> Result<()> {
    use crate::reparse::Entry;
    match crate::reparse::classify(to).with_context(|| format!("stat {}", to.display()))? {
        Entry::Link(_) => {
            crate::links::remove_link(to).with_context(|| format!("removing {}", to.display()))
        }
        Entry::OtherReparse { .. } => bail!(
            "refusing to copy over {}: it is a special entry (such as an online-only file)",
            to.display()
        ),
        _ => Ok(()),
    }
}

#[cfg(not(any(unix, windows)))]
fn make_symlink(_target: &Path, _link: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "symlinks are not supported on this platform",
    ))
}

/// SHA-256 over a directory tree: relative paths, entry types, file bytes and
/// symlink targets, in sorted order. Names listed in `skip_root` are ignored
/// at the top level only (pass the managed-marker filename: it carries a
/// timestamp). Never follows links, skips special files, honours the default
/// caps.
pub fn tree_fingerprint(dir: &Path, skip_root: &[&str]) -> Result<String> {
    fingerprint(dir, skip_root, false)
}

/// [`tree_fingerprint`] that ignores every `.DS_Store` file, at any depth
/// (Finder writes one by looking at a folder, and that is not a change).
/// Market plugins use it everywhere they hash a folder.
pub fn tree_fingerprint_clean(dir: &Path) -> Result<String> {
    fingerprint(dir, &[], true)
}

fn fingerprint(dir: &Path, skip_root: &[&str], skip_noise: bool) -> Result<String> {
    let limits = CopyLimits::default();
    let mut hasher = Sha256::new();
    let mut files = 0usize;
    let mut bytes = 0u64;
    hash_dir(
        dir,
        Path::new(""),
        skip_root,
        &limits,
        0,
        &mut files,
        &mut bytes,
        &mut hasher,
        skip_noise,
    )?;
    Ok(hex::encode(hasher.finalize()))
}

#[allow(clippy::too_many_arguments)]
fn hash_dir(
    root: &Path,
    rel: &Path,
    skip_root: &[&str],
    limits: &CopyLimits,
    depth: usize,
    files: &mut usize,
    bytes: &mut u64,
    hasher: &mut Sha256,
    skip_noise: bool,
) -> Result<()> {
    if depth > limits.max_depth {
        bail!("fingerprint: {} nests deeper than the cap", root.display());
    }
    let dir = root.join(rel);
    let mut names: Vec<std::ffi::OsString> = fs::read_dir(&dir)
        .with_context(|| format!("reading {}", dir.display()))?
        .map(|e| e.map(|e| e.file_name()))
        .collect::<std::io::Result<_>>()?;
    names.sort();
    for name in names {
        if depth == 0 && skip_root.iter().any(|s| name == *s) {
            continue;
        }
        if skip_noise && name == ".DS_Store" {
            continue;
        }
        let rel_child = rel.join(&name);
        let abs = root.join(&rel_child);
        let meta = fs::symlink_metadata(&abs).with_context(|| format!("stat {}", abs.display()))?;
        let ft = meta.file_type();
        let rel_bytes = rel_child.to_string_lossy();
        // Windows: a non-link reparse point is hashed by its tag and never
        // opened; a junction is a link, never walked.
        let kind = crate::skill_tree::walk_kind(&abs)
            .with_context(|| format!("classify {}", abs.display()))?;
        if let Some(crate::reparse::Entry::OtherReparse { tag }) = kind {
            *files += 1;
            hasher.update(b"r\0");
            hasher.update(rel_bytes.as_bytes());
            hasher.update(b"\0");
            hasher.update(crate::skill_tree::reparse_text(tag).as_bytes());
            hasher.update(b"\0");
            continue;
        }
        let is_link = ft.is_symlink() || matches!(kind, Some(crate::reparse::Entry::Link(_)));
        if ft.is_dir() && !is_link {
            hasher.update(b"d\0");
            hasher.update(rel_bytes.as_bytes());
            hasher.update(b"\0");
            hash_dir(
                root,
                &rel_child,
                skip_root,
                limits,
                depth + 1,
                files,
                bytes,
                hasher,
                skip_noise,
            )?;
        } else if is_link {
            *files += 1;
            let target = crate::skill_tree::link_text(&abs)?;
            hasher.update(b"l\0");
            hasher.update(rel_bytes.as_bytes());
            hasher.update(b"\0");
            hasher.update(target.as_bytes());
            hasher.update(b"\0");
        } else if ft.is_file() {
            *files += 1;
            *bytes = bytes.saturating_add(meta.len());
            if *files > limits.max_files || *bytes > limits.max_bytes {
                bail!("fingerprint: {} exceeds the size cap", root.display());
            }
            hasher.update(b"f\0");
            hasher.update(rel_bytes.as_bytes());
            hasher.update(b"\0");
            let mut f = fs::File::open(&abs).with_context(|| format!("open {}", abs.display()))?;
            let mut buf = [0u8; 16 * 1024];
            loop {
                let n = f.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            hasher.update(b"\0");
        }
        // Special files are ignored, matching `copy_tree`.
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[cfg(unix)]
    #[test]
    fn copy_tree_preserves_symlinks_and_does_not_follow_loops() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("SKILL.md"), "x").unwrap();
        // Loop: sub/up -> .. (would recurse forever if followed).
        std::os::unix::fs::symlink("..", src.join("sub/up")).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", src.join("abs")).unwrap();

        let dest = tmp.path().join("dest");
        let stats = copy_tree(&src, &dest).unwrap();
        assert_eq!(stats.files, 1);
        assert_eq!(stats.symlinks, 2);
        assert_eq!(
            fs::read_link(dest.join("sub/up")).unwrap(),
            PathBuf::from("..")
        );
        assert_eq!(
            fs::read_link(dest.join("abs")).unwrap(),
            PathBuf::from("/etc/hosts")
        );
    }

    #[cfg(unix)]
    #[test]
    fn copy_tree_skips_fifos_instead_of_blocking() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("SKILL.md"), "x").unwrap();
        let fifo = src.join("pipe");
        // Use the `mkfifo` binary to avoid a libc dependency.
        let ok = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            return; // no mkfifo on this box
        }
        let dest = tmp.path().join("dest");
        let stats = copy_tree(&src, &dest).unwrap();
        assert_eq!(stats.skipped_special.len(), 1);
        assert!(dest.join("SKILL.md").exists());
        assert!(!dest.join("pipe").exists());
    }

    /// Sets a test variable for the guard's life, under the crate's env lock.
    #[cfg(windows)]
    struct EnvSet(
        &'static str,
        #[allow(dead_code)] std::sync::MutexGuard<'static, ()>,
    );
    #[cfg(windows)]
    impl EnvSet {
        fn new(name: &'static str) -> Self {
            let lock = crate::home::TEST_ENV_LOCK
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            std::env::set_var(name, "1");
            Self(name, lock)
        }
    }
    #[cfg(windows)]
    impl Drop for EnvSet {
        fn drop(&mut self) {
            std::env::remove_var(self.0);
        }
    }

    /// A file symlink made with the raw call (the box is elevated).
    #[cfg(windows)]
    #[allow(clippy::disallowed_methods)]
    fn file_symlink(target: &str, link: &Path) {
        std::os::windows::fs::symlink_file(target, link).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn copy_keeps_a_junction_as_a_junction() {
        use crate::reparse::{classify, Entry, LinkKind};
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.md"), "outside").unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("SKILL.md"), "x").unwrap();
        crate::links::create_dir_link(&outside, &src.join("docs")).unwrap();

        let dest = tmp.path().join("dest");
        let stats = copy_tree(&src, &dest).unwrap();
        assert_eq!(
            classify(&dest.join("docs")).unwrap(),
            Entry::Link(LinkKind::Junction)
        );
        assert_eq!(
            crate::links::read_target(&dest.join("docs")).unwrap(),
            crate::links::read_target(&src.join("docs")).unwrap()
        );
        assert_eq!((stats.files, stats.symlinks), (1, 1));
        assert!(stats.skipped.is_empty(), "{:?}", stats.skipped);
        assert_eq!(
            fs::read_dir(&outside).unwrap().count(),
            1,
            "outside untouched"
        );
        // The copy holds the link, never a copy of what it points at.
        let mut names: Vec<_> = fs::read_dir(&dest)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, vec!["SKILL.md", "docs"]);
        // Fingerprints see the link, not the files behind it.
        assert_eq!(
            tree_fingerprint(&src, &[]).unwrap(),
            tree_fingerprint(&dest, &[]).unwrap()
        );
    }

    #[cfg(windows)]
    #[test]
    fn copy_makes_a_folder_symlink_as_a_junction_inside_the_copy() {
        use crate::reparse::{classify, Entry, LinkKind};
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(src.join("real")).unwrap();
        fs::write(src.join("real/a.md"), "a").unwrap();
        #[allow(clippy::disallowed_methods)]
        std::os::windows::fs::symlink_dir("real", src.join("alias")).unwrap();
        let dest = tmp.path().join("dest");
        let stats = copy_tree(&src, &dest).unwrap();
        assert_eq!(
            classify(&dest.join("alias")).unwrap(),
            Entry::Link(LinkKind::Junction)
        );
        assert!(crate::links::points_at(
            &dest.join("alias"),
            &dest.join("real")
        ));
        assert!(stats.skipped.is_empty(), "{:?}", stats.skipped);
    }

    #[cfg(windows)]
    #[test]
    fn unmakeable_file_link_inside_the_tree_is_copied_as_content() {
        let _env = EnvSet::new(crate::links::NO_FILE_LINKS_ENV);
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("real.md"), "real bytes").unwrap();
        file_symlink("real.md", &src.join("alias.md"));
        let dest = tmp.path().join("dest");
        let stats = copy_tree(&src, &dest).unwrap();
        assert_eq!(
            crate::reparse::classify(&dest.join("alias.md")).unwrap(),
            crate::reparse::Entry::File
        );
        assert_eq!(fs::read(dest.join("alias.md")).unwrap(), b"real bytes");
        assert!(stats.skipped.is_empty(), "{:?}", stats.skipped);
    }

    #[cfg(windows)]
    #[test]
    fn unmakeable_file_link_to_an_online_only_file_inside_is_skipped_unread() {
        let _env = EnvSet::new(crate::links::NO_FILE_LINKS_ENV);
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("real.md"), "online-only").unwrap();
        file_symlink("real.md", &src.join("alias.md"));
        let _seam = crate::skill_tree::tests_seam::set_classifier(|p| {
            p.ends_with("real.md")
                .then_some(crate::reparse::Entry::OtherReparse {
                    tag: crate::reparse::TAG_CLOUD,
                })
        });
        let dest = tmp.path().join("dest");
        let mut skipped = copy_tree(&src, &dest).unwrap().skipped;
        skipped.sort();
        assert_eq!(
            skipped,
            vec![
                "alias.md (not_a_link_reparse_point)",
                "real.md (not_a_link_reparse_point)"
            ]
        );
        assert!(!dest.join("alias.md").exists() && !dest.join("real.md").exists());
    }

    #[cfg(windows)]
    #[test]
    fn unmakeable_file_link_outside_the_tree_is_skipped_and_recorded() {
        let _env = EnvSet::new(crate::links::NO_FILE_LINKS_ENV);
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("outside.md"), "outside").unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("SKILL.md"), "x").unwrap();
        file_symlink(r"..\outside.md", &src.join("alias.md"));
        let dest = tmp.path().join("dest");
        let stats = copy_tree(&src, &dest).unwrap();
        assert_eq!(stats.skipped, vec!["alias.md (file_link_needs_privilege)"]);
        assert_eq!(
            crate::reparse::classify(&dest.join("alias.md")).unwrap(),
            crate::reparse::Entry::Missing
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_non_link_reparse_point_is_skipped_recorded_and_never_opened() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("SKILL.md"), "x").unwrap();
        fs::write(src.join("sub/cloud.md"), "online-only").unwrap();
        let _seam = crate::skill_tree::tests_seam::set_classifier(|p| {
            p.ends_with("cloud.md")
                .then_some(crate::reparse::Entry::OtherReparse {
                    tag: crate::reparse::TAG_CLOUD,
                })
        });
        let dest = tmp.path().join("dest");
        let stats = copy_tree(&src, &dest).unwrap();
        assert_eq!(
            stats.skipped,
            vec!["sub/cloud.md (not_a_link_reparse_point)"]
        );
        assert!(!dest.join("sub/cloud.md").exists());
        assert!(dest.join("SKILL.md").exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_to_a_missing_target_is_skipped_not_copied_deep() {
        let tmp = tempfile::tempdir().unwrap();
        let gone = tmp.path().join("gone");
        fs::create_dir_all(&gone).unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(&src).unwrap();
        crate::links::create_dir_link(&gone, &src.join("docs")).unwrap();
        crate::fs_retry::remove_dir(&gone).unwrap();
        let dest = tmp.path().join("dest");
        let stats = copy_tree(&src, &dest).unwrap();
        assert_eq!(stats.skipped, vec!["docs (dir_link_not_possible)"]);
        assert_eq!(
            crate::reparse::classify(&dest.join("docs")).unwrap(),
            crate::reparse::Entry::Missing
        );
    }

    #[test]
    fn fingerprint_hashes_a_non_link_reparse_point_by_tag_without_reading_it() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path().join("d");
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("cloud.md"), "one").unwrap();
        let _seam = crate::skill_tree::tests_seam::set_classifier(|p| {
            p.ends_with("cloud.md")
                .then_some(crate::reparse::Entry::OtherReparse {
                    tag: crate::reparse::TAG_CLOUD,
                })
        });
        let a = tree_fingerprint(&d, &[]).unwrap();
        fs::write(d.join("cloud.md"), "two").unwrap();
        assert_eq!(a, tree_fingerprint(&d, &[]).unwrap(), "content never read");
    }

    #[test]
    fn copy_tree_enforces_caps() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(&src).unwrap();
        for i in 0..5 {
            fs::write(src.join(format!("f{i}")), "abc").unwrap();
        }
        let tight = CopyLimits {
            max_files: 3,
            ..CopyLimits::default()
        };
        assert!(copy_tree_with(&src, &tmp.path().join("d1"), &tight).is_err());
        let tiny = CopyLimits {
            max_bytes: 4,
            ..CopyLimits::default()
        };
        assert!(copy_tree_with(&src, &tmp.path().join("d2"), &tiny).is_err());
        let shallow = CopyLimits {
            max_depth: 1,
            ..CopyLimits::default()
        };
        let deep = tmp.path().join("deep");
        fs::create_dir_all(deep.join("a/b/c")).unwrap();
        assert!(copy_tree_with(&deep, &tmp.path().join("d3"), &shallow).is_err());
    }

    #[test]
    fn fingerprint_changes_with_content_and_ignores_root_skip() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path().join("d");
        fs::create_dir_all(d.join("sub")).unwrap();
        fs::write(d.join("SKILL.md"), "a").unwrap();
        fs::write(d.join("sub/x"), "b").unwrap();
        fs::write(d.join(".marker"), "t1").unwrap();
        let h1 = tree_fingerprint(&d, &[".marker"]).unwrap();
        fs::write(d.join(".marker"), "t2").unwrap();
        assert_eq!(h1, tree_fingerprint(&d, &[".marker"]).unwrap());
        fs::write(d.join("sub/x"), "c").unwrap();
        assert_ne!(h1, tree_fingerprint(&d, &[".marker"]).unwrap());
    }

    #[test]
    fn unique_token_never_repeats() {
        let a = unique_token();
        let b = unique_token();
        assert_ne!(a, b);
    }
}
