//! One stored, comparable form for every path Scenery keeps or compares.
//!
//! On Unix every function here is the plain std behavior: paths are stored
//! and compared exactly as given. On Windows the same place can be spelled
//! many ways (`\\?\C:\x`, `c:/x/`, `C:\X`), so paths are brought to one form
//! before they are stored ([`stored`]) and compared without case
//! ([`same_place`], [`starts_with`], [`case_variant`]).
//!
//! On Windows names are compared one component at a time with
//! `CompareStringOrdinal(.., bIgnoreCase = TRUE)`, the comparison Windows
//! itself uses for file names, so names NTFS keeps apart (the Kelvin sign
//! and `k`, `İ` and `i` + U+0307) stay apart. A folder made case-sensitive
//! (the WSL flag) is still compared without case.
//!
//! [`same_place`] and [`starts_with`] answer false whenever either path
//! holds a `..` component: [`normalize`] is pure and never resolves one, and
//! a false "inside" could lead to a write or delete outside a root, while a
//! false "outside" only refuses.
//!
//! The rule for state: a path bound into one of the path columns of
//! `state.db` (`managed_path_markers.path`, `skill_link_copies.path` and
//! `canonical`, `adopt_pending_takeovers.source_path`, `tracked_skills.path`,
//! `tracked_neutralizations.tracked_path` and `entry_path`,
//! `auto_manage_attempts.source_path`, `quarantine_provenance.copy_path` and
//! `original_path`), or written as a restore-journal `target_path`, is
//! [`stored`]`(p)`; a path read back is used as stored. SQL equality on these
//! columns is byte equality, and on Windows two spellings of one place can
//! still differ in the case of a name, so a lookup that must find a row
//! whatever the case first tries the exact stored text, then compares the
//! candidate rows with [`same_place`] in Rust (`crate::state::path_row_key`).
//! Nothing stored is lower-cased. `skill_local_names` holds slugs, not paths.
//! On Unix [`stored`] is the identity, so no Unix row changes and no
//! migration runs.

use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

/// Unix: unchanged. Windows: `\\?\X:\` -> `X:\`, `\\?\UNC\s\sh\` -> `\\s\sh\`, `/` -> `\`,
/// drive letter upper-case, `.` components dropped, no trailing separator except a root.
/// Pure: no I/O, never resolves links, never changes the case of anything but the drive letter.
///
/// Windows details: never lossy (works on the UTF-16 units, so a name with
/// a lone surrogate is kept as it is); `..` is kept as written; a relative
/// or drive-relative path (`C:foo`) stays relative; a UNC share root has
/// one form, with its separator (`\\srv\sh\`). Other verbatim forms
/// (`\\?\Volume{..}\`) and the NT form (`\??\C:\x`) are left as they are.
pub fn normalize(p: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        normalize_windows(p)
    }
    #[cfg(not(windows))]
    {
        p.to_path_buf()
    }
}

