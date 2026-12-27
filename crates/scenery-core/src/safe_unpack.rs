//! Hardened `.cskill` unpacking (H2).
//!
//! Skill bundles are publisher-controlled. A tar symlink followed by a regular
//! file under it would write through the link to anywhere the user can write,
//! so this unpacker accepts only regular files and directories, writes every
//! file itself (never via the tar crate's link-following paths), refuses any
//! symlink among the parents it creates under `dest`, and enforces entry-count
//! and byte caps counted on bytes actually written.

use anyhow::{Context, Result};
use camino::Utf8Path;
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

pub const MAX_ENTRIES: usize = 2_000;
pub const MAX_ENTRY_BYTES: u64 = 50 * 1024 * 1024;
pub const MAX_TOTAL_BYTES: u64 = 200 * 1024 * 1024;

/// Running totals for one archive.
#[derive(Default)]
struct Budget {
    entries: usize,
    total: u64,
}

impl Budget {
    fn take_entry(&mut self) -> Result<()> {
        self.entries += 1;
        anyhow::ensure!(
            self.entries <= MAX_ENTRIES,
            "archive has more than {MAX_ENTRIES} entries"
        );
        Ok(())
    }
}

/// Unpack a `.cskill` archive (tar.gz or legacy zip, detected by magic) into
/// `dest`, which the caller should have just created empty.
pub fn unpack_cskill_archive(archive_path: &Utf8Path, dest: &Utf8Path) -> Result<()> {
    let mut magic = [0u8; 2];
    {
        let mut f = fs::File::open(archive_path).with_context(|| {
            format!("failed to open archive for magic detection: {archive_path}")
        })?;
        f.read_exact(&mut magic)
            .with_context(|| format!("archive too small to detect format: {archive_path}"))?;
    }
    check_dest_root(dest.as_std_path())?;
    fs::create_dir_all(dest).with_context(|| format!("failed to create unpack dir: {dest}"))?;
    if magic == [0x1f, 0x8b] {
        unpack_tar_gz(archive_path, dest)
    } else if magic == [0x50, 0x4b] {
        unpack_zip(archive_path, dest)
    } else {
        anyhow::bail!(
            "unrecognised archive format (magic bytes {:02x}{:02x}): {archive_path}",
            magic[0],
            magic[1]
        )
    }
}

/// Normalise an archive member path to its `Normal` components, dropping `.`
/// and rejecting `..`, roots and prefixes.
fn normal_components(path: &Path) -> Result<Vec<std::ffi::OsString>> {
    let mut out = Vec::new();
    for c in path.components() {
        match c {
            Component::Normal(p) => out.push(p.to_os_string()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                anyhow::bail!("unsafe path in archive: {}", path.display())
            }
        }
    }
    Ok(out)
}

/// Feed one archive path to the case/normalisation collision check.
fn add_folds(
    folds: &mut crate::name_collision::Collisions,
    comps: &[std::ffi::OsString],
) -> Result<()> {
    let names: Vec<String> = comps
        .iter()
        .map(|c| c.to_string_lossy().into_owned())
        .collect();
    folds.add(&names)
}

/// Header-only pass over a tar.gz: refuse colliding paths before anything is written.
fn precheck_github_tar(archive: &Path) -> Result<()> {
    let file = fs::File::open(archive).context("open archive")?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let mut folds = crate::name_collision::Collisions::new();
    for entry in tar.entries().context("failed to iterate tar entries")? {
        let entry = entry.context("failed to read tar entry")?;
        let ty = entry.header().entry_type();
        if ty.is_pax_global_extensions() || ty.is_pax_local_extensions() {
            continue;
        }
        let comps = normal_components(&entry.path().context("invalid tar entry path")?)?;
        add_folds(&mut folds, &comps)?;
    }
    Ok(())
}

/// [`crate::reparse::classify`], through skill_tree's `cfg(test)` classifier
/// seam so a test can stand in an entry no test can make.
fn classify(p: &Path) -> std::io::Result<crate::reparse::Entry> {
    #[cfg(test)]
    if let Some(e) = crate::skill_tree::tests_seam::classified(p) {
        return Ok(e);
    }
    crate::reparse::classify(p)
}

