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
fn a_unc_share_root_has_one_form_with_or_without_the_separator() {
    for p in [
        r"\\srv\sh",
        r"\\srv\sh\",
        r"\\?\UNC\srv\sh",
        r"\\?\UNC\srv\sh\",
    ] {
        assert_eq!(stored(Path::new(p)), r"\\srv\sh\", "{p}");
    }
    assert!(same_place(Path::new(r"\\srv\sh"), Path::new(r"\\srv\sh\")));
    assert!(starts_with(Path::new(r"\\srv\sh"), Path::new(r"\\srv\sh\")));
    assert!(starts_with(
        Path::new(r"\\srv\sh\x"),
        Path::new(r"\\srv\sh")
    ));
}

#[cfg(windows)]
fn wide(units: &[u16]) -> PathBuf {
    use std::os::windows::ffi::OsStringExt;
    PathBuf::from(std::ffi::OsString::from_wide(units))
}

#[cfg(windows)]
fn units(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().collect()
}

#[cfg(windows)]
#[test]
fn normalize_is_never_lossy_on_windows() {
    let pre: Vec<u16> = r"C:\a\".encode_utf16().collect();
    let a = wide(&[pre.clone(), vec![0xD800]].concat());
    let b = wide(&[pre.clone(), vec![0xDC00]].concat());
    assert_eq!(units(&normalize(&a)), units(&a));
    assert!(!same_place(&a, &b));
    assert!(!starts_with(&a, &b));
    // Through the verbatim prefix too.
    let v: Vec<u16> = r"\\?\c:\a\".encode_utf16().chain([0xD800]).collect();
    assert_eq!(units(&normalize(&wide(&v))), units(&a));
}

#[cfg(windows)]
#[test]
fn canonical_of_a_name_with_a_lone_surrogate_names_that_file() {
    let t = tempfile::tempdir().unwrap();
    let mut name: Vec<u16> = "x".encode_utf16().collect();
    name.push(0xD800);
    let p = t.path().join(wide(&name));
    std::fs::create_dir(&p).unwrap();
    let c = canonical(&p).unwrap();
    assert!(c.is_dir(), "{}", c.display());
    assert!(same_place(&c, &p));
}

#[cfg(windows)]
#[test]
fn names_compare_the_way_windows_does() {
    let s = |a: &str, b: &str| same_place(Path::new(a), Path::new(b));
    assert!(s(r"C:\s\A", r"c:\S\a"));
    assert!(s("C:\\s\\\u{C9}", "C:\\s\\\u{E9}"));
    assert!(!s("C:\\s\\\u{212A}it", r"C:\s\kit"));
    assert!(!s("C:\\s\\\u{130}", "C:\\s\\i\u{307}"));
    assert!(starts_with(
        Path::new("C:\\S\\\u{C9}\\x"),
        Path::new("c:\\s\\\u{E9}")
    ));
    assert!(!starts_with(
        Path::new("C:\\s\\\u{212A}\\x"),
        Path::new(r"C:\s\k")
    ));
}

#[cfg(windows)]
#[test]
fn case_variant_uses_the_windows_comparison() {
    let t = tempfile::tempdir().unwrap();
    std::fs::create_dir(t.path().join("\u{C9}t\u{E9}")).unwrap();
    assert_eq!(
        case_variant(t.path(), "\u{E9}t\u{C9}").unwrap(),
        Some("\u{C9}t\u{E9}".to_string())
    );
    std::fs::create_dir(t.path().join("\u{212A}")).unwrap();
    assert_eq!(case_variant(t.path(), "k").unwrap(), None);
}

#[test]
fn parent_components_never_count_as_inside_or_the_same() {
    assert!(!starts_with(
        Path::new("/h/alice/../bob/x"),
        Path::new("/h/alice")
    ));
    assert!(!starts_with(
        Path::new("/h/alice/x"),
        Path::new("/h/../h/alice")
    ));
    assert!(!same_place(Path::new("/h/a/../a"), Path::new("/h/a/../a")));
    assert!(!same_place(Path::new("/h/a/.."), Path::new("/h")));
    #[cfg(windows)]
    assert!(!starts_with(
        Path::new(r"C:\Users\a\..\b\x"),
        Path::new(r"C:\Users\a")
    ));
}

#[test]
fn case_variant_refuses_a_name_that_is_not_one_plain_name() {
    // `dir` is a file, so any look at the disk would fail.
    let t = tempfile::tempdir().unwrap();
    let file = t.path().join("f");
    std::fs::write(&file, b"").unwrap();
    for name in ["", ".", "..", "a/b", "../f"] {
        assert_eq!(case_variant(&file, name).unwrap(), None, "{name:?}");
    }
}

#[cfg(windows)]
#[test]
fn case_variant_refuses_a_backslash_or_a_colon_on_windows() {
    // `dir` is a file, so any look at the disk would fail.
    let t = tempfile::tempdir().unwrap();
    let file = t.path().join("f");
    std::fs::write(&file, b"").unwrap();
    for name in ["a\\b", "..\\f", "C:", "C:x", "x:", "a:b"] {
        assert_eq!(case_variant(&file, name).unwrap(), None, "{name:?}");
    }
}

#[cfg(unix)]
#[test]
fn case_variant_treats_a_backslash_as_a_name_character_on_unix() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path();
    std::fs::create_dir(dir.join("My\\Skill")).unwrap();
    assert_eq!(case_variant(dir, "My\\Skill").unwrap(), None);
    let expected = if dir.join("my\\skill").exists() {
        Some("My\\Skill".to_string())
    } else {
        None
    };
    assert_eq!(case_variant(dir, "my\\skill").unwrap(), expected);
    // It reads the disk like any other name: under a file that fails.
    let file = dir.join("f");
    std::fs::write(&file, b"").unwrap();
    assert!(case_variant(&file, "a\\b").is_err());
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
#[allow(clippy::disallowed_methods)] // checks `canonical` against std itself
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

#[test]
fn a_pass_resolves_a_path_once_and_the_next_pass_sees_a_changed_link() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    let link = dir.path().join("link");
    crate::links::create_dir_link(&a, &link).unwrap();

    let pass = PassCanonical::new();
    let first = pass.canonical(&link).unwrap();
    assert!(same_place(&first, &canonical(&a).unwrap()));
    // The link moves mid-pass: this pass keeps its answer.
    crate::links::remove_link(&link).unwrap();
    crate::links::create_dir_link(&b, &link).unwrap();
    assert_eq!(pass.canonical(&link), Some(first));
    // A new pass resolves it again, live.
    let next = PassCanonical::new();
    assert!(same_place(
        &next.canonical(&link).unwrap(),
        &canonical(&b).unwrap()
    ));
    assert_eq!(next.canonical(&dir.path().join("missing")), None);
}
