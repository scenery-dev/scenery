//! Refuse bundles whose paths collide on a case-insensitive or
//! normalisation-insensitive disk (macOS APFS/HFS+, Windows NTFS).
//!
//! A bundle holding both `SKILL.md` and `skill.md` is reviewed as two files on
//! a case-sensitive disk, but on a Mac or Windows disk the second write
//! replaces the first, so what runs is not what was reviewed. The check is
//! made on every system, so a bundle behaves the same everywhere, and before
//! anything is written.
//!
//! Folding: Unicode NFD, lower-cased, NFD again (`unicode-normalization`,
//! already a dependency of this crate). Every folder prefix of every path is
//! compared too, so `Docs/a.md` and `docs/b.md` are refused as well.

use anyhow::{bail, Context, Result};
use std::collections::HashMap;
use std::path::Path;
use unicode_normalization::UnicodeNormalization;

/// One name component folded the way a case- and normalisation-insensitive
/// file system compares it.
pub fn fold_name(name: &str) -> String {
    let lower: String = name.nfd().collect::<String>().to_lowercase();
    lower.nfd().collect()
}

/// A path with a component Windows cannot hold (`win_names::check_component`,
/// for example `docs/aux.md`). Its text names only the relative `/` path, so
/// it can be shown to IT as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsNameRefused {
    /// The relative path, `/` separated, up to the refused component.
    pub path: String,
}

impl std::fmt::Display for WindowsNameRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "this skill has a file name Windows cannot use: {}",
            self.path
        )
    }
}

impl std::error::Error for WindowsNameRefused {}

/// Collects archive or tree paths and fails on the first collision.
#[derive(Default)]
pub struct Collisions {
    // folded prefix -> the prefix exactly as first seen
    seen: HashMap<String, String>,
}

impl Collisions {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add one path (its components, in order). Errors when it, or a folder
    /// above it, folds to a different spelling already seen. On Windows it
    /// also errors on a component Windows cannot hold
    /// (`win_names::check_component`), naming only the relative `/` path.
    pub fn add<S: AsRef<str>>(&mut self, components: &[S]) -> Result<()> {
        let mut exact = String::new();
        let mut folded = String::new();
        for c in components {
            if !exact.is_empty() {
                exact.push('/');
                folded.push('/');
            }
            exact.push_str(c.as_ref());
            #[cfg(windows)]
            if crate::win_names::check_component(c.as_ref()).is_err() {
                return Err(anyhow::Error::new(WindowsNameRefused { path: exact }));
            }
            folded.push_str(&fold_name(c.as_ref()));
            match self.seen.get(&folded) {
                Some(first) if *first != exact => bail!(
                    "the bundle has two paths that are the same file on a case-insensitive disk: \
                     '{first}' and '{exact}'; refusing to install it"
                ),
                Some(_) => {}
                None => {
                    self.seen.insert(folded.clone(), exact.clone());
                }
            }
        }
        Ok(())
    }
}

/// Check a list of relative file paths (`/` or `\\` separated) that is about
/// to be written, before the first write.
pub fn check_rel_paths<I, S>(paths: I) -> Result<()>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut c = Collisions::new();
    for p in paths {
        let parts: Vec<&str> = p
            .as_ref()
            .split(['/', '\\'])
            .filter(|x| !x.is_empty() && *x != ".")
            .collect();
        c.add(&parts)?;
    }
    Ok(())
}

/// Check a directory tree on disk (links are not followed).
pub fn check_tree(dir: &Path) -> Result<()> {
    let mut c = Collisions::new();
    walk(dir, &mut Vec::new(), &mut c)
}

fn walk(dir: &Path, rel: &mut Vec<String>, c: &mut Collisions) -> Result<()> {
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let entry = entry.with_context(|| format!("reading entry in {}", dir.display()))?;
        rel.push(entry.file_name().to_string_lossy().into_owned());
        c.add(rel)?;
        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            walk(&entry.path(), rel, c)?;
        }
        rel.pop();
    }
    Ok(())
}

#[cfg(test)]
#[path = "name_collision_tests.rs"]
mod tests;
