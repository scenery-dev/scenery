//! The Windows revoke-sweep walk reads each entry through one handle. These
//! tests hold it to the walk it replaced (`walk_world_reference_for_test`,
//! the old `Walk::visit`): the same digests and the same unseen causes over
//! every kind of tree the old walk met, a change seen wherever the old walk
//! saw one, and a bounded number of handle opens per entry.
//!
//! Every test points the walk at a temp home (`HomeOverride`) and a temp
//! state root; nothing here writes outside temp folders. A fixture the test
//! user cannot make (a symlink without the privilege, a case-sensitive
//! folder without the Windows feature, a reparse point the volume refuses)
//! is skipped with a printed reason, never faked.
#![allow(clippy::unwrap_used)]

use crate::sync::revoke_sweep::{
    take_opens_for_test, walk_world_for_test, walk_world_reference_for_test, Unseen,
};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// A temp home and a temp state root, put back on drop. Holds the crate's
/// environment lock for its whole life.
struct Fixture {
    _home: scenery_core::home::HomeOverride,
    home: tempfile::TempDir,
    root: tempfile::TempDir,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Fixture {
    fn new() -> Self {
        let lock = crate::managed_paths::ENV_MUTEX
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        Fixture {
            _home: scenery_core::home::HomeOverride::set(home.path()),
            home,
            root,
            _lock: lock,
        }
    }
    fn home(&self) -> &Path {
        self.home.path()
    }
    fn root(&self) -> &Path {
        self.root.path()
    }
    fn agents(&self) -> PathBuf {
        self.home().join(".agents").join("skills")
    }
    fn claude(&self) -> PathBuf {
        self.home().join(".claude").join("skills")
    }
}

type Walked = (Vec<(String, String)>, Vec<(Unseen, PathBuf)>);

/// The per-root digests, with the final `walk limit` item (unique per walk
/// by design) replaced by a marker that it was there.
fn comparable(w: Walked) -> Walked {
    let (mut d, u) = w;
    if d.last().is_some_and(|(k, _)| k == "walk limit") {
        d.pop();
        d.push(("walk limit".into(), "present".into()));
    }
    (d, u)
}

fn reference(f: &Fixture) -> Walked {
    comparable(walk_world_reference_for_test(f.root()))
}

fn current(f: &Fixture) -> Walked {
    comparable(walk_world_for_test(f.root()))
}

/// Both walks over the same untouched tree, each twice (steady state).
fn assert_same(f: &Fixture, what: &str) -> Walked {
    let r = reference(f);
    let n = current(f);
    assert_eq!(
        n, r,
        "{what}: the one-handle walk differs from the reference"
    );
    assert_eq!(current(f), n, "{what}: the one-handle walk is steady");
    assert_eq!(reference(f), r, "{what}: the reference is steady");
    n
}

fn run(cmd: &str, args: &[&std::ffi::OsStr]) -> bool {
    std::process::Command::new(cmd)
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// `mklink /J`: a junction needs no privilege.
fn junction(link: &Path, target: &Path) {
    assert!(
        run(
            "cmd",
            &[
                "/C".as_ref(),
                "mklink".as_ref(),
                "/J".as_ref(),
                link.as_os_str(),
                target.as_os_str()
            ]
        ),
        "mklink /J {}",
        link.display()
    );
}

/// A symlink where this user may make one, else `false` with the reason
/// printed (the caller skips that fixture). A real symlink is the fixture,
/// so `links` (which makes junctions) is not used.
#[allow(clippy::disallowed_methods)]
fn try_symlink(link: &Path, target: &Path, dir: bool) -> bool {
    let r = if dir {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    };
    match r {
        Ok(()) => true,
        Err(e) => {
            eprintln!(
                "skipped: this user cannot make a {} symlink ({e})",
                if dir { "folder" } else { "file" }
            );
            false
        }
    }
}

fn attrib(p: &Path, flags: &[&str]) {
    let mut args: Vec<&std::ffi::OsStr> = flags.iter().map(|f| f.as_ref()).collect();
    args.push(p.as_os_str());
    assert!(run("attrib", &args), "attrib {flags:?} {}", p.display());
}

fn set_mtime(p: &Path, t: SystemTime) {
    std::fs::File::options()
        .write(true)
        .open(p)
        .unwrap()
        .set_modified(t)
        .unwrap();
}

fn write(p: &Path, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// A reparse point set by hand with `FSCTL_SET_REPARSE_POINT` on an empty
/// file or folder, taken off again on drop (then the entry is removed).
/// Also used by the marker tests.
pub(crate) struct HandMadeReparse(PathBuf);

impl HandMadeReparse {
    fn open(p: &Path) -> Option<std::os::windows::io::OwnedHandle> {
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::io::FromRawHandle;
        use windows_sys::Win32::Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
            OPEN_EXISTING,
        };
        let wide: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: `wide` is NUL-terminated and alive for the call; null
        // security attributes and template are allowed.
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_WRITE,
                FILE_SHARE_READ,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            return None;
        }
        // SAFETY: `h` is a valid handle just opened and owned by nothing
        // else; the guard closes it.
        Some(unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(h) })
    }

