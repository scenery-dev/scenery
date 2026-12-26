#![allow(clippy::unwrap_used)]
use super::*;
use crate::name_collision::Collisions;

#[test]
fn reserved_names_in_any_case_and_with_extensions() {
    for n in [
        "CON", "con.md", "Aux.txt", "nul", "COM1", "lpt9.log", "COM¹",
    ] {
        assert_eq!(check_component(n), Err(WinNameError::Reserved), "{n}");
    }
    for n in ["CONSOLE.md", "com10", "auxiliary", "SKILL.md"] {
        assert!(check_component(n).is_ok(), "{n}");
    }
}

#[test]
fn bad_characters_and_trailing_dot_or_space() {
    assert_eq!(check_component("a:b"), Err(WinNameError::BadChar(':')));
    assert_eq!(
        check_component("notes."),
        Err(WinNameError::TrailingDotOrSpace)
    );
    assert_eq!(
        check_component("notes "),
        Err(WinNameError::TrailingDotOrSpace)
    );
    assert_eq!(check_component("a\u{1}b"), Err(WinNameError::Control));
}

#[test]
fn win_names_open_cases_follow_windows() {
    for n in [
        "CON .txt",
        "nul..md",
        "aux  .x",
        "CONIN$",
        "conout$.log",
        "com²",
        "LPT³.a",
    ] {
        assert_eq!(check_component(n), Err(WinNameError::Reserved), "{n}");
    }
    for n in ["...", "   ", ". .", "x. "] {
        assert_eq!(
            check_component(n),
            Err(WinNameError::TrailingDotOrSpace),
            "{n}"
        );
    }
    for n in [
        "", ".", "..", "a\u{7f}b", "COM0", "lpt", " CON", "CON$", "COM⁴",
    ] {
        assert!(check_component(n).is_ok(), "{n:?}");
    }
    for c in ['<', '>', '"', '/', '\\', '|', '?', '*'] {
        assert_eq!(
            check_component(&format!("a{c}b")),
            Err(WinNameError::BadChar(c))
        );
    }
    assert_eq!(check_component("a\u{1f}"), Err(WinNameError::Control));
}

#[cfg(windows)]
#[test]
fn a_bundle_with_a_reserved_name_installs_nothing() {
    use std::io::Write;
    let d = tempfile::tempdir().unwrap();
    let root = camino::Utf8PathBuf::from_path_buf(d.path().to_path_buf()).unwrap();
    let ar = root.join("a.cskill");
    let gz = flate2::write::GzEncoder::new(
        std::fs::File::create(&ar).unwrap(),
        flate2::Compression::default(),
    );
    let mut b = tar::Builder::new(gz);
    for (name, body) in [("SKILL.md", &b"hello"[..]), ("docs/aux.md", &b"x"[..])] {
        let mut h = tar::Header::new_gnu();
        h.set_size(body.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        b.append_data(&mut h, name, body).unwrap();
    }
    b.into_inner().unwrap().finish().unwrap().flush().unwrap();
    let dest = root.join("out");
    let err = crate::safe_unpack::unpack_cskill_archive(&ar, &dest).unwrap_err();
    let text = format!("{err:#}");
    assert!(text.contains("docs/aux.md"), "{text}");
    assert!(!text.contains(root.as_str()), "{text}");
    assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0);
}

#[cfg(windows)]
#[test]
fn win_names_refused_by_collisions_and_validate_component() {
    let err = Collisions::new().add(&["docs", "aux.md"]).unwrap_err();
    assert_eq!(
        err.to_string(),
        "this skill has a file name Windows cannot use: docs/aux.md"
    );
    let err = Collisions::new().add(&["CON", "a.md"]).unwrap_err();
    assert!(err.to_string().ends_with(": CON"), "{err}");
    assert!(crate::safe_path::validate_component("skill_id", "con").is_err());
    assert!(crate::safe_path::validate_component("version", "1.0.").is_err());
    assert!(crate::safe_path::validate_component("skill_id", "console").is_ok());
}

// Windows: these names are refused there by design (Plan 3, Task 7).
#[cfg(unix)]
#[test]
fn unix_still_accepts_windows_reserved_names() {
    assert!(Collisions::new().add(&["docs", "aux.md"]).is_ok());
    assert!(crate::safe_path::validate_component("skill_id", "con").is_ok());
}