/// The unpack folder itself, before it is made or written into: a non-link
/// reparse point (an online-only folder and so on) is refused everywhere;
/// on Windows a link (a junction) is refused too, so nothing is unpacked
/// through one. On macOS and Linux this makes no system call outside tests
/// (a FIFO there already fails `create_dir_all`), so the Unix unpack is
/// unchanged.
fn check_dest_root(dest: &Path) -> Result<()> {
    use crate::reparse::Entry;
    #[cfg(not(any(windows, test)))]
    {
        let _ = dest;
        return Ok(());
    }
    #[cfg_attr(not(any(windows, test)), allow(unreachable_code))]
    match classify(dest).context("failed to stat unpack dir")? {
        Entry::OtherReparse { .. } => anyhow::bail!(
            "the unpack folder is a special entry (such as an online-only folder), not a directory: {}",
            dest.display()
        ),
        #[cfg(windows)]
        Entry::Link(_) => anyhow::bail!("symlink in unpack path: {}", dest.display()),
        _ => Ok(()),
    }
}

/// Create `dest/<comps[..n]>` directories one at a time, top-down, each
/// existing component classified ([`crate::reparse::classify`], never
/// followed) before anything below it is created: a link (a symlink, on
/// Windows a junction too) or any other non-folder on the way is refused.
/// Once one component is missing everything below it is made new.
fn ensure_dirs(dest: &Path, comps: &[std::ffi::OsString]) -> Result<PathBuf> {
    use crate::reparse::Entry;
    let mut cur = dest.to_path_buf();
    for c in comps {
        cur.push(c);
        match classify(&cur).context("failed to stat unpack path")? {
            Entry::Link(_) => anyhow::bail!("symlink in unpack path: {}", cur.display()),
            Entry::Dir => {}
            Entry::Missing => fs::create_dir(&cur)
                .with_context(|| format!("failed to create dir: {}", cur.display()))?,
            #[cfg(windows)]
            Entry::OtherReparse { .. } => anyhow::bail!(
                "special entry in unpack path (such as an online-only folder), not a directory: {}",
                cur.display()
            ),
            _ => anyhow::bail!("path component is not a directory: {}", cur.display()),
        }
    }
    Ok(cur)
}

/// Give the file the execute bits matching its read bits (so the process
/// umask still decides who may read it). Only the owner-execute bit of the
/// archive entry is honoured; setuid/setgid/sticky and group/other bits from
/// the archive are never applied.
#[cfg(unix)]
fn make_executable(file: &fs::File) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = file
        .metadata()
        .context("failed to stat unpacked file")?
        .permissions()
        .mode();
    file.set_permissions(fs::Permissions::from_mode(mode | ((mode & 0o444) >> 2)))
        .context("failed to set the executable bit")
}

/// Write one regular file under `dest`, counting bytes actually written.
/// `executable` is the archive entry's owner-execute bit: scripts must still
/// be runnable after install.
fn write_file<R: Read>(
    dest: &Path,
    comps: &[std::ffi::OsString],
    reader: &mut R,
    budget: &mut Budget,
    executable: bool,
) -> Result<()> {
    let (name, parents) = comps
        .split_last()
        .context("archive file entry has an empty path")?;
    let dir = ensure_dirs(dest, parents)?;
    let target = dir.join(name);
    // Classified, never followed: only a plain file is replaced; a link, an
    // online-only file or any other entry is refused and left as it is.
    match classify(&target).context("failed to stat unpack target")? {
        crate::reparse::Entry::File => {
            crate::fs_retry::remove_file(&target).context("failed to replace file")?
        }
        crate::reparse::Entry::Missing => {}
        _ => anyhow::bail!(
            "unpack target exists and is not a file: {}",
            target.display()
        ),
    }
    let mut out = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target)
        .with_context(|| format!("failed to create: {}", target.display()))?;
    let mut buf = [0u8; 65536];
    let mut written: u64 = 0;
    loop {
        let n = reader
            .read(&mut buf)
            .context("error reading archive entry")?;
        if n == 0 {
            break;
        }
        written += n as u64;
        budget.total += n as u64;
        anyhow::ensure!(
            written <= MAX_ENTRY_BYTES,
            "archive entry exceeds {MAX_ENTRY_BYTES} bytes"
        );
        anyhow::ensure!(
            budget.total <= MAX_TOTAL_BYTES,
            "archive expands beyond {MAX_TOTAL_BYTES} bytes"
        );
        out.write_all(&buf[..n])
            .context("error writing archive entry")?;
    }
    #[cfg(unix)]
    if executable {
        make_executable(&out)?;
    }
    // Windows: the bit is recorded by path in state.db (a row only when it
    // differs from the `#!` rule), so a rehash gives the registry's hash.
    #[cfg(windows)]
    {
        drop(out);
        crate::exec_bit::set_executable(&target, executable).with_context(|| {
            format!(
                "failed to record the executable bit of {}",
                target.display()
            )
        })?;
    }
    Ok(())
}