    fn ioctl(h: &std::os::windows::io::OwnedHandle, code: u32, input: &[u8]) -> bool {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::IO::DeviceIoControl;
        let mut got: u32 = 0;
        // SAFETY: `h` is open; `input` is readable for the length passed; no
        // output buffer; `got` is a writable u32; no overlapped I/O.
        unsafe {
            DeviceIoControl(
                h.as_raw_handle(),
                code,
                input.as_ptr().cast(),
                input.len() as u32,
                std::ptr::null_mut(),
                0,
                &mut got,
                std::ptr::null_mut(),
            ) != 0
        }
    }

    /// Makes `p` (an empty folder when `dir`, else an empty file) and sets
    /// `buffer` on it; `None`, with the reason printed, when the volume
    /// refuses.
    fn new(p: &Path, dir: bool, buffer: &[u8]) -> Option<Self> {
        use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
        if dir {
            std::fs::create_dir(p).unwrap();
        } else {
            std::fs::write(p, b"").unwrap();
        }
        let guard = HandMadeReparse(p.to_path_buf());
        let h = Self::open(p)?;
        if !Self::ioctl(&h, FSCTL_SET_REPARSE_POINT, buffer) {
            eprintln!(
                "skipped: FSCTL_SET_REPARSE_POINT on {} ({})",
                p.display(),
                std::io::Error::last_os_error()
            );
            return None;
        }
        Some(guard)
    }

    /// A third-party tag (no name-surrogate bit, no filter driver behind
    /// it): a non-link reparse point, as an online-only file is.
    pub(crate) fn third_party(p: &Path, dir: bool) -> Option<Self> {
        Self::new(p, dir, &guid_buffer(THIRD_PARTY_TAG))
    }
}

impl Drop for HandMadeReparse {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Ioctl::FSCTL_DELETE_REPARSE_POINT;
        let tag = std::fs::symlink_metadata(&self.0)
            .ok()
            .and_then(|_| Self::open(&self.0));
        if let Some(h) = tag {
            // Either header works for the tag that is set: try both.
            Self::ioctl(
                &h,
                FSCTL_DELETE_REPARSE_POINT,
                &guid_buffer(THIRD_PARTY_TAG),
            );
            let mut ms = 0xA000_0003u32.to_le_bytes().to_vec();
            ms.extend_from_slice(&[0, 0, 0, 0]);
            Self::ioctl(&h, FSCTL_DELETE_REPARSE_POINT, &ms);
        }
        let _ = std::fs::remove_dir(&self.0);
        let _ = std::fs::remove_file(&self.0);
    }
}

const THIRD_PARTY_TAG: u32 = 0x0000_5CE0;

