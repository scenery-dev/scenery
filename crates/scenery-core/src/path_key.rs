//! One stored, comparable form for every path Scenery keeps or compares.
//!
//! On Unix every function here is the plain std behavior: paths are stored
//! and compared exactly as given. On Windows the same place can be spelled
//! many ways (`\\?\C:\x`, `c:/x/`, `C:\X`), so paths are brought to one form
//! before they are stored ([`stored`]) and compared case-insensitively
//! ([`same_place`], [`starts_with`]).
//!
//! Case folding uses `char::to_lowercase`. NTFS compares with its own
//! upper-case table, and a folder can be made case-sensitive; both
//! differences are accepted, because Scenery builds its paths from the home
//! folder and from directory listings, so the case it compares is the case
//! on disk.

use std::path::{Component, Path, PathBuf};

/// Unix: unchanged. Windows: `\\?\X:\` -> `X:\`, `\\?\UNC\s\sh\` -> `\\s\sh\`, `/` -> `\`,
/// drive letter upper-case, `.` components dropped, no trailing separator except a root.
/// Pure: no I/O, never resolves links, never changes the case of anything but the drive letter.
///
/// Windows details: `..` is kept as written; a relative or drive-relative
/// path (`C:foo`) stays relative; a UNC share root keeps its root form
/// (`\\srv\sh\`). Other verbatim forms (`\\?\Volume{..}\`) and the NT form
/// (`\??\C:\x`) are left as they are.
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
    use std::path::Prefix;

    let raw = p.as_os_str().to_string_lossy();
    // Drop the verbatim prefix for drive and UNC paths, so the rest parses
    // with the normal rules (`/` is a separator, `.` is dropped).
    let plain: String = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\").filter(|r| is_drive(r)) {
        rest.to_string()
    } else {
        raw.into_owned()
    };
    let plain = if plain.starts_with(r"\\?\") {
        plain
    } else {
        plain.replace('/', "\\")
    };

    let mut out = String::new();
    // True when the next component needs a `\` before it.
    let mut need_sep = false;
    for c in Path::new(&plain).components() {
        match c {
            Component::Prefix(pc) => {
                match pc.kind() {
                    Prefix::Disk(d) | Prefix::VerbatimDisk(d) => {
                        out.push((d as char).to_ascii_uppercase());
                        out.push(':');
                    }
                    Prefix::UNC(s, sh) | Prefix::VerbatimUNC(s, sh) => {
                        out.push_str(r"\\");
                        out.push_str(&s.to_string_lossy());
                        out.push('\\');
                        out.push_str(&sh.to_string_lossy());
                    }
                    Prefix::DeviceNS(_) | Prefix::Verbatim(_) => {
                        out.push_str(&pc.as_os_str().to_string_lossy());
                    }
                }
                need_sep = false;
            }
            Component::RootDir => {
                out.push('\\');
                need_sep = false;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if need_sep {
                    out.push('\\');
                }
                out.push_str("..");
                need_sep = true;
            }
            Component::Normal(s) => {
                if need_sep {
                    out.push('\\');
                }
                out.push_str(&s.to_string_lossy());
                need_sep = true;
            }
        }
    }
    if out.is_empty() {
        out.push('.');
    }
    PathBuf::from(out)
}

/// `X:` followed by nothing or a separator.
#[cfg(windows)]
fn is_drive(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b.len() == 2 || b[2] == b'\\' || b[2] == b'/')
}

/// `normalize(p)` as the text stored in state.db and journal entries (to_string_lossy).
pub fn stored(p: &Path) -> String {
    normalize(p).to_string_lossy().into_owned()
}

/// `fs::canonicalize` then `normalize` (Unix: exactly `fs::canonicalize`).
pub fn canonical(p: &Path) -> std::io::Result<PathBuf> {
    Ok(normalize(&std::fs::canonicalize(p)?))
}

/// Same place: `normalize` both, then equal (Windows: case-insensitive, `char::to_lowercase`).
pub fn same_place(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        fold(&normalize(a)) == fold(&normalize(b))
    }
    #[cfg(not(windows))]
    {
        normalize(a) == normalize(b)
    }
}

/// `a` is `base` or under it, by whole components, after `normalize` (Windows: case-insensitive).
pub fn starts_with(a: &Path, base: &Path) -> bool {
    #[cfg(windows)]
    {
        Path::new(&fold(&normalize(a))).starts_with(Path::new(&fold(&normalize(base))))
    }
    #[cfg(not(windows))]
    {
        normalize(a).starts_with(normalize(base))
    }
}

#[cfg(windows)]
fn fold(p: &Path) -> String {
    lower(&p.to_string_lossy())
}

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
pub fn case_variant(dir: &Path, name: &str) -> std::io::Result<Option<String>> {
    match std::fs::symlink_metadata(dir.join(name)) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    }
    let want = lower(name);
    let mut variant = None;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let on_disk = entry.file_name();
        let on_disk = on_disk.to_string_lossy();
        if on_disk == name {
            return Ok(None);
        }
        if variant.is_none() && lower(&on_disk) == want {
            variant = Some(on_disk.into_owned());
        }
    }
    Ok(variant)
}

#[cfg(test)]
#[path = "path_key_tests.rs"]
mod tests;