fn open_tar(path: &Utf8Path) -> Result<tar::Archive<flate2::read::GzDecoder<fs::File>>> {
    let file = fs::File::open(path).with_context(|| format!("failed to open tar.gz: {path}"))?;
    Ok(tar::Archive::new(flate2::read::GzDecoder::new(file)))
}

/// First pass: type-check every entry, count entries, and find a single
/// top-level wrapper directory to strip.
fn scan_tar(path: &Utf8Path) -> Result<Option<std::ffi::OsString>> {
    let mut archive = open_tar(path)?;
    let mut budget = Budget::default();
    let mut tops: std::collections::HashSet<std::ffi::OsString> = Default::default();
    let mut has_root_file = false;
    let mut folds = crate::name_collision::Collisions::new();
    for entry in archive.entries().context("failed to iterate tar entries")? {
        let entry = entry.context("failed to read tar entry")?;
        budget.take_entry()?;
        let ty = entry.header().entry_type();
        if ty.is_pax_global_extensions() {
            continue;
        }
        check_entry_type(ty, &entry.path().context("invalid tar entry path")?)?;
        let comps = normal_components(&entry.path().context("invalid tar entry path")?)?;
        add_folds(&mut folds, &comps)?;
        if let Some(first) = comps.first() {
            if comps.len() == 1 && !ty.is_dir() {
                has_root_file = true;
            }
            tops.insert(first.clone());
        }
    }
    if !has_root_file && tops.len() == 1 {
        Ok(tops.into_iter().next())
    } else {
        Ok(None)
    }
}

fn check_entry_type(ty: tar::EntryType, path: &Path) -> Result<()> {
    if ty.is_hard_link() {
        anyhow::bail!("hard link in tar archive: {}", path.display());
    }
    if ty.is_symlink() {
        anyhow::bail!("symlink in tar archive: {}", path.display());
    }
    if !(ty.is_file() || ty.is_dir()) {
        anyhow::bail!(
            "unsupported entry type in tar archive: {} ({ty:?})",
            path.display()
        );
    }
    Ok(())
}

/// Unpack a tar.gz archive into `dest`, stripping a single top-level wrapper
/// directory when every entry shares one.
fn unpack_tar_gz(archive_path: &Utf8Path, dest: &Utf8Path) -> Result<()> {
    let strip = scan_tar(archive_path)?;
    let mut archive = open_tar(archive_path)?;
    let mut budget = Budget::default();
    for entry in archive.entries().context("failed to iterate tar entries")? {
        let mut entry = entry.context("failed to read tar entry")?;
        budget.take_entry()?;
        let ty = entry.header().entry_type();
        if ty.is_pax_global_extensions() {
            continue;
        }
        let path = entry.path().context("invalid tar entry path")?.into_owned();
        check_entry_type(ty, &path)?;
        let mut comps = normal_components(&path)?;
        if comps.is_empty() {
            continue; // `.` or `./` names no file (as in `unpack_github_tarball`)
        }
        if strip.is_some() {
            comps.remove(0);
            if comps.is_empty() {
                if ty.is_dir() {
                    continue; // the wrapper directory itself
                }
                anyhow::bail!(
                    "archive file entry has the wrapper folder's name: {}",
                    path.display()
                );
            }
        }
        if ty.is_dir() {
            ensure_dirs(dest.as_std_path(), &comps)?;
        } else {
            let executable = entry
                .header()
                .mode()
                .map(|m| m & 0o100 != 0)
                .unwrap_or(false);
            write_file(
                dest.as_std_path(),
                &comps,
                &mut entry,
                &mut budget,
                executable,
            )?;
        }
    }
    Ok(())
}

