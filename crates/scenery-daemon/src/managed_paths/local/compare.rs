//! Tree comparisons for free mode. Every comparison is bounded, streams file
//! contents and never follows symlinks; any error or cap means "not equal /
//! not a subset", which is always the keep-and-set-aside side.

use super::super::marker::ORIGIN_LOCAL_MANAGED;
use super::SIDECAR;
use scenery_core::safe_copy::tree_fingerprint;
use std::{fs, io, path::Path};

/// Full-fidelity fingerprint of a tree (names, types, bytes, link targets).
/// Read-only; `None` on any error.
pub(super) fn fp(p: &Path) -> Option<String> {
    tree_fingerprint(p, &[]).ok()
}

#[cfg(unix)]
fn mode_bits(m: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    m.permissions().mode() & 0o7777
}
#[cfg(not(unix))]
fn mode_bits(_m: &fs::Metadata) -> u32 {
    0
}

/// Entries of `dir` by name (`skip` is left out at the top level only).
/// Read-only.
pub(super) fn entry_names(dir: &Path, skip: Option<&str>) -> Option<Vec<String>> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| Some(n.as_str()) != skip)
        .collect();
    v.sort();
    Some(v)
}

/// Caps for the tree comparisons: past any of them the answer is "not
/// equal / not a subset", which is the keep-and-set-aside side.
struct Budget {
    entries: usize,
}

const MAX_ENTRIES: usize = 50_000;
const MAX_DEPTH: usize = 64;
const CHUNK: usize = 64 * 1024;

/// Do the two files hold the same bytes? Streams in fixed-size chunks.
fn same_bytes(a: &Path, b: &Path) -> bool {
    let (Ok(mut fa), Ok(mut fb)) = (fs::File::open(a), fs::File::open(b)) else {
        return false;
    };
    let (mut ba, mut bb) = (vec![0u8; CHUNK], vec![0u8; CHUNK]);
    loop {
        let (Ok(na), Ok(nb)) = (read_full(&mut fa, &mut ba), read_full(&mut fb, &mut bb)) else {
            return false;
        };
        if na != nb || ba[..na] != bb[..nb] {
            return false;
        }
        if na == 0 {
            return true;
        }
    }
}

fn read_full(f: &mut fs::File, buf: &mut [u8]) -> io::Result<usize> {
    use std::io::Read;
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

/// Full comparison of two trees: names, types, file bytes and link targets,
/// plus permission bits when `modes`. `skip_root` is ignored at the top level
/// of both. Never follows links; streams file contents; any error or cap
/// means "not equal".
/// Read-only.
pub(super) fn tree_equal(a: &Path, b: &Path, skip_root: Option<&str>, modes: bool) -> bool {
    let mut budget = Budget { entries: 0 };
    tree_equal_in(a, b, skip_root, modes, 0, &mut budget)
}

fn tree_equal_in(
    a: &Path,
    b: &Path,
    skip_root: Option<&str>,
    modes: bool,
    depth: usize,
    budget: &mut Budget,
) -> bool {
    budget.entries += 1;
    if depth > MAX_DEPTH || budget.entries > MAX_ENTRIES {
        return false;
    }
    let (Ok(ma), Ok(mb)) = (fs::symlink_metadata(a), fs::symlink_metadata(b)) else {
        return false;
    };
    let (ta, tb) = (ma.file_type(), mb.file_type());
    if ta.is_symlink() || tb.is_symlink() {
        return ta.is_symlink()
            && tb.is_symlink()
            && matches!((fs::read_link(a), fs::read_link(b)), (Ok(x), Ok(y)) if x == y);
    }
    if (modes && mode_bits(&ma) != mode_bits(&mb)) || ta.is_dir() != tb.is_dir() {
        return false;
    }
    if ta.is_dir() {
        let (Some(na), Some(nb)) = (entry_names(a, skip_root), entry_names(b, skip_root)) else {
            return false;
        };
        return na == nb
            && na
                .iter()
                .all(|n| tree_equal_in(&a.join(n), &b.join(n), None, modes, depth + 1, budget));
    }
    ta.is_file() && tb.is_file() && ma.len() == mb.len() && same_bytes(a, b)
}

/// Every entry of `a` exists in `b` with the same type and bytes or target.
/// Same bounds as [`tree_equal`].
/// Read-only.
pub(super) fn is_subset(a: &Path, b: &Path) -> bool {
    let mut budget = Budget { entries: 0 };
    is_subset_in(a, b, 0, &mut budget)
}

fn is_subset_in(a: &Path, b: &Path, depth: usize, budget: &mut Budget) -> bool {
    budget.entries += 1;
    if depth > MAX_DEPTH || budget.entries > MAX_ENTRIES {
        return false;
    }
    let (Ok(ma), Ok(mb)) = (fs::symlink_metadata(a), fs::symlink_metadata(b)) else {
        return false;
    };
    let (ta, tb) = (ma.file_type(), mb.file_type());
    if ta.is_symlink() {
        return tb.is_symlink()
            && matches!((fs::read_link(a), fs::read_link(b)), (Ok(x), Ok(y)) if x == y);
    }
    if ta.is_dir() {
        let (Some(na), true) = (entry_names(a, None), tb.is_dir()) else {
            return false;
        };
        return na
            .iter()
            .all(|n| is_subset_in(&a.join(n), &b.join(n), depth + 1, budget));
    }
    ta.is_file() && tb.is_file() && ma.len() == mb.len() && same_bytes(a, b)
}

/// Does `dir` carry Scenery's own `local_managed` sidecar?
/// Read-only.
pub(super) fn has_our_sidecar(dir: &Path) -> bool {
    fs::read_to_string(dir.join(SIDECAR))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get("origin").and_then(|o| o.as_str().map(str::to_owned)))
        .as_deref()
        == Some(ORIGIN_LOCAL_MANAGED)
}
