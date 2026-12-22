//! Owner-only files and folders.
//!
//! Unix: mode 0700 for a folder and 0600 for a file.
//!
//! Windows: an explicit, protected (nothing inherited from the parent)
//! access list granting full control to the current user, SYSTEM
//! (`S-1-5-18`) and Administrators (`S-1-5-32-544`), nothing else. It never
//! relies on the profile folder's defaults. The owner is left as it is.

#[cfg(unix)]
use std::io;
#[cfg(unix)]
use std::path::Path;

/// What [`restrict`] is applied to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protect {
    /// A folder: on Windows its entries are inherited by every file and
    /// folder in it, existing and new.
    Dir,
    /// A single file.
    File,
}

/// Unix: chmod 0700 (Dir) / 0600 (File), as today.
/// Windows: replace the DACL with a protected one granting full control to the
/// current user, SYSTEM (S-1-5-18) and Administrators (S-1-5-32-544); for Dir the
/// entries are object- and container-inherit, so existing and new children get them.
#[cfg(unix)]
pub fn restrict(path: &Path, what: Protect) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = match what {
        Protect::Dir => 0o700,
        Protect::File => 0o600,
    };
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

/// Unix: mode & 0o077 != 0. Windows: an allow entry grants read or write data
/// (or generic read, write or all), or the right to change the access list or
/// the owner (with which an account can grant itself read), to any SID other
/// than those three.
#[cfg(unix)]
pub fn readable_by_others(path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::PermissionsExt;
    Ok(std::fs::metadata(path)?.permissions().mode() & 0o077 != 0)
}

#[cfg(windows)]
pub use windows_impl::{readable_by_others, restrict};

#[cfg(windows)]
pub(crate) use windows_impl::is_owner_only;

#[cfg(all(windows, test))]
pub(crate) use windows_impl::{raw_dacl, read_dacl, set_dacl_from_sddl};

