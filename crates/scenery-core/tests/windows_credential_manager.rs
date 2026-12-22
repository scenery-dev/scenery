//! The real Windows Credential Manager. Every credential these tests touch
//! has a target name starting `Scenery-test-`, unique per test, and is
//! deleted when the test ends, also when an assertion fails. The sign-in
//! code is the real one; only the target name is swapped in
//! (`credential_manager_with_target`).
//!
//! A session with no Credential Manager (`CredWriteW` failing with
//! ERROR_NO_SUCH_LOGON_SESSION, 1312) skips each test with a printed
//! reason; any other failure fails it. Debug builds only: the target-name
//! seam is compiled out of release builds.
#![cfg(all(windows, debug_assertions))]

use camino::Utf8PathBuf;
use scenery_core::auth::{
    clear_tokens, credential_manager_with_target, load_tokens, save_tokens, set_test_keychain,
};
use scenery_core::state::AppState;
use scenery_core::win_credential::{self, CredError, ERROR_NO_SUCH_LOGON_SESSION};

/// A `Scenery-test-<random>` credential registered as the keychain for
/// `url`; dropping it unregisters it and deletes the credential.
struct TestCredential {
    target: String,
    url: String,
}

impl TestCredential {
    /// `None` (with the reason printed) when this logon has no Credential
    /// Manager.
    fn new(url: &str) -> Option<Self> {
        let target = format!("Scenery-test-{}", uuid::Uuid::new_v4().simple());
        let cred = TestCredential {
            target,
            url: url.to_string(),
        };
        match win_credential::write(&cred.target, "scenery-test", b"probe") {
            Ok(()) => {}
            Err(CredError::Os(ERROR_NO_SUCH_LOGON_SESSION)) => {
                eprintln!(
                    "skipped: Credential Manager is not usable in this logon session \
                     (CredWriteW failed with ERROR_NO_SUCH_LOGON_SESSION, 1312)"
                );
                return None;
            }
            Err(e) => panic!("Credential Manager probe write failed: {e}"),
        }
        win_credential::delete(&cred.target).expect("delete the probe");
        set_test_keychain(url, Some(credential_manager_with_target(&cred.target)));
        Some(cred)
    }

    fn put(&self, bytes: &[u8]) {
        win_credential::write(&self.target, "scenery-test", bytes).expect("CredWriteW");
    }

    /// The credential's bytes, `None` when there is none.
    fn stored(&self) -> Option<Vec<u8>> {
        win_credential::read(&self.target).expect("CredReadW")
    }

    fn persistence(&self) -> Option<u32> {
        win_credential::persistence(&self.target).expect("CredReadW")
    }
}

impl Drop for TestCredential {
    fn drop(&mut self) {
        set_test_keychain(&self.url, None);
        let _ = win_credential::delete(&self.target);
    }
}

fn temp_root() -> (tempfile::TempDir, Utf8PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).expect("utf8 temp path");
    (dir, path)
}

/// Whether `<root>/secrets/` holds a token file.
fn secret_file_holds_tokens(root: &Utf8PathBuf) -> bool {
    let dir = scenery_core::secret_file::secrets_dir(root.as_std_path());
    match std::fs::read_dir(&dir) {
        Ok(entries) => entries
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("token-")),
        Err(_) => false,
    }
}

/// The probe the build box report rests on: CredWriteW, CredReadW and
/// CredDeleteW work for this logon, and the credential is local.
#[test]
fn credential_manager_write_read_delete_probe() {
    let Some(cred) = TestCredential::new("https://cm-probe.scenery.invalid") else {
        return;
    };
    cred.put(b"probe-value");
    assert_eq!(cred.stored().as_deref(), Some(&b"probe-value"[..]));
    assert_eq!(
        cred.persistence(),
        Some(win_credential::PERSIST_LOCAL_MACHINE),
        "kept on this machine, never roaming"
    );
    win_credential::delete(&cred.target).expect("CredDeleteW");
    assert!(cred.stored().is_none());
    win_credential::delete(&cred.target).expect("deleting nothing is fine");
}