#[cfg(windows)]
fn normalize_windows(p: &Path) -> PathBuf {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::Prefix;

    const SLASH: u16 = b'/' as u16;
    const BACKSLASH: u16 = b'\\' as u16;
    let units = |s: &str| -> Vec<u16> { s.encode_utf16().collect() };
    let verbatim = units(r"\\?\");
    let verbatim_unc = units(r"\\?\UNC\");

    // Drop the verbatim prefix for drive and UNC paths, so the rest parses
    // with the normal rules (`/` is a separator, `.` is dropped).
    let raw: Vec<u16> = p.as_os_str().encode_wide().collect();
    let mut plain: Vec<u16> = if raw.starts_with(&verbatim_unc) {
        [units(r"\\"), raw[verbatim_unc.len()..].to_vec()].concat()
    } else if raw.starts_with(&verbatim) && is_drive(&raw[verbatim.len()..]) {
        raw[verbatim.len()..].to_vec()
    } else {
        raw
    };
    if !plain.starts_with(&verbatim) {
        for u in plain.iter_mut().filter(|u| **u == SLASH) {
            *u = BACKSLASH;
        }
    }
    let plain = PathBuf::from(OsString::from_wide(&plain));

    let mut out = OsString::new();
    // True when the next component needs a `\` before it.
    let mut need_sep = false;
    // A UNC prefix was written with its root separator already.
    let mut unc_root = false;
    for c in plain.components() {
        match c {
            Component::Prefix(pc) => {
                match pc.kind() {
                    Prefix::Disk(d) | Prefix::VerbatimDisk(d) => {
                        out.push((d as char).to_ascii_uppercase().to_string());
                        out.push(":");
                    }
                    Prefix::UNC(s, sh) | Prefix::VerbatimUNC(s, sh) => {
                        out.push(r"\\");
                        out.push(s);
                        out.push(r"\");
                        out.push(sh);
                        out.push(r"\");
                        unc_root = true;
                    }
                    Prefix::DeviceNS(_) | Prefix::Verbatim(_) => out.push(pc.as_os_str()),
                }
                need_sep = false;
            }
            Component::RootDir => {
                if !unc_root {
                    out.push(r"\");
                }
                need_sep = false;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if need_sep {
                    out.push(r"\");
                }
                out.push("..");
                need_sep = true;
            }
            Component::Normal(s) => {
                if need_sep {
                    out.push(r"\");
                }
                out.push(s);
                need_sep = true;
            }
        }
    }
    if out.is_empty() {
        out.push(".");
    }
    PathBuf::from(out)
}

/// `X:` followed by nothing or a separator, as UTF-16 units.
#[cfg(windows)]
fn is_drive(w: &[u16]) -> bool {
    let letter = |u: u16| u < 0x80 && (u as u8).is_ascii_alphabetic();
    let sep = |u: u16| u == b'\\' as u16 || u == b'/' as u16;
    w.len() >= 2 && letter(w[0]) && w[1] == b':' as u16 && (w.len() == 2 || sep(w[2]))
}

/// `normalize(p)` as the text stored in state.db and journal entries (to_string_lossy).
///
/// A path that is not valid Unicode (Windows: a lone UTF-16 surrogate;
/// Unix: bytes that are not UTF-8) is stored with U+FFFD in its place, so
/// its stored text does not round-trip to the same path.
pub fn stored(p: &Path) -> String {
    normalize(p).to_string_lossy().into_owned()
}

/// `fs::canonicalize` then `normalize` (Unix: exactly `fs::canonicalize`).
// The one sanctioned call: every other site goes through here.
#[allow(clippy::disallowed_methods)]
pub fn canonical(p: &Path) -> std::io::Result<PathBuf> {
    Ok(normalize(&std::fs::canonicalize(p)?))
}

/// [`canonical`] answers reused within ONE pass (a discoveries scan) where
/// the same path is resolved several times (link dedupe, free-mode and
/// marker lookups for one listed folder). Made at the start of the pass and
/// dropped at its end, never kept across passes: a link can change between
/// them. For classification only: a check that guards a read, write, move or
/// delete resolves the path live with [`canonical`], at that moment.
#[derive(Debug, Default)]
pub struct PassCanonical {
    memo: std::sync::Mutex<std::collections::HashMap<PathBuf, Option<PathBuf>>>,
}

impl PassCanonical {
    pub fn new() -> Self {
        Self::default()
    }

    /// [`canonical`]`(p)`, resolved the first time this pass asks for `p`;
    /// `None` when it failed (a dangling link, a loop, a missing path). A
    /// failure is remembered too: the rest of the scan answers `None` for
    /// that path without asking again.
    pub fn canonical(&self, p: &Path) -> Option<PathBuf> {
        let mut memo = self.memo.lock().unwrap_or_else(|e| e.into_inner());
        memo.entry(p.to_path_buf())
            .or_insert_with(|| canonical(p).ok())
            .clone()
    }
}

/// Same place: `normalize` both, then equal (Windows: case-insensitive, `CompareStringOrdinal`
/// per component). False when either side holds a `..` component.
pub fn same_place(a: &Path, b: &Path) -> bool {
    let (a, b) = (normalize(a), normalize(b));
    if has_parent(&a) || has_parent(&b) {
        return false;
    }
    #[cfg(windows)]
    {
        let (ca, cb): (Vec<_>, Vec<_>) = (a.components().collect(), b.components().collect());
        ca.len() == cb.len() && ca.iter().zip(&cb).all(|(x, y)| component_eq(x, y))
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

/// `a` is `base` or under it, by whole components, after `normalize` (Windows: case-insensitive).
/// False when either side holds a `..` component.
pub fn starts_with(a: &Path, base: &Path) -> bool {
    let (a, base) = (normalize(a), normalize(base));
    if has_parent(&a) || has_parent(&base) {
        return false;
    }
    #[cfg(windows)]
    {
        let (ca, cb): (Vec<_>, Vec<_>) = (a.components().collect(), base.components().collect());
        cb.len() <= ca.len() && ca.iter().zip(&cb).all(|(x, y)| component_eq(x, y))
    }
    #[cfg(not(windows))]
    {
        a.starts_with(base)
    }
}

fn has_parent(p: &Path) -> bool {
    p.components().any(|c| c == Component::ParentDir)
}

#[cfg(windows)]
fn component_eq(a: &Component<'_>, b: &Component<'_>) -> bool {
    std::mem::discriminant(a) == std::mem::discriminant(b) && name_eq(a.as_os_str(), b.as_os_str())
}

/// Windows' own comparison of two names without case.
#[cfg(windows)]
fn name_eq(a: &OsStr, b: &OsStr) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Globalization::{CompareStringOrdinal, CSTR_EQUAL};

    let a: Vec<u16> = a.encode_wide().collect();
    let b: Vec<u16> = b.encode_wide().collect();
    if a.is_empty() || b.is_empty() {
        return a.is_empty() && b.is_empty();
    }
    let (Ok(la), Ok(lb)) = (i32::try_from(a.len()), i32::try_from(b.len())) else {
        return false;
    };
    // SAFETY: both pointers point at live, non-empty `Vec<u16>` buffers of
    // exactly `la` and `lb` units, which outlive the call; the counts are
    // explicit, so no NUL terminator is needed, and the function only reads.
    let r = unsafe { CompareStringOrdinal(a.as_ptr(), la, b.as_ptr(), lb, 1) };
    r == CSTR_EQUAL
}

#[cfg(not(windows))]
fn name_eq(a: &OsStr, b: &OsStr) -> bool {
    lower(&a.to_string_lossy()) == lower(&b.to_string_lossy())
}

#[cfg(not(windows))]
fn lower(s: &str) -> String {
    s.chars().flat_map(char::to_lowercase).collect()
}

/// `/`-joined relative path (hashes, tar members, uploads).
pub fn rel_slash(rel: &Path) -> String {
    let mut parts: Vec<String> = Vec::new();
    for c in rel.components() {
        match c {
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            Component::ParentDir => parts.push("..".to_string()),
            Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
        }
    }
    parts.join("/")
}

/// `Some(on-disk name)` when `dir/name` resolves to an entry whose name on disk differs
/// from `name` only by case (a case-insensitive file system); `None` otherwise. Reads only.
///
/// `None` without touching the disk when `name` is empty, `.` or `..`, or
/// holds a `/`; on Windows also when it holds a `\` or a `:` (`C:x` would make
/// `dir.join(name)` leave `dir`). On Unix a `\` is an ordinary name character.
/// Windows compares with `CompareStringOrdinal`.
pub fn case_variant(dir: &Path, name: &str) -> std::io::Result<Option<String>> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') {
        return Ok(None);
    }
    #[cfg(windows)]
    if name.contains(['\\', ':']) {
        return Ok(None);
    }
    match std::fs::symlink_metadata(dir.join(name)) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    }
    let want = OsStr::new(name);
    let mut variant = None;
    for entry in std::fs::read_dir(dir)? {
        let on_disk = entry?.file_name();
        if on_disk == want {
            return Ok(None);
        }
        if variant.is_none() && name_eq(&on_disk, want) {
            variant = Some(on_disk.to_string_lossy().into_owned());
        }
    }
    Ok(variant)
}

#[cfg(test)]
#[path = "path_key_tests.rs"]
mod tests;
