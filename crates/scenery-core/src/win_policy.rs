//! The server address IT set for Windows machines.
//!
//! IT sets it by Group Policy or Intune (`HKLM\Software\Policies\Scenery`,
//! value `RegistryURL`) or the installer records it per user
//! (`HKCU\Software\Scenery`, value `RegistryURL`). The policy value wins.

/// Policy key under `HKEY_LOCAL_MACHINE`.
pub const POLICY_KEY: &str = r"Software\Policies\Scenery";
/// Per-user install key under `HKEY_CURRENT_USER`.
pub const INSTALL_KEY: &str = r"Software\Scenery";
/// The value holding the server address in both keys.
pub const VALUE_NAME: &str = "RegistryURL";

/// The server to use: `policy` when it is a valid `http`/`https` URL, else
/// `install` when it is one, else `None`. Surrounding whitespace and trailing
/// slashes are trimmed.
pub fn resolve(policy: Option<String>, install: Option<String>) -> Option<String> {
    policy
        .as_deref()
        .and_then(clean)
        .or_else(|| install.as_deref().and_then(clean))
}

fn clean(raw: &str) -> Option<String> {
    let value = raw.trim().trim_end_matches('/');
    let url = url::Url::parse(value).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return None;
    }
    Some(value.to_string())
}

/// The IT-set server on Windows (policy, then per-user install value).
#[cfg(windows)]
pub fn registry_url() -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    resolve(
        read_string(HKEY_LOCAL_MACHINE, POLICY_KEY, VALUE_NAME),
        read_string(HKEY_CURRENT_USER, INSTALL_KEY, VALUE_NAME),
    )
}

/// Always `None` off Windows.
#[cfg(not(windows))]
pub fn registry_url() -> Option<String> {
    None
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A `REG_SZ` value, or `None` when the key or value is missing, the value
/// is not a string, or it cannot be read.
#[cfg(windows)]
fn read_string(
    root: windows_sys::Win32::System::Registry::HKEY,
    subkey: &str,
    value: &str,
) -> Option<String> {
    use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_SZ};

    let subkey = wide(subkey);
    let value = wide(value);
    let mut size: u32 = 0;
    // SAFETY: valid NUL-terminated strings; a null data pointer asks for the size.
    let rc = unsafe {
        RegGetValueW(
            root,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if rc != ERROR_SUCCESS {
        return None;
    }
    // The value can grow between the two calls; retry a few times.
    for _ in 0..4 {
        let mut buf: Vec<u16> = vec![0; (size as usize).div_ceil(2).max(1)];
        let mut len = (buf.len() * 2) as u32;
        // SAFETY: `buf` holds `len` bytes.
        let rc = unsafe {
            RegGetValueW(
                root,
                subkey.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut len,
            )
        };
        if rc == ERROR_MORE_DATA {
            size = len;
            continue;
        }
        if rc != ERROR_SUCCESS {
            return None;
        }
        buf.truncate((len as usize) / 2);
        while buf.last() == Some(&0) {
            buf.pop();
        }
        return String::from_utf16(&buf).ok();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_wins_over_install() {
        assert_eq!(
            resolve(
                Some("https://a.example".into()),
                Some("https://b.example".into())
            )
            .as_deref(),
            Some("https://a.example")
        );
    }

    #[test]
    fn invalid_policy_falls_back_to_install() {
        assert_eq!(
            resolve(Some("not a url".into()), Some("https://b.example".into())).as_deref(),
            Some("https://b.example")
        );
    }

    #[test]
    fn neither_is_none() {
        assert_eq!(resolve(None, None), None);
    }

    #[test]
    fn trailing_whitespace_and_slash_are_trimmed() {
        assert_eq!(
            resolve(None, Some(" https://b.example/ \r\n".into())).as_deref(),
            Some("https://b.example")
        );
    }

    #[test]
    fn non_http_schemes_are_skipped() {
        assert_eq!(resolve(Some("file:///etc/passwd".into()), None), None);
    }

    /// Writes only under `HKCU\Software\SceneryTest-<pid>` and deletes it.
    #[cfg(windows)]
    #[test]
    fn reads_a_value_written_under_hkcu() {
        use windows_sys::Win32::Foundation::ERROR_SUCCESS;
        use windows_sys::Win32::System::Registry::{
            RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
            KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
        };

        struct DeleteKey(Vec<u16>);
        impl Drop for DeleteKey {
            fn drop(&mut self) {
                // SAFETY: NUL-terminated key name under HKCU.
                unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, self.0.as_ptr()) };
            }
        }

        let subkey = format!(r"Software\SceneryTest-{}", std::process::id());
        let _guard = DeleteKey(wide(&subkey));
        let mut key: HKEY = std::ptr::null_mut();
        let name = wide(&subkey);
        // SAFETY: valid pointers; `key` receives the opened handle.
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                name.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                std::ptr::null(),
                &mut key,
                std::ptr::null_mut(),
            )
        };
        assert_eq!(rc, ERROR_SUCCESS);
        let value = wide(VALUE_NAME);
        let data = wide("https://t.example");
        // SAFETY: `data` is a NUL-terminated UTF-16 string of the given byte length.
        let rc = unsafe {
            RegSetValueExW(
                key,
                value.as_ptr(),
                0,
                REG_SZ,
                data.as_ptr().cast(),
                (data.len() * 2) as u32,
            )
        };
        // SAFETY: `key` was opened above.
        unsafe { RegCloseKey(key) };
        assert_eq!(rc, ERROR_SUCCESS);

        assert_eq!(
            read_string(HKEY_CURRENT_USER, &subkey, VALUE_NAME).as_deref(),
            Some("https://t.example")
        );
        assert_eq!(read_string(HKEY_CURRENT_USER, &subkey, "Missing"), None);
        assert_eq!(
            read_string(HKEY_CURRENT_USER, r"Software\SceneryTest-none", VALUE_NAME),
            None
        );
    }
}
