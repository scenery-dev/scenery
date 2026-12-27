//! Handle-relative writes for scaffolding a skill bundle (SEC1/F3 follow-up).
//!
//! Checking a path for symlinks and then writing to it leaves a window in
//! which another local user can swap a directory for a symlink. On Unix a
//! [`BundleDir`] closes it: the directory is opened once with `O_NOFOLLOW`,
//! and every later create, open and rename goes through that file descriptor
//! (`mkdirat`, `openat`, `renameat`), so swapping the *path* afterwards cannot
//! redirect a write. Elsewhere it falls back to path checks.

use anyhow::Result;
use camino::Utf8Path;

#[cfg(unix)]
pub use unix::BundleDir;

#[cfg(not(unix))]
pub use fallback::BundleDir;

/// `name` must be one plain path component.
fn check_component(name: &str) -> Result<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
        anyhow::bail!("invalid path component {name:?}");
    }
    Ok(())
}

#[cfg(unix)]
mod unix {
    use super::*;
    use anyhow::Context;
    use std::ffi::CString;
    use std::io::Write;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    /// An open directory. Operations are relative to the handle.
    pub struct BundleDir {
        fd: OwnedFd,
        label: String,
    }

    fn cstr(s: &str) -> Result<CString> {
        CString::new(s).map_err(|_| anyhow::anyhow!("path contains a NUL byte"))
    }

    fn errno() -> std::io::Error {
        std::io::Error::last_os_error()
    }