#[cfg(windows)]
mod windows_impl {
    use super::Protect;
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr;
    use windows_sys::Win32::Foundation::{LocalFree, GENERIC_ALL, GENERIC_READ, GENERIC_WRITE};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        GetNamedSecurityInfoW, SetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        GetAce, GetSecurityDescriptorControl, GetSecurityDescriptorDacl, ACCESS_ALLOWED_ACE,
        ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, INHERIT_ONLY_ACE,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        GetFullPathNameW, FILE_APPEND_DATA, FILE_READ_DATA, FILE_WRITE_DATA, WRITE_DAC, WRITE_OWNER,
    };

    /// SYSTEM.
    const SYSTEM_SID: &str = "S-1-5-18";
    /// BUILTIN\Administrators.
    const ADMINS_SID: &str = "S-1-5-32-544";

    // Allow ACE types (winnt.h). Only 0 and 9 carry the SID right after the
    // mask; the object and compound forms put other fields first.
    const ACCESS_ALLOWED_ACE_TYPE: u8 = 0x0;
    const ACCESS_ALLOWED_COMPOUND_ACE_TYPE: u8 = 0x4;
    const ACCESS_ALLOWED_OBJECT_ACE_TYPE: u8 = 0x5;
    const ACCESS_ALLOWED_CALLBACK_ACE_TYPE: u8 = 0x9;
    const ACCESS_ALLOWED_CALLBACK_OBJECT_ACE_TYPE: u8 = 0xB;

    /// Rights that let someone read or change a file's content, directly or
    /// by first changing its access list or taking ownership.
    const EXPOSING_RIGHTS: u32 = FILE_READ_DATA
        | FILE_WRITE_DATA
        | FILE_APPEND_DATA
        | GENERIC_READ
        | GENERIC_WRITE
        | GENERIC_ALL
        | WRITE_DAC
        | WRITE_OWNER;

    /// Memory returned by a Win32 call that must be released with `LocalFree`.
    struct LocalAlloc(*mut c_void);

    impl Drop for LocalAlloc {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: the pointer came from a Win32 call documented to
                // allocate with LocalAlloc, and is freed exactly once, here.
                unsafe { LocalFree(self.0) };
            }
        }
    }

    /// `path` made absolute and `\\?\`-prefixed (so long paths work), NUL-terminated.
    fn long_path(path: &Path) -> io::Result<Vec<u16>> {
        let units = full_path(path)?;
        let bs = u16::from(b'\\');
        let q = u16::from(b'?');
        let mut out: Vec<u16> = Vec::with_capacity(units.len() + 8);
        if units.starts_with(&[bs, bs, q, bs]) || units.starts_with(&[bs, bs, u16::from(b'.'), bs])
        {
            out.extend_from_slice(&units);
        } else if units.starts_with(&[bs, bs]) {
            out.extend(r"\\?\UNC\".encode_utf16());
            out.extend_from_slice(&units[2..]);
        } else {
            out.extend(r"\\?\".encode_utf16());
            out.extend_from_slice(&units);
        }
        out.push(0);
        Ok(out)
    }

    /// `GetFullPathNameW`: absolute, `.`/`..` resolved, `/` turned into `\`
    /// (a `\\?\` path is taken literally, so it must be normalized first).
    /// No terminator.
    fn full_path(path: &Path) -> io::Result<Vec<u16>> {
        let input: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        if input.len() == 1 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty path"));
        }
        let mut buf: Vec<u16> = vec![0; 260];
        loop {
            // SAFETY: `input` is NUL-terminated; `buf` holds `buf.len()`
            // writable u16s; the file-part out pointer may be null.
            let n = unsafe {
                GetFullPathNameW(
                    input.as_ptr(),
                    buf.len() as u32,
                    buf.as_mut_ptr(),
                    ptr::null_mut(),
                )
            } as usize;
            if n == 0 {
                return Err(io::Error::last_os_error());
            }
            if n < buf.len() {
                // Success: `n` excludes the terminator.
                buf.truncate(n);
                return Ok(buf);
            }
            // Too small: `n` is the size needed, terminator included.
            buf.resize(n, 0);
        }
    }

    fn wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// The SDDL [`restrict`] applies.
    fn owner_only_sddl(user_sid: &str, what: Protect) -> String {
        let inherit = match what {
            Protect::Dir => "OICI",
            Protect::File => "",
        };
        format!("D:P(A;{inherit};FA;;;{user_sid})(A;{inherit};FA;;;SY)(A;{inherit};FA;;;BA)")
    }

    pub fn restrict(path: &Path, what: Protect) -> io::Result<()> {
        let sid = scenery_ipc::windows_security::current_user_sid_string()?;
        set_dacl_from_sddl(path, &owner_only_sddl(&sid, what))
    }

    /// Replace `path`'s DACL with the (protected) DACL of an SDDL string that
    /// has only a `D:` part. Owner, group and SACL are untouched.
    pub(crate) fn set_dacl_from_sddl(path: &Path, sddl: &str) -> io::Result<()> {
        let text = wide_nul(sddl);
        let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: `text` is NUL-terminated and outlives the call; `descriptor`
        // receives a LocalAlloc'd self-relative descriptor; size out is unused.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let _descriptor = LocalAlloc(descriptor);

        let mut present = 0;
        let mut defaulted = 0;
        let mut dacl: *mut ACL = ptr::null_mut();
        // SAFETY: `descriptor` is a valid descriptor alive until `_descriptor`
        // drops; `dacl` points into it.
        if unsafe { GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        if present == 0 || dacl.is_null() {
            return Err(io::Error::other("the access list to apply is empty"));
        }

        let name = long_path(path)?;
        // SAFETY: `name` is a NUL-terminated wide path; `dacl` is valid while
        // `_descriptor` lives; the other pointers are null (left unchanged).
        let rc = unsafe {
            SetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                dacl,
                ptr::null(),
            )
        };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        Ok(())
    }

    /// One access-list entry as read back.
    #[derive(Debug, Clone)]
    pub(crate) struct Ace {
        /// `true` for an allow entry.
        pub allow: bool,
        /// The SID in string form; `None` for an entry whose SID is not at
        /// the usual place (object and compound entries).
        pub sid: Option<String>,
        pub mask: u32,
        pub flags: u8,
    }

    /// `path`'s security descriptor (DACL part only), its control bits and a
    /// pointer to its DACL (null for a NULL DACL). The pointer is valid while
    /// the returned guard lives.
    fn get_dacl(path: &Path) -> io::Result<(LocalAlloc, u16, *mut ACL)> {
        let name = long_path(path)?;
        let mut dacl: *mut ACL = ptr::null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: `name` is NUL-terminated; the out pointers are valid;
        // `descriptor` is LocalAlloc'd and `dacl` points into it.
        let rc = unsafe {
            GetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut dacl,
                ptr::null_mut(),
                &mut descriptor,
            )
        };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        let guard = LocalAlloc(descriptor);

        let mut control: u16 = 0;
        let mut revision: u32 = 0;
        // SAFETY: `descriptor` is valid until `guard` drops.
        if unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((guard, control, dacl))
    }

    /// The DACL's control bits and raw bytes, for comparing two reads.
    #[cfg(test)]
    pub(crate) fn raw_dacl(path: &Path) -> io::Result<(u16, Vec<u8>)> {
        let (_descriptor, control, dacl) = get_dacl(path)?;
        if dacl.is_null() {
            return Ok((control, Vec::new()));
        }
        // SAFETY: `dacl` points at a valid ACL of `AclSize` bytes inside the
        // descriptor, alive until `_descriptor` drops.
        let bytes = unsafe {
            std::slice::from_raw_parts(dacl as *const u8, usize::from((*dacl).AclSize)).to_vec()
        };
        Ok((control, bytes))
    }

    /// `path`'s DACL: whether it is protected, and its entries. `None`
    /// entries means a NULL DACL (everyone has full access).
    pub(crate) fn read_dacl(path: &Path) -> io::Result<(bool, Option<Vec<Ace>>)> {
        let (_descriptor, control, dacl) = get_dacl(path)?;
        let protected = control & SE_DACL_PROTECTED != 0;
        if dacl.is_null() {
            return Ok((protected, None));
        }

        // SAFETY: `dacl` points at a valid ACL inside the descriptor.
        let count = unsafe { (*dacl).AceCount };
        let mut aces = Vec::with_capacity(count as usize);
        for i in 0..u32::from(count) {
            let mut raw: *mut c_void = ptr::null_mut();
            // SAFETY: `i` is below the ACL's entry count; `raw` receives a
            // pointer into the ACL.
            if unsafe { GetAce(dacl, i, &mut raw) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: every ACE starts with an ACE_HEADER.
            let header = unsafe { *(raw as *const ACE_HEADER) };
            let allow = matches!(
                header.AceType,
                ACCESS_ALLOWED_ACE_TYPE
                    | ACCESS_ALLOWED_COMPOUND_ACE_TYPE
                    | ACCESS_ALLOWED_OBJECT_ACE_TYPE
                    | ACCESS_ALLOWED_CALLBACK_ACE_TYPE
                    | ACCESS_ALLOWED_CALLBACK_OBJECT_ACE_TYPE
            );
            // Allow and deny entries alike put the mask right after the
            // header (ACCESS_ALLOWED_ACE and ACCESS_DENIED_ACE share a layout).
            // SAFETY: the ACE is at least header + mask long for every type.
            let ace = unsafe { &*(raw as *const ACCESS_ALLOWED_ACE) };
            let sid = match header.AceType {
                // Allow, deny, callback allow, callback deny: SID at SidStart.
                0x0 | 0x1 | 0x9 | 0xA => {
                    let sid_ptr = &ace.SidStart as *const u32 as PSID;
                    Some(sid_to_string(sid_ptr)?)
                }
                _ => None,
            };
            aces.push(Ace {
                allow,
                sid,
                mask: ace.Mask,
                flags: header.AceFlags,
            });
        }
        Ok((protected, Some(aces)))
    }

    pub fn readable_by_others(path: &Path) -> io::Result<bool> {
        let (_, aces) = read_dacl(path)?;
        others_can_reach(aces.as_deref())
    }

    /// Whether `path` is owner-only the way [`restrict`] leaves it: a
    /// protected access list (nothing inherited from the folder) that gives
    /// no one but the user, SYSTEM and Administrators any exposing right.
    /// The Windows counterpart of "mode has no group or other bits".
    pub(crate) fn is_owner_only(path: &Path) -> io::Result<bool> {
        let (protected, aces) = read_dacl(path)?;
        Ok(protected && !others_can_reach(aces.as_deref())?)
    }

    /// `aces` is `None` for a NULL DACL, which grants everyone everything.
    fn others_can_reach(aces: Option<&[Ace]>) -> io::Result<bool> {
        let Some(aces) = aces else {
            return Ok(true);
        };
        let me = scenery_ipc::windows_security::current_user_sid_string()?;
        Ok(aces.iter().any(|ace| {
            ace.allow
                && u32::from(ace.flags) & INHERIT_ONLY_ACE == 0
                && ace.mask & EXPOSING_RIGHTS != 0
                && match &ace.sid {
                    Some(sid) => sid != &me && sid != SYSTEM_SID && sid != ADMINS_SID,
                    // An entry whose SID cannot be read counts as someone else.
                    None => true,
                }
        }))
    }

    /// A string SID (`S-1-5-21-...`) of the SID at `sid`.
    fn sid_to_string(sid: PSID) -> io::Result<String> {
        let mut text: *mut u16 = ptr::null_mut();
        // SAFETY: `sid` points at a valid SID for the duration of the call;
        // `text` receives a LocalAlloc'd string.
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let _guard = LocalAlloc(text as *mut c_void);
        let mut len = 0;
        // SAFETY: `text` is NUL-terminated; we stop at the terminator.
        while unsafe { *text.add(len) } != 0 {
            len += 1;
        }
        // SAFETY: the `len` u16s at `text` were just scanned and are alive
        // until `_guard` drops at the end of this function.
        let units = unsafe { std::slice::from_raw_parts(text, len) };
        String::from_utf16(units).map_err(|_| io::Error::other("a SID string was not valid UTF-16"))
    }
}

#[cfg(test)]
#[path = "owner_only_tests.rs"]
mod owner_only_tests;
