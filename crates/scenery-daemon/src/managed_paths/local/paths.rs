//! Paths in free mode: the managed skills folders, containment checks for
//! sources and recorded paths, `~` masking, and the canonical / Claude Code
//! paths of a slug.

use std::{
    fs,
    path::{Component, Path, PathBuf},
};

/// `~/.agents/skills/<slug>`, the one real copy of a managed skill.
pub(super) fn canonical_path(home: &Path, slug: &str) -> PathBuf {
    home.join(".agents").join("skills").join(slug)
}

/// `~/.claude/skills/<slug>`, where Claude Code gets its symlink.
pub(super) fn claude_link_path(home: &Path, slug: &str) -> PathBuf {
    home.join(".claude").join("skills").join(slug)
}

/// Show `p` with the home directory written as `~`.
/// Pure.
pub(super) fn tilde(home: &Path, p: &Path) -> String {
    match p.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

/// Error text with every occurrence of the home path masked.
/// Pure.
pub(super) fn mask(home: &Path, text: &str) -> String {
    let h = home.display().to_string();
    if h.is_empty() || h == "/" {
        return text.to_string();
    }
    text.replace(&h, "~")
}

/// Do `a` and `b` name the same directory (as written, or canonicalized)?
/// Read-only.
pub(super) fn same_path(a: &Path, b: &Path) -> bool {
    a == b
        || matches!(
            (scenery_core::path_key::canonical(a), scenery_core::path_key::canonical(b)),
            (Ok(x), Ok(y)) if scenery_core::path_key::same_place(&x, &y)
        )
}

/// Is anything at `p` (a symlink counts, and is not followed)? Read-only.
pub(super) fn exists_no_follow(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

/// `p` as the string key used in rows and records. Pure.
pub(super) fn skey(p: &Path) -> String {
    p.to_string_lossy().to_string()
}

/// Roots a source may live directly inside: `~/.agents/skills` and the client
/// skills folders the inventory lists, computed for `home`.
fn managed_roots(home: &Path) -> Vec<PathBuf> {
    let mut roots = vec![
        home.join(".agents").join("skills"),
        home.join(".claude").join("skills"),
        home.join(".pi").join("agent").join("skills"),
    ];
    if let Ok(extra) = std::env::var("SCENERY_EXTRA_SKILL_ROOTS") {
        roots.extend(
            extra
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
        );
    }
    roots
}

/// A source is only managed when it is named `slug` and sits directly inside
/// one of [`managed_roots`] (compared canonicalized).
/// Read-only.
pub(super) fn in_managed_folder(home: &Path, slug: &str, path: &Path) -> bool {
    if path.file_name().and_then(|n| n.to_str()) != Some(slug) {
        return false;
    }
    let Some(parent) = path
        .parent()
        .and_then(|p| scenery_core::path_key::canonical(p).ok())
    else {
        return false;
    };
    managed_roots(home)
        .iter()
        .filter_map(|r| scenery_core::path_key::canonical(r).ok())
        .any(|r| scenery_core::path_key::same_place(&r, &parent))
}

/// Canonicalize the deepest existing ancestor of `p` and append the rest.
fn canon_existing(p: &Path) -> Option<PathBuf> {
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = p.to_path_buf();
    loop {
        if let Ok(c) = scenery_core::path_key::canonical(&cur) {
            let mut out = c;
            for r in rest.iter().rev() {
                out.push(r);
            }
            return Some(out);
        }
        rest.push(cur.file_name()?.to_os_string());
        cur = cur.parent()?.to_path_buf();
    }
}

/// Absolute and without `..` components. Pure.
pub(super) fn plain_absolute(p: &Path) -> bool {
    p.is_absolute() && !p.components().any(|c| matches!(c, Component::ParentDir))
}

/// [`in_managed_folder`] for a path that may no longer exist (a recorded
/// original): the existing part of the parent is canonicalized.
/// Read-only.
pub(super) fn recorded_original_ok(home: &Path, slug: &str, path: &Path) -> bool {
    if !plain_absolute(path) || path.file_name().and_then(|n| n.to_str()) != Some(slug) {
        return false;
    }
    let Some(parent) = path.parent().and_then(canon_existing) else {
        return false;
    };
    managed_roots(home)
        .iter()
        .filter_map(|r| canon_existing(r))
        .any(|r| scenery_core::path_key::same_place(&r, &parent))
}

/// Is `p` (no `..`, absolute) inside `root`, both compared with their
/// existing parts canonicalized? Read-only.
pub(super) fn inside(root: &Path, p: &Path) -> bool {
    plain_absolute(p)
        && p.starts_with(root)
        && match (canon_existing(root), p.parent().and_then(canon_existing)) {
            (Some(r), Some(pp)) => scenery_core::path_key::starts_with(&pp, &r),
            _ => false,
        }
}

/// Directories that do not exist yet along `p` (outermost first).
/// Read-only.
pub(super) fn missing_ancestors(p: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = p
        .ancestors()
        .take_while(|a| !a.as_os_str().is_empty() && !exists_no_follow(a))
        .map(Path::to_path_buf)
        .collect();
    v.reverse();
    v
}
