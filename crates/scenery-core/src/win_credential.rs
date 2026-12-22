//! Generic credentials in Windows Credential Manager, kept on this machine.
//!
//! Called directly (not through `keyring`) so the persistence is
//! `CRED_PERSIST_LOCAL_MACHINE`: a sign-in is bound to one device and must
//! never roam to the user's other machines with a roaming profile (keyring
//! hard-codes `CRED_PERSIST_ENTERPRISE`). A credential an earlier build wrote
//! with enterprise persistence reads the same and is rewritten as local on
//! the next save (`CredWriteW` replaces it, persistence included).
//!
//! The error type and the size check build on every platform, so the token
//! store's mapping of them is unit-tested everywhere; the calls are Windows
//! only.

/// The largest secret a generic credential holds
/// (`CRED_MAX_CREDENTIAL_BLOB_SIZE`).
pub const MAX_SECRET_BYTES: usize = 2560;

/// ERROR_NOT_FOUND: no credential has that target.
pub const ERROR_NOT_FOUND: u32 = 1168;

/// ERROR_NO_SUCH_LOGON_SESSION: this logon has no Credential Manager (an
/// SSH session 0, a service with no profile loaded).
pub const ERROR_NO_SUCH_LOGON_SESSION: u32 = 1312;

/// Why a Credential Manager call failed. Never carries the secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredError {
    /// The secret is over [`MAX_SECRET_BYTES`]; nothing was written.
    TooLarge,
    /// The call failed with this Windows error code.
    Os(u32),
}

impl std::fmt::Display for CredError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CredError::TooLarge => write!(
                f,
                "the secret is over Credential Manager's {MAX_SECRET_BYTES}-byte limit"
            ),
            CredError::Os(code) => write!(f, "Windows error {code}"),
        }
    }
}

impl std::error::Error for CredError {}

/// The size check made before any write.
pub fn check_size(secret: &[u8]) -> Result<(), CredError> {
    if secret.len() > MAX_SECRET_BYTES {
        Err(CredError::TooLarge)
    } else {
        Ok(())
    }
}

#[cfg(windows)]
mod imp {
    use super::{check_size, CredError, ERROR_NOT_FOUND};
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Security::Credentials::{
        CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
        CRED_TYPE_GENERIC,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn last_error() -> CredError {
        // SAFETY: GetLastError takes no arguments and only reads this
        // thread's last-error value.
        CredError::Os(unsafe { GetLastError() })
    }

    /// Frees a credential `CredReadW` allocated, wiping its secret first.
    struct ReadCredential(*mut CREDENTIALW);

    impl ReadCredential {
        fn get(&self) -> &CREDENTIALW {
            // SAFETY: the pointer came from a successful CredReadW and stays
            // valid until `drop` frees it.
            unsafe { &*self.0 }
        }
    }

    impl Drop for ReadCredential {
        fn drop(&mut self) {
            // SAFETY: as in `get`. The blob is `CredentialBlobSize` bytes
            // inside the same allocation, writable; it is wiped with volatile
            // writes before CredFree releases the block.
            unsafe {
                let cred = &*self.0;
                if !cred.CredentialBlob.is_null() {
                    for i in 0..cred.CredentialBlobSize as usize {
                        std::ptr::write_volatile(cred.CredentialBlob.add(i), 0);
                    }
                }
                CredFree(self.0 as *const core::ffi::c_void);
            }
        }
    }

    fn read_raw(target: &str) -> Result<Option<ReadCredential>, CredError> {
        let target = wide(target);
        let mut out: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: `target` is a NUL-terminated UTF-16 string that outlives
        // the call; `out` is a valid out pointer. On success CredReadW
        // allocates the credential, owned from here by `ReadCredential`.
        let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut out) };
        if ok == 0 {
            return match last_error() {
                CredError::Os(ERROR_NOT_FOUND) => Ok(None),
                e => Err(e),
            };
        }
        // A success with no credential would make `ReadCredential` deref
        // null; read it as "not found" (no secret is involved).
        if out.is_null() {
            return Ok(None);
        }
        Ok(Some(ReadCredential(out)))
    }

    /// Write (or replace) the generic credential `target`, persisted on
    /// this machine only.
    pub fn write(target: &str, user: &str, secret: &[u8]) -> Result<(), CredError> {
        check_size(secret)?;
        let mut target_w = wide(target);
        let mut user_w = wide(user);
        let cred = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: target_w.as_mut_ptr(),
            UserName: user_w.as_mut_ptr(),
            CredentialBlobSize: secret.len() as u32,
            // CredWriteW only reads the blob; the pointer is `*mut` in the
            // struct's declaration.
            CredentialBlob: secret.as_ptr() as *mut u8,
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..Default::default()
        };
        // SAFETY: every pointer in `cred` points into a buffer that outlives
        // the call (`target_w`, `user_w`, `secret`); the strings are
        // NUL-terminated; CredWriteW copies what it keeps.
        let ok = unsafe { CredWriteW(&cred, 0) };
        if ok == 0 {
            return Err(last_error());
        }
        Ok(())
    }

    /// The secret of `target`, `None` when there is no such credential.
    pub fn read(target: &str) -> Result<Option<Vec<u8>>, CredError> {
        let Some(cred) = read_raw(target)? else {
            return Ok(None);
        };
        let c = cred.get();
        if c.CredentialBlob.is_null() || c.CredentialBlobSize == 0 {
            return Ok(Some(Vec::new()));
        }
        // SAFETY: CredReadW returned `CredentialBlobSize` readable bytes at
        // `CredentialBlob`, valid until `cred` drops (after this copy).
        let bytes =
            unsafe { std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize) };
        Ok(Some(bytes.to_vec()))
    }

    /// The `Persist` value of `target`, `None` when there is no such
    /// credential.
    pub fn persistence(target: &str) -> Result<Option<u32>, CredError> {
        Ok(read_raw(target)?.map(|c| c.get().Persist))
    }

    /// Delete `target`. No such credential counts as deleted.
    pub fn delete(target: &str) -> Result<(), CredError> {
        let target = wide(target);
        // SAFETY: `target` is a NUL-terminated UTF-16 string that outlives
        // the call.
        let ok = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
        if ok == 0 {
            return match last_error() {
                CredError::Os(ERROR_NOT_FOUND) => Ok(()),
                e => Err(e),
            };
        }
        Ok(())
    }
}

#[cfg(windows)]
pub use imp::{delete, persistence, read, write};

/// `CRED_PERSIST_LOCAL_MACHINE`.
pub const PERSIST_LOCAL_MACHINE: u32 = 2;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_size_check_allows_exactly_the_limit() {
        assert_eq!(check_size(&[0u8; MAX_SECRET_BYTES]), Ok(()));
        assert_eq!(
            check_size(&[0u8; MAX_SECRET_BYTES + 1]),
            Err(CredError::TooLarge)
        );
    }

    #[cfg(windows)]
    #[test]
    fn constants_match_the_windows_headers() {
        use windows_sys::Win32::Security::Credentials as c;
        assert_eq!(MAX_SECRET_BYTES as u32, c::CRED_MAX_CREDENTIAL_BLOB_SIZE);
        assert_eq!(PERSIST_LOCAL_MACHINE, c::CRED_PERSIST_LOCAL_MACHINE);
        assert_eq!(
            ERROR_NOT_FOUND,
            windows_sys::Win32::Foundation::ERROR_NOT_FOUND
        );
        assert_eq!(
            ERROR_NO_SUCH_LOGON_SESSION,
            windows_sys::Win32::Foundation::ERROR_NO_SUCH_LOGON_SESSION
        );
    }
}
