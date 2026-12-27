#![allow(clippy::unwrap_used)]

use super::*;

fn tree() -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("tree");
    fs::create_dir_all(root.join("a").join("b")).unwrap();
    fs::write(root.join("top.txt"), b"top").unwrap();
    fs::write(root.join("a").join("one.txt"), b"one").unwrap();
    fs::write(root.join("a").join("b").join("two.txt"), b"two").unwrap();
    t
}

#[test]
fn sync_tree_flushes_a_tree_with_files_and_folders() {
    let t = tree();
    sync_tree(&t.path().join("tree")).unwrap();
    sync_path(&t.path().join("tree").join("top.txt")).unwrap();
    sync_path(&t.path().join("tree")).unwrap();
}

#[cfg(windows)]
#[test]
fn sync_tree_flushes_a_tree_on_windows() {
    let t = tree();
    let root = t.path().join("tree");
    // A read-only file and a junction to a folder outside are left alone.
    let ro = root.join("a").join("ro.txt");
    fs::write(&ro, b"ro").unwrap();
    let mut perms = fs::metadata(&ro).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&ro, perms).unwrap();
    let outside = t.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("keep.txt"), b"keep").unwrap();
    scenery_core::links::create_dir_link(&outside, &root.join("docs")).unwrap();

    sync_tree(&root).unwrap();
    assert!(
        fs::metadata(&ro).unwrap().permissions().readonly(),
        "attribute untouched"
    );
    assert_eq!(
        fs::read(root.join("a").join("b").join("two.txt")).unwrap(),
        b"two"
    );
    assert_eq!(fs::read(outside.join("keep.txt")).unwrap(), b"keep");

    let mut perms = fs::metadata(&ro).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    fs::set_permissions(&ro, perms).unwrap();
}