#[test]
fn credential_manager_round_trips_a_2000_byte_sign_in() {
    let url = "https://cm-test.scenery.invalid";
    let Some(cred) = TestCredential::new(url) else {
        return;
    };
    let (_dir, root) = temp_root();
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    let access = "a".repeat(1200);
    let refresh = "r".repeat(700);

    save_tokens(&state, url, &access, &refresh).unwrap();

    assert!(
        !secret_file_holds_tokens(&root),
        "must be in Credential Manager, not the file"
    );
    let stored = cred.stored().expect("the sign-in is in Credential Manager");
    assert!(stored.len() > 1900 && stored.len() <= 2560, "UTF-8 bytes");
    assert_eq!(
        cred.persistence(),
        Some(win_credential::PERSIST_LOCAL_MACHINE),
        "the sign-in stays on this machine"
    );
    assert_eq!(
        load_tokens(&state, url).unwrap().unwrap().access_token,
        access
    );
    clear_tokens(&state, url).unwrap();
    assert!(load_tokens(&state, url).unwrap().is_none());
    assert!(cred.stored().is_none(), "sign-out deletes the credential");
}

/// Over the 2560-byte blob limit the sign-in goes to the owner-only file,
/// the older Credential Manager copy is removed, it reads back, and
/// sign-out removes the file.
#[test]
fn a_sign_in_too_large_for_credential_manager_goes_to_the_owner_only_file() {
    let url = "https://cm-large.scenery.invalid";
    let Some(cred) = TestCredential::new(url) else {
        return;
    };
    let (_dir, root) = temp_root();
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    save_tokens(&state, url, "small-access", "small-refresh").unwrap();
    assert!(cred.stored().is_some());

    let access = "A".repeat(2000);
    let refresh = "R".repeat(1000);
    save_tokens(&state, url, &access, &refresh).unwrap();

    assert!(secret_file_holds_tokens(&root), "too large: in the file");
    assert!(cred.stored().is_none(), "the older copy is removed");
    let dir = scenery_core::secret_file::secrets_dir(root.as_std_path());
    let file = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .find(|e| e.file_name().to_string_lossy().starts_with("token-"))
        .unwrap()
        .path();
    assert!(
        !scenery_core::owner_only::readable_by_others(&file).unwrap(),
        "the file is owner-only"
    );
    let loaded = load_tokens(&state, url).unwrap().unwrap();
    assert_eq!(loaded.access_token, access);
    assert_eq!(loaded.refresh_token, refresh);

    clear_tokens(&state, url).unwrap();
    assert!(!secret_file_holds_tokens(&root));
    assert!(load_tokens(&state, url).unwrap().is_none());
}

/// A copy in each place: the newer (the file) is read, and sign-out
/// removes both.
#[test]
fn sign_out_removes_the_sign_in_from_both_places() {
    let url = "https://cm-both.scenery.invalid";
    let Some(cred) = TestCredential::new(url) else {
        return;
    };
    let (_dir, root) = temp_root();
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    // Over Credential Manager's 2560-byte limit, so it goes to the file.
    let access = "B".repeat(2000);
    let refresh = "b".repeat(1000);
    save_tokens(&state, url, &access, &refresh).unwrap();
    assert!(secret_file_holds_tokens(&root));
    // An older copy in Credential Manager (saved_at 1).
    cred.put(br#"{"access_token":"old","refresh_token":"old-r","saved_at":1}"#);

    assert_eq!(
        load_tokens(&state, url).unwrap().unwrap().access_token,
        access
    );

    clear_tokens(&state, url).unwrap();
    assert!(!secret_file_holds_tokens(&root));
    assert!(cred.stored().is_none());
    assert!(load_tokens(&state, url).unwrap().is_none());
}

/// A Credential Manager value that is not UTF-8 reads as no sign-in.
#[test]
fn a_non_utf8_credential_reads_as_not_signed_in() {
    let url = "https://cm-bytes.scenery.invalid";
    let Some(cred) = TestCredential::new(url) else {
        return;
    };
    let (_dir, root) = temp_root();
    let state = AppState::bootstrap_in(root.clone()).unwrap();
    save_tokens(&state, url, "acc", "ref").unwrap();
    cred.put(&[0xff, 0xfe, 0x00, 0x80]);

    assert!(load_tokens(&state, url).unwrap().is_none());
}