pub const MAX_REPO_DOWNLOAD_BYTES: u64 = 50 * 1024 * 1024;
/// Regular files.
pub const MAX_REPO_FILES: usize = 2_000;
pub const MAX_REPO_DIRS: usize = 10_000;
pub const MAX_REPO_UNPACKED_BYTES: u64 = 200 * 1024 * 1024;

/// What a GitHub tarball unpack wrote and skipped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepoUnpack {
    pub files: usize,
    pub bytes: u64,
    /// Skipped symlink and hard-link entries, `/`-joined, top folder stripped.
    pub skipped_links: Vec<String>,
}

/// Entries a repo unpack skips (links, pax headers).
#[derive(Default)]
struct Skips {
    count: usize,
    bytes: u64,
}

impl Skips {
    fn note(&mut self, size: u64, files: usize, written: u64) -> Result<(), RepoUnpackError> {
        self.count += 1;
        self.bytes = self.bytes.saturating_add(size);
        if files + self.count > MAX_REPO_FILES {
            return Err(RepoUnpackError::TooManyFiles);
        }
        if written.saturating_add(self.bytes) > MAX_REPO_UNPACKED_BYTES {
            return Err(RepoUnpackError::TooBig);
        }
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RepoUnpackError {
    #[error("the repository has more than {MAX_REPO_FILES} files")]
    TooManyFiles,
    #[error("the repository has more than {MAX_REPO_DIRS} folders")]
    TooManyDirs,
    #[error("the repository is larger than {MAX_REPO_UNPACKED_BYTES} bytes unpacked")]
    TooBig,
    #[error("unsafe archive: {0}")]
    Unsafe(String),
    #[error("{0}")]
    Io(String),
}

/// Unpack a GitHub `tar.gz` (`<repo>-<sha>/...`) into `dest`, always stripping
/// the single top folder. Regular files and directories are written; symlink
/// and hard-link entries are skipped and reported; `..`, roots, prefixes and
/// device/FIFO entries fail the whole unpack. Caps: [`MAX_REPO_FILES`],
/// [`MAX_REPO_DIRS`], [`MAX_REPO_UNPACKED_BYTES`].
pub fn unpack_github_tarball(archive: &Path, dest: &Path) -> Result<RepoUnpack, RepoUnpackError> {
    let io = |e: &dyn std::fmt::Display| RepoUnpackError::Io(e.to_string());
    precheck_github_tar(archive).map_err(|e| RepoUnpackError::Unsafe(format!("{e:#}")))?;
    let file = fs::File::open(archive).map_err(|e| io(&e))?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    check_dest_root(dest).map_err(|e| RepoUnpackError::Unsafe(format!("{e:#}")))?;
    fs::create_dir_all(dest).map_err(|e| io(&e))?;
    let mut out = RepoUnpack::default();
    let mut budget = Budget::default();
    let mut top: Option<std::ffi::OsString> = None;
    let mut dirs = 0usize;
    // Entries that are skipped (links, pax headers) still cost time and the
    // bytes behind them are still read, so both count toward the caps.
    let mut skips = Skips::default();
    for entry in tar.entries().map_err(|e| io(&e))? {
        let mut entry = entry.map_err(|e| io(&e))?;
        let ty = entry.header().entry_type();
        let size = entry.header().size().unwrap_or(0);
        if ty.is_pax_global_extensions() || ty.is_pax_local_extensions() {
            skips.note(size, out.files, budget.total)?;
            continue;
        }
        let path = entry.path().map_err(|e| io(&e))?.into_owned();
        let mut comps =
            normal_components(&path).map_err(|e| RepoUnpackError::Unsafe(e.to_string()))?;
        if comps.is_empty() {
            continue;
        }
        let first = comps.remove(0);
        match &top {
            None => top = Some(first),
            Some(t) if *t == first => {}
            Some(_) => return Err(RepoUnpackError::Unsafe("not a GitHub tarball".into())),
        }
        if comps.is_empty() {
            if ty.is_dir() {
                continue; // the wrapper folder itself
            }
            return Err(RepoUnpackError::Unsafe("not a GitHub tarball".into()));
        }
        let rel = comps
            .iter()
            .map(|c| c.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        if ty.is_symlink() || ty.is_hard_link() {
            skips.note(size, out.files, budget.total)?;
            out.skipped_links.push(rel);
        } else if ty.is_dir() {
            dirs += 1;
            if dirs > MAX_REPO_DIRS {
                return Err(RepoUnpackError::TooManyDirs);
            }
            ensure_dirs(dest, &comps).map_err(|e| RepoUnpackError::Unsafe(e.to_string()))?;
        } else if ty.is_file() {
            if out.files + skips.count >= MAX_REPO_FILES {
                return Err(RepoUnpackError::TooManyFiles);
            }
            let executable = entry
                .header()
                .mode()
                .map(|m| m & 0o100 != 0)
                .unwrap_or(false);
            write_file(dest, &comps, &mut entry, &mut budget, executable).map_err(|e| {
                let msg = format!("{e:#}");
                if msg.contains("exceeds") || msg.contains("expands beyond") {
                    RepoUnpackError::TooBig
                } else if msg.contains("symlink in unpack path")
                    || msg.contains("not a directory")
                    || msg.contains("not a file")
                {
                    RepoUnpackError::Unsafe(msg)
                } else {
                    RepoUnpackError::Io(msg)
                }
            })?;
            out.files += 1;
        } else {
            return Err(RepoUnpackError::Unsafe(format!(
                "unsupported entry type for {rel}"
            )));
        }
    }
    out.bytes = budget.total;
    Ok(out)
}

/// Unpack a ZIP archive into `dest`.
fn unpack_zip(archive_path: &Utf8Path, dest: &Utf8Path) -> Result<()> {
    let file = fs::File::open(archive_path)
        .with_context(|| format!("failed to open ZIP archive: {archive_path}"))?;
    let mut zip = zip::ZipArchive::new(file)
        .with_context(|| format!("failed to read ZIP archive: {archive_path}"))?;
    anyhow::ensure!(
        zip.len() <= MAX_ENTRIES,
        "archive has more than {MAX_ENTRIES} entries"
    );
    let mut folds = crate::name_collision::Collisions::new();
    for i in 0..zip.len() {
        let entry = zip
            .by_index(i)
            .with_context(|| format!("failed to access ZIP entry {i}"))?;
        if let Some(name) = entry.enclosed_name() {
            add_folds(&mut folds, &normal_components(&name)?)?;
        }
    }
    let mut budget = Budget::default();
    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .with_context(|| format!("failed to access ZIP entry {i}"))?;
        budget.take_entry()?;
        if entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            anyhow::bail!("symlink in zip archive (entry {i})");
        }
        let name = entry
            .enclosed_name()
            .ok_or_else(|| anyhow::anyhow!("ZIP entry has unsafe path"))?;
        let comps = normal_components(&name)?;
        if comps.is_empty() {
            continue;
        }
        if entry.is_dir() {
            ensure_dirs(dest.as_std_path(), &comps)?;
        } else {
            let executable = entry.unix_mode().is_some_and(|m| m & 0o100 != 0);
            write_file(
                dest.as_std_path(),
                &comps,
                &mut entry,
                &mut budget,
                executable,
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "safe_unpack_tests.rs"]
mod tests;