    impl BundleDir {
        /// Open `path` as a directory, refusing a symlink in the final
        /// component. A missing directory is created first.
        pub fn open_or_create(path: &Utf8Path) -> Result<Self> {
            let c = cstr(path.as_str())?;
            match std::fs::symlink_metadata(path) {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    // SAFETY: `c` is a valid NUL-terminated path.
                    let rc = unsafe { libc::mkdir(c.as_ptr(), 0o755) };
                    if rc != 0 && errno().kind() != std::io::ErrorKind::AlreadyExists {
                        return Err(errno())
                            .with_context(|| format!("failed to create directory {path}"));
                    }
                }
                Err(e) => return Err(e).with_context(|| format!("failed to inspect {path}")),
            }
            // SAFETY: valid path; the returned fd is owned below.
            let fd = unsafe {
                libc::open(
                    c.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if fd < 0 {
                return Err(errno()).with_context(|| {
                    format!("refusing to write through {path} (not a real directory)")
                });
            }
            // SAFETY: `fd` was just returned by open and is not used elsewhere.
            Ok(Self {
                fd: unsafe { OwnedFd::from_raw_fd(fd) },
                label: path.to_string(),
            })
        }

        /// Open (creating if missing) the child directory `name`, refusing a
        /// symlink.
        pub fn subdir(&self, name: &str) -> Result<Self> {
            super::check_component(name)?;
            let c = cstr(name)?;
            // SAFETY: valid dir fd and path.
            let rc = unsafe { libc::mkdirat(self.fd.as_raw_fd(), c.as_ptr(), 0o755) };
            if rc != 0 && errno().kind() != std::io::ErrorKind::AlreadyExists {
                return Err(errno())
                    .with_context(|| format!("failed to create directory {}/{name}", self.label));
            }
            // SAFETY: valid dir fd and path.
            let fd = unsafe {
                libc::openat(
                    self.fd.as_raw_fd(),
                    c.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if fd < 0 {
                return Err(errno()).with_context(|| {
                    format!(
                        "refusing to write through {}/{name} (not a real directory)",
                        self.label
                    )
                });
            }
            Ok(Self {
                // SAFETY: fresh fd from openat.
                fd: unsafe { OwnedFd::from_raw_fd(fd) },
                label: format!("{}/{name}", self.label),
            })
        }

        /// Write `name` in this directory: refuse an existing symlink or
        /// directory, write a fresh `O_EXCL` temp file, rename it over the
        /// target (so a hard-linked inode is never written through).
        pub fn write_file(&self, name: &str, content: &[u8]) -> Result<()> {
            super::check_component(name)?;
            let target = cstr(name)?;

            // SAFETY: zeroed stat is a valid out-parameter.
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            // SAFETY: valid dir fd, path and out pointer.
            let rc = unsafe {
                libc::fstatat(
                    self.fd.as_raw_fd(),
                    target.as_ptr(),
                    &mut st,
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            };
            if rc == 0 {
                let kind = st.st_mode & libc::S_IFMT;
                if kind == libc::S_IFLNK {
                    anyhow::bail!("refusing to write through symlink {}/{name}", self.label);
                }
                if kind == libc::S_IFDIR {
                    anyhow::bail!("{}/{name} exists and is a directory", self.label);
                }
            } else if errno().kind() != std::io::ErrorKind::NotFound {
                return Err(errno())
                    .with_context(|| format!("failed to inspect {}/{name}", self.label));
            }

            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let tmp_name = format!(".{name}.scn-import-{}-{nanos}.tmp", std::process::id());
            let tmp = cstr(&tmp_name)?;
            // SAFETY: valid dir fd and path.
            let fd = unsafe {
                libc::openat(
                    self.fd.as_raw_fd(),
                    tmp.as_ptr(),
                    libc::O_WRONLY
                        | libc::O_CREAT
                        | libc::O_EXCL
                        | libc::O_NOFOLLOW
                        | libc::O_CLOEXEC,
                    0o644 as libc::c_uint,
                )
            };
            if fd < 0 {
                return Err(errno())
                    .with_context(|| format!("failed to create {}/{tmp_name}", self.label));
            }
            // SAFETY: fresh fd from openat.
            let mut f = unsafe { std::fs::File::from_raw_fd(fd) };

            let result = (|| -> Result<()> {
                f.write_all(content)
                    .with_context(|| format!("failed to write {}/{tmp_name}", self.label))?;
                drop(f);
                // SAFETY: valid dir fd and paths.
                let rc = unsafe {
                    libc::renameat(
                        self.fd.as_raw_fd(),
                        tmp.as_ptr(),
                        self.fd.as_raw_fd(),
                        target.as_ptr(),
                    )
                };
                if rc != 0 {
                    return Err(errno())
                        .with_context(|| format!("failed to write {}/{name}", self.label));
                }
                Ok(())
            })();
            if result.is_err() {
                // SAFETY: valid dir fd and path.
                unsafe { libc::unlinkat(self.fd.as_raw_fd(), tmp.as_ptr(), 0) };
            }
            result
        }
    }
}

#[cfg(not(unix))]
mod fallback {
    use super::*;
    use crate::reparse::{classify, Entry};
    use anyhow::Context;
    use camino::Utf8PathBuf;
    use std::fs;
    use std::io::Write;

    /// Path-based fallback (Windows): no directory handle to hold, so before
    /// every create each component from the bundle root down is classified
    /// without following it, and a link (a junction or symlink) or any other
    /// reparse point among them refuses the write. Files are created new
    /// (`create_new`) with `FILE_FLAG_OPEN_REPARSE_POINT`, so the final
    /// component is never a reparse point the create goes through.
    ///
    /// What this does NOT close: a PARENT folder swapped for a junction
    /// between the check and the create (or the rename that follows it) is
    /// followed, because `FILE_FLAG_OPEN_REPARSE_POINT` applies to the last
    /// component only, so the write can land where the junction points. The
    /// chain is checked again right before the rename, which narrows the
    /// window but does not close it. Only someone who can already write the
    /// bundle's parent folders can do this.
    pub struct BundleDir {
        /// The bundle root, as given to [`BundleDir::open_or_create`].
        root: Utf8PathBuf,
        /// The components from the root down to this folder.
        rel: Vec<String>,
    }

    fn refuse_entry(path: &Utf8Path, entry: Entry) -> Result<()> {
        match entry {
            Entry::Dir => Ok(()),
            Entry::Link(_) => anyhow::bail!("refusing to write through link {path}"),
            Entry::OtherReparse { .. } => anyhow::bail!(
                "refusing to write through {path} (a special entry such as an online-only file or a mounted drive)"
            ),
            Entry::File => anyhow::bail!("{path} exists and is not a directory"),
            Entry::Missing => anyhow::bail!("{path} is gone"),
        }
    }

    /// `name` is one plain component that Windows keeps as written.
    fn check_name(name: &str) -> Result<()> {
        super::check_component(name)?;
        crate::win_names::check_component(name)
            .map_err(|why| anyhow::anyhow!("invalid path component {name:?}: {why}"))
    }

    impl BundleDir {
        pub fn open_or_create(path: &Utf8Path) -> Result<Self> {
            match classify(path.as_std_path())
                .with_context(|| format!("failed to inspect {path}"))?
            {
                Entry::Missing => fs::create_dir(path)
                    .with_context(|| format!("failed to create directory {path}"))?,
                other => refuse_entry(path, other)?,
            }
            let dir = Self {
                root: path.to_path_buf(),
                rel: Vec::new(),
            };
            dir.check_chain()?;
            Ok(dir)
        }

        fn path(&self) -> Utf8PathBuf {
            let mut p = self.root.clone();
            for c in &self.rel {
                p.push(c);
            }
            p
        }

        /// Every component from the bundle root down to this folder is a
        /// plain folder, read without following anything.
        fn check_chain(&self) -> Result<()> {
            let mut p = self.root.clone();
            let entry =
                classify(p.as_std_path()).with_context(|| format!("failed to inspect {p}"))?;
            refuse_entry(&p, entry)?;
            for c in &self.rel {
                p.push(c);
                let entry =
                    classify(p.as_std_path()).with_context(|| format!("failed to inspect {p}"))?;
                refuse_entry(&p, entry)?;
            }
            Ok(())
        }

        pub fn subdir(&self, name: &str) -> Result<Self> {
            check_name(name)?;
            self.check_chain()?;
            let path = self.path().join(name);
            match classify(path.as_std_path())
                .with_context(|| format!("failed to inspect {path}"))?
            {
                Entry::Missing => match fs::create_dir(&path) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => {
                        return Err(e).with_context(|| format!("failed to create directory {path}"))
                    }
                },
                other => refuse_entry(&path, other)?,
            }
            let mut rel = self.rel.clone();
            rel.push(name.to_string());
            let dir = Self {
                root: self.root.clone(),
                rel,
            };
            dir.check_chain()?;
            Ok(dir)
        }

        pub fn write_file(&self, name: &str, content: &[u8]) -> Result<()> {
            check_name(name)?;
            self.check_chain()?;
            let path = self.path().join(name);
            match classify(path.as_std_path())
                .with_context(|| format!("failed to inspect {path}"))?
            {
                Entry::Missing | Entry::File => {}
                Entry::Dir => anyhow::bail!("{path} exists and is a directory"),
                Entry::Link(_) => anyhow::bail!("refusing to write through link {path}"),
                Entry::OtherReparse { .. } => anyhow::bail!(
                    "refusing to write over {path} (a special entry such as an online-only file)"
                ),
            }
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let tmp = self.path().join(format!(
                ".{name}.scn-import-{}-{nanos}.tmp",
                std::process::id()
            ));
            let result = (|| -> Result<()> {
                let mut opts = fs::OpenOptions::new();
                opts.write(true).create_new(true);
                #[cfg(windows)]
                {
                    use std::os::windows::fs::OpenOptionsExt;
                    opts.custom_flags(
                        windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
                    );
                }
                let mut f = opts
                    .open(tmp.as_std_path())
                    .with_context(|| format!("failed to create {tmp}"))?;
                f.write_all(content)
                    .with_context(|| format!("failed to write {tmp}"))?;
                drop(f);
                // The folder chain is checked again right before the rename.
                self.check_chain()?;
                crate::fs_retry::rename(tmp.as_std_path(), path.as_std_path())
                    .with_context(|| format!("failed to write {path}"))
            })();
            if result.is_err() {
                let _ = crate::fs_retry::remove_file(tmp.as_std_path());
            }
            result
        }
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use std::fs;

    fn junction(target: &std::path::Path, link: &std::path::Path) {
        crate::links::create_dir_link(target, link).unwrap();
        assert!(crate::links::is_link(link));
    }

    #[test]
    fn bundle_dir_refuses_a_junction_parent() {
        let t = tempfile::tempdir().unwrap();
        let root = camino::Utf8PathBuf::from_path_buf(t.path().to_path_buf()).unwrap();
        let outside = root.join("outside");
        fs::create_dir_all(&outside).unwrap();
        let out = root.join("out");
        fs::create_dir_all(&out).unwrap();
        junction(outside.as_std_path(), out.join("sub").as_std_path());

        let dir = BundleDir::open_or_create(&out).unwrap();
        assert!(dir.subdir("sub").is_err());
        assert!(dir.write_file("sub", b"x").is_err());
        assert_eq!(
            fs::read_dir(&outside).unwrap().count(),
            0,
            "nothing escaped"
        );
    }

    #[test]
    fn bundle_dir_refuses_a_junction_root_and_a_parent_swapped_later() {
        let t = tempfile::tempdir().unwrap();
        let root = camino::Utf8PathBuf::from_path_buf(t.path().to_path_buf()).unwrap();
        let outside = root.join("outside");
        fs::create_dir_all(&outside).unwrap();
        let link = root.join("link");
        junction(outside.as_std_path(), link.as_std_path());
        assert!(BundleDir::open_or_create(&link).is_err());

        let bundle = root.join("bundle");
        let dir = BundleDir::open_or_create(&bundle).unwrap();
        let sub = dir.subdir("prompts").unwrap();
        sub.write_file("system.txt", b"y").unwrap();
        assert_eq!(fs::read(bundle.join("prompts/system.txt")).unwrap(), b"y");
        // The path is swapped for a junction after the folder was opened.
        crate::fs_retry::rename(
            bundle.join("prompts").as_std_path(),
            root.join("moved").as_std_path(),
        )
        .unwrap();
        junction(outside.as_std_path(), bundle.join("prompts").as_std_path());
        assert!(sub.write_file("other.txt", b"z").is_err());
        assert_eq!(
            fs::read_dir(&outside).unwrap().count(),
            0,
            "nothing escaped"
        );
    }

    #[test]
    fn bundle_dir_refuses_names_windows_does_not_keep() {
        let t = tempfile::tempdir().unwrap();
        let root = camino::Utf8PathBuf::from_path_buf(t.path().to_path_buf()).unwrap();
        let dir = BundleDir::open_or_create(&root.join("d")).unwrap();
        for bad in ["aux.md", "CON", "notes.", "a:b"] {
            assert!(dir.write_file(bad, b"x").is_err(), "{bad}");
            assert!(dir.subdir(bad).is_err(), "{bad}");
        }
        dir.write_file("ok.md", b"x").unwrap();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;

    fn tmp() -> (tempfile::TempDir, camino::Utf8PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = camino::Utf8PathBuf::from_path_buf(crate::path_key::canonical(d.path()).unwrap())
            .unwrap();
        (d, p)
    }

    #[test]
    fn write_goes_through_the_open_handle_even_if_the_path_is_swapped() {
        let (_g, root) = tmp();
        let bundle = root.join("bundle");
        let outside = root.join("outside");
        fs::create_dir_all(&outside).unwrap();

        let dir = BundleDir::open_or_create(&bundle).unwrap();
        // The race: after the directory was verified, the path is swapped for
        // a symlink to somewhere else.
        crate::fs_retry::rename(bundle.as_std_path(), root.join("moved").as_std_path()).unwrap();
        std::os::unix::fs::symlink(&outside, &bundle).unwrap();

        dir.write_file("workflow.yaml", b"x").unwrap();
        let sub = dir.subdir("prompts").unwrap();
        sub.write_file("system.txt", b"y").unwrap();

        assert_eq!(
            fs::read_dir(&outside).unwrap().count(),
            0,
            "nothing escaped"
        );
        assert_eq!(fs::read(root.join("moved/workflow.yaml")).unwrap(), b"x");
        assert_eq!(
            fs::read(root.join("moved/prompts/system.txt")).unwrap(),
            b"y"
        );
    }

    #[test]
    fn refuses_symlinked_dir_subdir_and_file() {
        let (_g, root) = tmp();
        let outside = root.join("outside");
        fs::create_dir_all(&outside).unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        assert!(BundleDir::open_or_create(&link).is_err());

        let real = root.join("real");
        let dir = BundleDir::open_or_create(&real).unwrap();
        std::os::unix::fs::symlink(&outside, real.join("prompts")).unwrap();
        assert!(dir.subdir("prompts").is_err());
        std::os::unix::fs::symlink(outside.join("victim"), real.join("f")).unwrap();
        assert!(dir.write_file("f", b"z").is_err());
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    }

    #[test]
    fn rejects_non_component_names() {
        let (_g, root) = tmp();
        let dir = BundleDir::open_or_create(&root.join("d")).unwrap();
        for bad in ["", ".", "..", "a/b", "../x"] {
            assert!(dir.write_file(bad, b"x").is_err(), "{bad}");
            assert!(dir.subdir(bad).is_err(), "{bad}");
        }
    }
}
