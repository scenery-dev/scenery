use super::*;
use std::path::Path;

#[cfg(unix)]
mod unix {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn mode(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn dir_is_0700_and_file_is_0600() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("f");
        std::fs::write(&f, "x").unwrap();
        std::fs::set_permissions(t.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(readable_by_others(&f).unwrap());

        restrict(t.path(), Protect::Dir).unwrap();
        restrict(&f, Protect::File).unwrap();

        assert_eq!(mode(t.path()), 0o700);
        assert_eq!(mode(&f), 0o600);
        assert!(!readable_by_others(t.path()).unwrap());
        assert!(!readable_by_others(&f).unwrap());
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::collections::BTreeSet;

    const USERS: &str = "S-1-5-32-545";

    fn user_sid() -> String {
        scenery_ipc::windows_security::current_user_sid_string().unwrap()
    }

    /// (protected, [(sid, mask, flags)]) of `path`'s DACL.
    fn dacl_of(path: &Path) -> (bool, Vec<(String, u32, u8)>) {
        let (protected, aces) = read_dacl(path).unwrap();
        let aces = aces
            .expect("a NULL DACL")
            .into_iter()
            .map(|a| {
                assert!(a.allow, "unexpected deny entry {a:?}");
                (a.sid.expect("entry without a SID"), a.mask, a.flags)
            })
            .collect();
        (protected, aces)
    }

    fn sids(aces: &[(String, u32, u8)]) -> BTreeSet<String> {
        aces.iter().map(|a| a.0.clone()).collect()
    }

    fn three() -> BTreeSet<String> {
        BTreeSet::from([user_sid(), "S-1-5-18".into(), "S-1-5-32-544".into()])
    }

    #[test]
    fn dir_gets_exactly_user_system_admins_protected() {
        let t = tempfile::tempdir().unwrap();
        restrict(t.path(), Protect::Dir).unwrap();
        let (protected, aces) = dacl_of(t.path());
        assert!(protected);
        assert_eq!(sids(&aces), three());
        // Full control, object- and container-inherit, not inherited itself.
        for (sid, mask, flags) in &aces {
            assert_eq!(*mask, 0x001F_01FF, "{sid}");
            assert_eq!(*flags, 0x3, "{sid}");
        }
    }

    #[test]
    fn file_gets_exactly_user_system_admins_protected() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("f");
        std::fs::write(&f, "x").unwrap();
        restrict(&f, Protect::File).unwrap();
        let (protected, aces) = dacl_of(&f);
        assert!(protected);
        assert_eq!(sids(&aces), three());
        for (sid, _, flags) in &aces {
            assert_eq!(*flags, 0, "{sid}");
        }
    }

    #[test]
    fn file_in_restricted_dir_inherits_the_three_entries() {
        let t = tempfile::tempdir().unwrap();
        let existing = t.path().join("before");
        std::fs::write(&existing, "x").unwrap();
        restrict(t.path(), Protect::Dir).unwrap();
        let new = t.path().join("after");
        std::fs::write(&new, "x").unwrap();
        let sub = t.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        for p in [&existing, &new, &sub] {
            let (_, aces) = dacl_of(p);
            assert_eq!(sids(&aces), three(), "{}", p.display());
            assert!(!readable_by_others(p).unwrap(), "{}", p.display());
        }
    }

    #[test]
    fn restrict_tightens_a_dir_that_granted_users() {
        let t = tempfile::tempdir().unwrap();
        set_dacl_from_sddl(
            t.path(),
            &format!("D:P(A;OICI;FA;;;{})(A;OICI;FR;;;BU)", user_sid()),
        )
        .unwrap();
        assert!(sids(&dacl_of(t.path()).1).contains(USERS));
        assert!(readable_by_others(t.path()).unwrap());

        restrict(t.path(), Protect::Dir).unwrap();

        let (protected, aces) = dacl_of(t.path());
        assert!(protected);
        assert!(!sids(&aces).contains(USERS));
        assert_eq!(sids(&aces), three());
    }

    #[test]
    fn readable_by_others_sees_a_users_grant() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("f");
        std::fs::write(&f, "x").unwrap();
        set_dacl_from_sddl(&f, &format!("D:P(A;;FA;;;{})(A;;FR;;;BU)", user_sid())).unwrap();
        assert!(readable_by_others(&f).unwrap());
    }

    #[test]
    fn readable_by_others_ignores_rights_that_are_not_data() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("f");
        std::fs::write(&f, "x").unwrap();
        // READ_CONTROL only: Users may read the access list, not the file.
        set_dacl_from_sddl(&f, &format!("D:P(A;;FA;;;{})(A;;RC;;;BU)", user_sid())).unwrap();
        assert!(!readable_by_others(&f).unwrap());
    }

    #[test]
    fn readable_by_others_false_after_restrict() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("f");
        std::fs::write(&f, "x").unwrap();
        set_dacl_from_sddl(&f, &format!("D:P(A;;FA;;;{})(A;;FR;;;BU)", user_sid())).unwrap();
        restrict(&f, Protect::File).unwrap();
        assert!(!readable_by_others(&f).unwrap());
    }

    #[test]
    fn a_path_with_forward_slashes_and_dots_works() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir(t.path().join("sub")).unwrap();
        std::fs::write(t.path().join("f"), "x").unwrap();
        let odd = format!("{}/sub/../f", t.path().display());
        restrict(Path::new(&odd), Protect::File).unwrap();
        let (protected, aces) = dacl_of(&t.path().join("f"));
        assert!(protected);
        assert_eq!(sids(&aces), three());
    }

    #[test]
    fn missing_path_is_an_error() {
        let t = tempfile::tempdir().unwrap();
        assert!(restrict(&t.path().join("nope"), Protect::File).is_err());
        assert!(readable_by_others(&t.path().join("nope")).is_err());
    }
}
