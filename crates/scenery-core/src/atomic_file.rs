//! Atomic, mode-preserving file replacement.
//!
//! Every rewrite of an AI-client config (`~/.claude.json` above all) goes
//! through [`write_atomic`]. Those files hold other MCP servers' env secrets,
//! Authorization headers and the H3 local key, and Claude Code keeps
//! `~/.claude.json` at 0600. A plain `fs::write` to a temp file followed by a
//! rename would create the temp file at the umask default (often 0644) and
//! carry that wider mode onto the real file, and a chmod after the write
//! would still leave the secrets readable for a moment. Here the temp file is
//! created with its final mode before any content is written.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Replace `path` with `contents` via a temp file in the same directory and
/// a rename, so readers see either the old or the new file, never a partial
/// one.
///
/// The new file gets the permission bits `path` has now. When `path` does
/// not exist yet it gets `new_file_mode`, or the umask default when that is
/// `None`. `path` is replaced as given: a symlink there is replaced, not
/// followed — resolve it first to write through it.
///
/// On failure the temp file is removed and `path` is left untouched. Windows
/// has no mode bits; the same rule holds through access lists. The new file
/// is owner-only ([`crate::owner_only`]) when `path` is owner-only now, or
/// when `path` does not exist and `new_file_mode` has no group or other bits;
/// otherwise it gets the folder's entries. The temp file is opened with no
/// sharing, so nobody else can open it while it is being made owner-only.
pub fn write_atomic(path: &Path, contents: &[u8], new_file_mode: Option<u32>) -> io::Result<()> {
    let tmp = temp_path_for(path);
    let result = write_new(&tmp, contents, mode_for(path, new_file_mode)?)
        .and_then(|()| crate::fs_retry::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// `.<name>.vh-tmp-<pid>-<nanos>-<seq>` next to `path`. The sequence number
/// keeps two writers in one process (the pusher runs on several threads)
/// from sharing a temp file even within one clock tick.
fn temp_path_for(path: &Path) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    parent.join(format!(
        ".{file_name}.vh-tmp-{}-{nanos}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ))
}

#[cfg(unix)]
fn mode_for(path: &Path, new_file_mode: Option<u32>) -> io::Result<Option<u32>> {
    use std::os::unix::fs::PermissionsExt;
    match fs::metadata(path) {
        Ok(meta) => Ok(Some(meta.permissions().mode() & 0o777)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(new_file_mode),
        Err(e) => Err(e),
    }
}

/// Windows keeps no mode bits, so the "bits `path` has now" are read from
/// its access list: an owner-only file gives `Some(0o600)` and any other
/// existing file `None` (the folder's entries). A new file gets the
/// requested mode. [`write_new`] reads the mode only for "owner-only or not".
#[cfg(windows)]
fn mode_for(path: &Path, new_file_mode: Option<u32>) -> io::Result<Option<u32>> {
    match fs::metadata(path) {
        Ok(_) => Ok(crate::owner_only::is_owner_only(path)?.then_some(0o600)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(new_file_mode),
        Err(e) => Err(e),
    }
}

/// Create `tmp` (which must not exist) with `mode` and write `contents`.
#[cfg(unix)]
fn write_new(tmp: &Path, contents: &[u8], mode: Option<u32>) -> io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    if let Some(mode) = mode {
        options.mode(mode);
    }
    let mut file = options.open(tmp)?;
    if let Some(mode) = mode {
        // `mode()` above is filtered by the umask; set the exact bits.
        file.set_permissions(fs::Permissions::from_mode(mode))?;
    }
    file.write_all(contents)
}

/// A mode with no group or other bits makes `tmp` owner-only
/// ([`crate::owner_only::restrict`]) while it is still empty, so the
/// content never exists readable by anyone else.
#[cfg(windows)]
fn write_new(tmp: &Path, contents: &[u8], mode: Option<u32>) -> io::Result<()> {
    let mut file = create_unshared(tmp)?;
    if mode.is_some_and(|m| m & 0o077 == 0) {
        crate::owner_only::restrict(tmp, crate::owner_only::Protect::File)?;
    }
    file.write_all(contents)
}

/// Create `tmp` (which must not exist) with no sharing: until this handle
/// is closed nobody else can open it, so a handle opened under the folder's
/// entries, before the file is made owner-only, cannot exist (an access
/// list change does not revoke a handle already open). `write_new` drops
/// the handle before the rename.
#[cfg(windows)]
fn create_unshared(tmp: &Path) -> io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .open(tmp)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "vh-atomic-file-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn replaces_content_and_leaves_no_temp_file() {
        let dir = temp_dir("basic");
        let path = dir.join("claude.json");
        write_atomic(&path, b"first", None).unwrap();
        write_atomic(&path, b"second, longer", None).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"second, longer");
        assert_eq!(entries(&dir), vec!["claude.json".to_string()]);
        let _ = crate::fs_retry::remove_dir_all(&dir);
    }

    #[test]
    fn failed_rename_leaves_target_and_no_temp_file() {
        let dir = temp_dir("fail");
        let path = dir.join("claude.json");
        fs::create_dir_all(&path).unwrap();
        assert!(write_atomic(&path, b"new", Some(0o600)).is_err());
        assert!(path.is_dir());
        assert_eq!(entries(&dir), vec!["claude.json".to_string()]);
        let _ = crate::fs_retry::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn new_owner_only_file_gets_a_protected_access_list() {
        let dir = temp_dir("acl");
        let secret = dir.join("secret");
        write_atomic(&secret, b"s", Some(0o600)).unwrap();
        let (protected, _) = crate::owner_only::read_dacl(&secret).unwrap();
        assert!(protected);
        assert!(!crate::owner_only::readable_by_others(&secret).unwrap());

        // A rewrite keeps it owner-only, whatever mode is asked for.
        write_atomic(&secret, b"s2", None).unwrap();
        assert!(crate::owner_only::is_owner_only(&secret).unwrap());
        write_atomic(&secret, b"s3", Some(0o644)).unwrap();
        assert!(crate::owner_only::is_owner_only(&secret).unwrap());
        assert_eq!(fs::read(&secret).unwrap(), b"s3");

        // A wider mode keeps the folder's entries, and so does a rewrite of
        // such a file, even when 0600 is asked for (Unix keeps 0664 then).
        let wide = dir.join("wide");
        write_atomic(&wide, b"w", Some(0o644)).unwrap();
        assert!(!crate::owner_only::read_dacl(&wide).unwrap().0);
        write_atomic(&wide, b"w2", Some(0o600)).unwrap();
        assert!(!crate::owner_only::read_dacl(&wide).unwrap().0);
        let _ = crate::fs_retry::remove_dir_all(&dir);
    }

    /// Nobody can open the temp file while it is held, so nobody can hold a
    /// handle from before it was made owner-only.
    #[cfg(windows)]
    #[test]
    fn temp_file_cannot_be_opened_by_a_second_handle() {
        const ERROR_SHARING_VIOLATION: i32 = 32;
        let dir = temp_dir("share");
        let tmp = dir.join(".x.vh-tmp");
        let file = create_unshared(&tmp).unwrap();
        for read in [true, false] {
            let err = fs::OpenOptions::new()
                .read(read)
                .write(!read)
                .open(&tmp)
                .unwrap_err();
            assert_eq!(
                err.raw_os_error(),
                Some(ERROR_SHARING_VIOLATION),
                "read={read}"
            );
        }
        // Making it owner-only still works while it is held.
        crate::owner_only::restrict(&tmp, crate::owner_only::Protect::File).unwrap();
        drop(file);
        let _ = crate::fs_retry::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    mod modes {
        use super::*;
        use std::os::unix::fs::PermissionsExt;

        fn mode(path: &Path) -> u32 {
            fs::metadata(path).unwrap().permissions().mode() & 0o777
        }

        #[test]
        fn keeps_an_existing_owner_only_mode() {
            let dir = temp_dir("keep600");
            let path = dir.join("claude.json");
            fs::write(&path, "old").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            write_atomic(&path, b"new", None).unwrap();
            assert_eq!(mode(&path), 0o600);
            let _ = crate::fs_retry::remove_dir_all(&dir);
        }

        #[test]
        fn keeps_an_existing_wider_mode_rather_than_imposing_the_default() {
            let dir = temp_dir("keep664");
            let path = dir.join("settings.json");
            fs::write(&path, "old").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o664)).unwrap();
            write_atomic(&path, b"new", Some(0o600)).unwrap();
            assert_eq!(mode(&path), 0o664);
            let _ = crate::fs_retry::remove_dir_all(&dir);
        }

        #[test]
        fn new_file_gets_the_requested_mode_regardless_of_umask() {
            let dir = temp_dir("new600");
            let path = dir.join("claude.json");
            write_atomic(&path, b"{}", Some(0o600)).unwrap();
            assert_eq!(mode(&path), 0o600);
            let _ = crate::fs_retry::remove_dir_all(&dir);
        }

        #[test]
        fn replaces_a_symlink_rather_than_following_it() {
            let dir = temp_dir("symlink");
            let real = dir.join("real.json");
            fs::write(&real, "real").unwrap();
            let link = dir.join("claude.json");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            write_atomic(&link, b"new", Some(0o600)).unwrap();
            assert!(!fs::symlink_metadata(&link).unwrap().is_symlink());
            assert_eq!(fs::read(&real).unwrap(), b"real");
            let _ = crate::fs_retry::remove_dir_all(&dir);
        }
    }
}
