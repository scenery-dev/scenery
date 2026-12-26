use super::*;
use std::path::{Path, PathBuf};

#[cfg(windows)]
#[test]
fn normalize_strips_verbatim_and_fixes_drive_case() {
    assert_eq!(
        normalize(Path::new(r"\\?\c:\Users\a\x\")),
        PathBuf::from(r"C:\Users\a\x")
    );
    assert_eq!(
        normalize(Path::new(r"\\?\UNC\srv\sh\d")),
        PathBuf::from(r"\\srv\sh\d")
    );
    assert_eq!(
        normalize(Path::new("c:/Users/a/./x")),
        PathBuf::from(r"C:\Users\a\x")
    );
    assert_eq!(normalize(Path::new(r"C:\")), PathBuf::from(r"C:\"));
    assert_eq!(
        normalize(Path::new(r"C:\Users\MixedCase")),
        PathBuf::from(r"C:\Users\MixedCase")
    );
}

#[cfg(windows)]
#[test]
fn normalize_keeps_relative_paths_relative() {
    assert_eq!(stored(Path::new("rel/x/")), r"rel\x");
    assert_eq!(stored(Path::new(r".\rel")), "rel");
    assert_eq!(stored(Path::new(r"c:foo\bar")), r"C:foo\bar");
    assert_eq!(stored(Path::new("c:")), "C:");
}

#[cfg(windows)]
#[test]
fn normalize_keeps_parent_components_as_written() {
    assert_eq!(stored(Path::new(r"C:\a\..\b")), r"C:\a\..\b");
    assert_eq!(stored(Path::new("../x")), r"..\x");
}

#[cfg(windows)]
#[test]
fn normalize_keeps_a_unc_share_root() {
    assert_eq!(stored(Path::new(r"\\srv\share\")), r"\\srv\share\");
    assert_eq!(stored(Path::new(r"\\?\UNC\srv\share\")), r"\\srv\share\");
    assert_eq!(stored(Path::new("//srv/share/d/")), r"\\srv\share\d");
}

#[cfg(windows)]
#[test]
fn normalize_leaves_the_nt_form_and_other_verbatim_forms_alone() {
    assert_eq!(stored(Path::new(r"\??\C:\x")), r"\??\C:\x");
    let vol = r"\\?\Volume{0b1c2d3e-0000-0000-0000-000000000000}\x";
    assert_eq!(stored(Path::new(vol)), vol);
}

#[cfg(windows)]
#[test]
fn same_place_ignores_case_and_prefix() {
    assert!(same_place(
        Path::new(r"\\?\C:\Users\A\Skills\X"),
        Path::new(r"c:\users\a\skills\x")
    ));
    assert!(!same_place(Path::new(r"C:\a\x"), Path::new(r"C:\a\x2")));
}

#[cfg(windows)]
#[test]
fn starts_with_ignores_case_and_prefix_on_windows() {
    assert!(starts_with(
        Path::new(r"\\?\C:\Users\A\x"),
        Path::new(r"c:\users\a")
    ));
    assert!(!starts_with(
        Path::new(r"C:\h\alice2"),
        Path::new(r"C:\h\alice")
    ));
}

#[cfg(unix)]
#[test]
fn normalize_is_identity_on_unix() {
    for p in ["/Users/a/x/", "/a/./b", "rel/x"] {
        assert_eq!(normalize(Path::new(p)), PathBuf::from(p));
    }
}

#[cfg(unix)]
#[test]
fn stored_is_the_text_as_given_on_unix() {
    for p in ["/Users/a/x/", "/a/./b", "rel/x", "/a/../b"] {
        assert_eq!(stored(Path::new(p)), p);
    }
}

#[cfg(unix)]
#[test]
fn same_place_is_case_sensitive_on_unix() {
    assert!(same_place(Path::new("/a/x"), Path::new("/a/x")));
    assert!(!same_place(Path::new("/a/X"), Path::new("/a/x")));
}

#[test]
fn rel_slash_uses_forward_slashes() {
    assert_eq!(
        rel_slash(&Path::new("scripts").join("run.sh")),
        "scripts/run.sh"
    );
}

#[test]
fn starts_with_is_by_component() {
    assert!(!starts_with(
        Path::new("/h/alice2/x"),
        Path::new("/h/alice")
    ));
    assert!(starts_with(Path::new("/h/alice/x"), Path::new("/h/alice")));
}

#[test]
fn canonical_resolves_an_existing_folder() {
    let t = tempfile::tempdir().unwrap();
    let sub = t.path().join("x");
    std::fs::create_dir(&sub).unwrap();
    let c = canonical(&sub).unwrap();
    assert_eq!(c, normalize(&std::fs::canonicalize(&sub).unwrap()));
    assert!(c.is_dir());
    #[cfg(windows)]
    assert!(!c.to_string_lossy().starts_with(r"\\?\"));
}

#[test]
fn case_variant_reports_only_a_case_only_match() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path();
    std::fs::create_dir(dir.join("MySkill")).unwrap();
    assert_eq!(case_variant(dir, "MySkill").unwrap(), None);
    assert_eq!(case_variant(dir, "other").unwrap(), None);
    let expected = if dir.join("myskill").exists() {
        Some("MySkill".to_string())
    } else {
        None
    };
    assert_eq!(case_variant(dir, "myskill").unwrap(), expected);
}
