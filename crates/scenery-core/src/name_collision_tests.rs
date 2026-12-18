#![allow(clippy::unwrap_used)]
use super::*;

#[test]
fn case_variants_collide_and_identical_paths_do_not() {
    let mut c = Collisions::new();
    c.add(&["SKILL.md"]).unwrap();
    c.add(&["SKILL.md"]).unwrap();
    assert!(c.add(&["skill.md"]).is_err());
}

#[test]
fn folders_and_nested_files_collide() {
    let mut c = Collisions::new();
    c.add(&["Docs", "a.md"]).unwrap();
    assert!(c.add(&["docs", "b.md"]).is_err());
}

#[test]
fn unicode_normal_forms_collide() {
    let mut c = Collisions::new();
    c.add(&["caf\u{e9}.md"]).unwrap();
    assert!(c.add(&["cafe\u{301}.md"]).is_err());
}

#[test]
fn different_names_are_fine() {
    let mut c = Collisions::new();
    c.add(&["SKILL.md"]).unwrap();
    c.add(&["scripts", "run.sh"]).unwrap();
    c.add(&["scripts", "Run2.sh"]).unwrap();
}

#[cfg(unix)]
#[test]
fn a_tree_on_disk_with_case_variants_is_refused() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("a.md"), "1").unwrap();
    check_tree(d.path()).unwrap();
    // only creatable on a case-sensitive disk; skip quietly where it is not
    std::fs::write(d.path().join("A.md"), "2").unwrap();
    if std::fs::read_dir(d.path()).unwrap().count() == 2 {
        assert!(check_tree(d.path()).is_err());
    }
}

#[test]
fn a_list_of_relative_paths_is_checked_whatever_the_separator() {
    check_rel_paths(["SKILL.md", "scripts/run.sh", "./notes.md"]).unwrap();
    assert!(check_rel_paths(["SKILL.md", "skill.md"]).is_err());
    assert!(check_rel_paths(["Docs\\a.md", "docs/b.md"]).is_err());
    assert!(check_rel_paths(["./SKILL.md", "skill.md"]).is_err());
}