/// A REPARSE_GUID_DATA_BUFFER with no data: tag, data length, reserved,
/// GUID.
fn guid_buffer(tag: u32) -> Vec<u8> {
    let mut b = tag.to_le_bytes().to_vec();
    b.extend_from_slice(&0u16.to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    b.extend_from_slice(&[
        0x5c, 0xe0, 0xe1, 0xa7, 0, 0, 0x40, 0, 0x80, 0, 0, 0, 0, 0, 0xde, 0xad,
    ]);
    b
}

/// A mount-point buffer (tag 0xA0000003) naming `subst`.
fn mount_buffer(subst: &str) -> Vec<u8> {
    let s: Vec<u16> = subst.encode_utf16().collect();
    let mut path = Vec::new();
    for u in s.iter().chain([0u16, 0u16].iter()) {
        path.extend_from_slice(&u.to_le_bytes());
    }
    let mut b = 0xA000_0003u32.to_le_bytes().to_vec();
    b.extend_from_slice(&((8 + path.len()) as u16).to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    b.extend_from_slice(&((s.len() * 2) as u16).to_le_bytes());
    b.extend_from_slice(&(((s.len() + 1) * 2) as u16).to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    b.extend_from_slice(&path);
    b
}

/// `fsutil file setCaseSensitiveInfo`: false, with the reason printed,
/// where Windows does not allow it.
fn case_sensitive(dir: &Path) -> bool {
    let ok = run(
        "fsutil",
        &[
            "file".as_ref(),
            "setCaseSensitiveInfo".as_ref(),
            dir.as_os_str(),
            "enable".as_ref(),
        ],
    );
    if !ok {
        eprintln!("skipped: names that differ only by case (this Windows does not allow a case-sensitive folder)");
    }
    ok
}

/// A skill folder with nested files, an empty folder, and files with the
/// hidden, system and read-only attributes.
fn skill(dir: &Path) {
    write(&dir.join("SKILL.md"), "---\nname: x\n---\n");
    write(&dir.join("scripts").join("run.ps1"), "echo 1");
    write(
        &dir.join("scripts").join("deep").join("a").join("b.txt"),
        "b",
    );
    std::fs::create_dir_all(dir.join("empty").join("inner")).unwrap();
    let hidden = dir.join("hidden.txt");
    write(&hidden, "h");
    attrib(&hidden, &["+h"]);
    let system = dir.join("system.txt");
    write(&system, "s");
    attrib(&system, &["+s"]);
    let ro = dir.join("readonly.txt");
    write(&ro, "r");
    attrib(&ro, &["+r"]);
}

/// Every kind of entry the walk meets, in the deep roots and the one-level
/// ones. The guards keep the hand-made reparse points alive.
fn every_kind(f: &Fixture) -> Vec<HandMadeReparse> {
    let mut keep = Vec::new();
    // Scenery's skills dir: a plain nested tree with an `active` junction.
    let versions = f
        .root()
        .join("skills")
        .join("s1")
        .join("versions")
        .join("1");
    skill(&versions);
    junction(
        &f.root().join("skills").join("s1").join("active"),
        &versions,
    );
    write(&f.root().join("managed-mcp.json"), "{}");
    // ~/.agents/skills: real copies, non-ASCII names, a long path.
    skill(&f.agents().join("x"));
    skill(&f.agents().join("ünï-技能-😀"));
    let mut long = f.agents().join("long");
    while long.as_os_str().len() < 300 {
        long = long.join("a-rather-long-folder-name-for-the-test");
    }
    write(&long.join("SKILL.md"), "deep");
    // ~/.claude/skills: Scenery's junction to the copy, a junction to a
    // folder outside the watched roots, one up to the home (refused) and a
    // dangling one.
    std::fs::create_dir_all(f.claude()).unwrap();
    junction(&f.claude().join("x"), &f.agents().join("x"));
    let dot = f.home().join("dotfiles").join("y");
    skill(&dot);
    junction(&f.claude().join("y"), &dot);
    // A second link into the first one's tree: its folders were already
    // listed through `y` (the duplicate guard, by real path).
    junction(&f.claude().join("z"), &dot.join("scripts"));
    junction(&f.claude().join("up"), f.home());
    let gone = f.home().join("gone");
    std::fs::create_dir_all(&gone).unwrap();
    junction(&f.claude().join("dangling"), &gone);
    std::fs::remove_dir(&gone).unwrap();
    // ~/.claude (one level): a folder, a file and a junction.
    write(&f.home().join(".claude").join("settings.json"), "{}");
    junction(&f.home().join(".claude").join("linked"), &dot);
    // Symlinks, where this user may make them.
    let dotfile = f.home().join("dotfiles").join("claude.json");
    write(&dotfile, "{}");
    try_symlink(&f.home().join(".claude.json"), &dotfile, false);
    try_symlink(&f.claude().join("sym-dir"), &dot, true);
    try_symlink(&f.agents().join("x").join("sym-file.md"), &dotfile, false);
    try_symlink(
        &f.agents().join("x").join("sym-dangling.md"),
        &f.home().join("nothing-here"),
        false,
    );
    // Non-link reparse points: a third-party tag on a file and on a folder
    // (as an online-only file is), and a mount point naming a volume that
    // does not exist.
    if let Some(g) = HandMadeReparse::third_party(&f.agents().join("x").join("cloud.md"), false) {
        keep.push(g);
    }
    if let Some(g) = HandMadeReparse::third_party(&f.agents().join("cloud-dir"), true) {
        keep.push(g);
    }
    let vol = r"\??\Volume{5ce0e1a7-0000-4000-8000-00000000dead}\";
    if let Some(g) = HandMadeReparse::new(&f.claude().join("vol"), true, &mount_buffer(vol)) {
        keep.push(g);
    }
    // Names that differ only by case, where NTFS allows them.
    let cs = f.agents().join("case");
    std::fs::create_dir_all(&cs).unwrap();
    if case_sensitive(&cs) {
        write(&cs.join("a.md"), "lower");
        write(&cs.join("A.md"), "upper");
    }
    keep
}

#[test]
fn the_one_handle_walk_equals_the_reference_over_every_kind_of_tree() {
    let f = Fixture::new();
    assert_same(&f, "an empty home");
    let _keep = every_kind(&f);
    let (d, unseen) = assert_same(&f, "every kind of entry");
    // The tree really holds what makes the walk count as unseen, so the
    // refusal outcome is compared too, not only steady digests.
    assert!(
        unseen
            .iter()
            .any(|(w, r)| *w == Unseen::RefusedLink && *r == f.claude()),
        "{unseen:?}"
    );
    assert!(
        unseen.iter().any(|(w, _)| *w == Unseen::Unreadable),
        "the long path cannot be opened by the handle query: {unseen:?}"
    );
    assert_eq!(d.last().map(|x| x.0.as_str()), Some("walk limit"));
}

/// `~/.agents` itself a junction (supported): every folder under the
/// `.agents/skills` root has a real path other than the one walked, and
/// Claude Code's junctions name the copies through the junction.
#[test]
fn the_one_handle_walk_equals_the_reference_under_a_linked_agents_folder() {
    let f = Fixture::new();
    let real = f.home().join("dot-agents");
    skill(&real.join("skills").join("x"));
    skill(&real.join("skills").join("w"));
    junction(&f.home().join(".agents"), &real);
    std::fs::create_dir_all(f.claude()).unwrap();
    junction(&f.claude().join("x"), &f.agents().join("x"));
    let (_, unseen) = assert_same(&f, "a linked .agents folder");
    assert!(unseen.is_empty(), "{unseen:?}");
}

#[test]
fn the_one_handle_walk_equals_the_reference_on_a_tree_it_sees_whole() {
    let f = Fixture::new();
    skill(&f.root().join("skills").join("s1"));
    skill(&f.agents().join("x"));
    skill(&f.agents().join("ünï-技能"));
    std::fs::create_dir_all(f.claude()).unwrap();
    junction(&f.claude().join("x"), &f.agents().join("x"));
    let dot = f.home().join("dotfiles").join("y");
    skill(&dot);
    junction(&f.claude().join("y"), &dot);
    junction(&f.claude().join("z"), &dot.join("scripts"));
    let _keep = HandMadeReparse::third_party(&f.agents().join("x").join("cloud.md"), false);
    let (d, unseen) = assert_same(&f, "a tree seen whole");
    assert!(unseen.is_empty(), "{unseen:?}");
    assert!(d.iter().all(|(k, _)| k != "walk limit"), "{d:?}");
}

/// One mutation of a tree: what it does, and where.
type Mutation = fn(&Fixture);

fn x_md(f: &Fixture) -> PathBuf {
    f.agents().join("x").join("SKILL.md")
}

fn mutations() -> Vec<(&'static str, Mutation)> {
    vec![
        ("an edit that changes the size", |f| {
            write(&x_md(f), "---\nname: x\n---\nmore\n")
        }),
        ("an edit that keeps the size and moves the mtime", |f| {
            let p = x_md(f);
            let len = std::fs::metadata(&p).unwrap().len() as usize;
            std::fs::write(&p, "z".repeat(len)).unwrap();
        }),
        ("a same-size rewrite with the mtime put back", |f| {
            let p = x_md(f);
            let t = std::fs::metadata(&p).unwrap().modified().unwrap();
            let len = std::fs::metadata(&p).unwrap().len() as usize;
            std::fs::write(&p, "q".repeat(len)).unwrap();
            set_mtime(&p, t);
        }),
        ("an added file", |f| {
            write(&f.agents().join("x").join("new.md"), "n")
        }),
        ("an added file in Scenery's skills dir", |f| {
            write(&f.root().join("skills").join("s1").join("new.md"), "n")
        }),
        ("a removed file", |f| std::fs::remove_file(x_md(f)).unwrap()),
        ("a file replaced by a junction", |f| {
            let p = f.agents().join("x").join("scripts").join("run.ps1");
            std::fs::remove_file(&p).unwrap();
            junction(&p, &f.home().join("dotfiles").join("y"));
        }),
        ("a file replaced by a file symlink", |f| {
            let p = f.agents().join("x").join("scripts").join("run.ps1");
            let target = f.home().join("dotfiles").join("y").join("SKILL.md");
            std::fs::remove_file(&p).unwrap();
            if !try_symlink(&p, &target, false) {
                write(&p, "changed instead");
            }
        }),
        ("a folder replaced by a junction", |f| {
            let d = f.agents().join("x").join("scripts");
            scenery_core::fs_retry::remove_dir_all(&d).unwrap();
            junction(&d, &f.home().join("dotfiles").join("y"));
        }),
        ("a junction pointed elsewhere", |f| {
            let l = f.claude().join("y");
            std::fs::remove_dir(&l).unwrap();
            junction(&l, &f.agents().join("ünï-技能"));
        }),
        ("an edit behind a junction to an unwatched folder", |f| {
            write(
                &f.home().join("dotfiles").join("y").join("SKILL.md"),
                "edited",
            )
        }),
        ("a case-only rename", |f| {
            let p = f.agents().join("x").join("hidden.txt");
            scenery_core::fs_retry::rename(&p, &f.agents().join("x").join("HIDDEN.txt")).unwrap();
        }),
        ("an attribute change", |f| {
            attrib(&f.agents().join("x").join("SKILL.md"), &["+h"])
        }),
        ("a read-only flag taken off", |f| {
            attrib(&f.agents().join("x").join("readonly.txt"), &["-r"])
        }),
        ("an edit in a one-level root", |f| {
            write(&f.home().join(".claude").join("settings.json"), "{\"a\":1}")
        }),
        ("a new client config", |f| {
            write(&f.home().join(".codex").join("config.toml"), "")
        }),
    ]
}

fn mutation_tree(f: &Fixture) -> Option<HandMadeReparse> {
    skill(&f.root().join("skills").join("s1"));
    skill(&f.agents().join("x"));
    skill(&f.agents().join("ünï-技能"));
    std::fs::create_dir_all(f.claude()).unwrap();
    junction(&f.claude().join("x"), &f.agents().join("x"));
    let dot = f.home().join("dotfiles").join("y");
    skill(&dot);
    junction(&f.claude().join("y"), &dot);
    write(&f.home().join(".claude").join("settings.json"), "{}");
    HandMadeReparse::third_party(&f.agents().join("ünï-技能").join("cloud.md"), false)
}

#[test]
fn every_change_the_reference_sees_the_one_handle_walk_sees() {
    for (what, mutate) in mutations() {
        let f = Fixture::new();
        let _keep = mutation_tree(&f);
        let before = assert_same(&f, what);
        assert!(before.1.is_empty(), "{what}: {:?}", before.1);
        // NTFS keeps times to 100 ns, and a test machine is fast: let the
        // clock move so every rewrite gets a new time.
        std::thread::sleep(Duration::from_millis(30));
        mutate(&f);
        let r = reference(&f);
        let n = current(&f);
        assert_eq!(n, r, "{what}: the one-handle walk differs after the change");
        assert_ne!(r.0, before.0, "{what}: the reference sees the change");
        assert_ne!(n.0, before.0, "{what}: the one-handle walk sees the change");
    }
}

/// `(handle opens, folder listings)` of one steady-state walk.
fn opens(f: &Fixture) -> (u64, u64) {
    walk_world_for_test(f.root());
    take_opens_for_test();
    walk_world_for_test(f.root());
    take_opens_for_test()
}

fn delta(a: (u64, u64), b: (u64, u64)) -> (u64, u64) {
    (b.0 - a.0, b.1 - a.1)
}

/// What each entry costs a steady-state walk: a plain file one handle, a
/// plain folder one handle and its listing, a junction to a new folder its
/// own handle, the final-path check of the link (one handle), the drive
/// check of the target (one handle), the target's handle and its listing.
/// The walk before this change opened 2, 4 and 7.
#[test]
fn a_steady_state_walk_opens_one_handle_per_plain_entry() {
    const K: u64 = 10;
    let f = Fixture::new();
    skill(&f.agents().join("x"));
    std::fs::create_dir_all(f.claude()).unwrap();
    std::fs::create_dir_all(f.home().join("dotfiles")).unwrap();
    let base = opens(&f);
    for i in 0..K {
        write(&f.agents().join("x").join(format!("f{i}.md")), "f");
    }
    let files = opens(&f);
    for i in 0..K {
        std::fs::create_dir(f.agents().join("x").join(format!("d{i}"))).unwrap();
    }
    let dirs = opens(&f);
    for i in 0..K {
        let t = f.home().join("dotfiles").join(format!("j{i}"));
        std::fs::create_dir(&t).unwrap();
        junction(&f.claude().join(format!("j{i}")), &t);
    }
    let links = opens(&f);
    assert_eq!(delta(base, files), (K, 0), "per plain file");
    assert_eq!(delta(files, dirs), (K, K), "per plain folder");
    assert_eq!(delta(dirs, links), (4 * K, K), "per junction to a folder");
}
