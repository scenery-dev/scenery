#![allow(clippy::unwrap_used)]
use super::*;
use camino::Utf8PathBuf;

fn tmp() -> (tempfile::TempDir, Utf8PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let p = Utf8PathBuf::from_path_buf(d.path().to_path_buf()).unwrap();
    (d, p)
}

fn tar_with<F: FnOnce(&mut tar::Builder<flate2::write::GzEncoder<fs::File>>)>(
    root: &Utf8Path,
    f: F,
) -> Utf8PathBuf {
    let path = root.join("a.cskill");
    let gz = flate2::write::GzEncoder::new(
        fs::File::create(&path).unwrap(),
        flate2::Compression::default(),
    );
    let mut b = tar::Builder::new(gz);
    f(&mut b);
    b.into_inner().unwrap().finish().unwrap();
    path
}

fn add_file<W: Write>(b: &mut tar::Builder<W>, name: &str, body: &[u8]) {
    let mut h = tar::Header::new_gnu();
    h.set_size(body.len() as u64);
    h.set_mode(0o644);
    h.set_cksum();
    b.append_data(&mut h, name, body).unwrap();
}

fn add_symlink<W: Write>(b: &mut tar::Builder<W>, name: &str, target: &str) {
    let mut h = tar::Header::new_gnu();
    h.set_entry_type(tar::EntryType::Symlink);
    h.set_size(0);
    h.set_mode(0o777);
    b.append_link(&mut h, name, target).unwrap();
}

#[test]
fn symlink_then_write_through_link_is_refused_and_nothing_escapes() {
    let (_d, root) = tmp();
    let victim = root.join("victim");
    fs::create_dir(&victim).unwrap();
    let ar = tar_with(&root, |b| {
        add_symlink(b, "x", victim.as_str());
        add_file(b, "x/authorized_keys", b"pwn");
    });
    let dest = root.join("out");
    let err = unpack_cskill_archive(&ar, &dest).unwrap_err();
    assert!(format!("{err:#}").contains("symlink"), "{err:#}");
    assert!(!victim.join("authorized_keys").exists());
}

#[test]
fn symlink_alone_and_other_special_entries_are_refused() {
    let (_d, root) = tmp();
    let ar = tar_with(&root, |b| {
        add_file(b, "SKILL.md", b"x");
        add_symlink(b, "link", "/etc/passwd");
    });
    assert!(unpack_cskill_archive(&ar, &root.join("o1")).is_err());
    let ar = tar_with(&root, |b| {
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Fifo);
        h.set_size(0);
        b.append_data(&mut h, "fifo", &b""[..]).unwrap();
    });
    assert!(unpack_cskill_archive(&ar, &root.join("o2")).is_err());
}

#[test]
fn regular_archive_with_wrapper_dir_unpacks_stripped() {
    let (_d, root) = tmp();
    let ar = tar_with(&root, |b| {
        add_file(b, "bundle/SKILL.md", b"hello");
        add_file(b, "bundle/prompts/a.txt", b"p");
    });
    let dest = root.join("out");
    unpack_cskill_archive(&ar, &dest).unwrap();
    assert_eq!(fs::read_to_string(dest.join("SKILL.md")).unwrap(), "hello");
    assert_eq!(fs::read_to_string(dest.join("prompts/a.txt")).unwrap(), "p");
}

#[test]
fn traversal_paths_are_refused() {
    let (_d, root) = tmp();
    let path = root.join("evil.cskill");
    // The tar builder refuses ".." itself, so write the header by hand.
    let gz = flate2::write::GzEncoder::new(
        fs::File::create(&path).unwrap(),
        flate2::Compression::default(),
    );
    let mut b = tar::Builder::new(gz);
    let mut h = tar::Header::new_gnu();
    h.set_size(1);
    h.set_mode(0o644);
    {
        let name = b"../escape.txt";
        h.as_old_mut().name[..name.len()].copy_from_slice(name);
    }
    h.set_cksum();
    b.append(&h, &b"x"[..]).unwrap();
    b.into_inner().unwrap().finish().unwrap();
    assert!(unpack_cskill_archive(&path, &root.join("out")).is_err());
    assert!(!root.join("escape.txt").exists());
}

#[test]
fn entry_count_overflow_is_refused() {
    let (_d, root) = tmp();
    let ar = tar_with(&root, |b| {
        for i in 0..=MAX_ENTRIES {
            add_file(b, &format!("f{i}.txt"), b"");
        }
    });
    let err = unpack_cskill_archive(&ar, &root.join("out")).unwrap_err();
    assert!(format!("{err:#}").contains("entries"), "{err:#}");
}

#[test]
fn tar_bomb_entry_over_cap_is_refused_by_bytes_written() {
    let (_d, root) = tmp();
    // 51 MiB of zeroes compresses to a few KiB.
    let ar = tar_with(&root, |b| {
        add_file(b, "SKILL.md", b"x");
        let big = vec![0u8; (MAX_ENTRY_BYTES + 1024) as usize];
        add_file(b, "big.bin", &big);
    });
    let err = unpack_cskill_archive(&ar, &root.join("out")).unwrap_err();
    assert!(format!("{err:#}").contains("exceeds"), "{err:#}");
}

#[test]
fn zip_symlink_entry_is_refused() {
    let (_d, root) = tmp();
    let path = root.join("z.cskill");
    {
        let f = fs::File::create(&path).unwrap();
        let mut z = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        z.add_symlink("link", "/etc/passwd", opts).unwrap();
        z.finish().unwrap();
    }
    let err = unpack_cskill_archive(&path, &root.join("out")).unwrap_err();
    assert!(format!("{err:#}").contains("symlink"), "{err:#}");
}

#[test]
fn zip_regular_unpacks() {
    let (_d, root) = tmp();
    let path = root.join("z.cskill");
    {
        let f = fs::File::create(&path).unwrap();
        let mut z = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        z.start_file("SKILL.md", opts).unwrap();
        z.write_all(b"hi").unwrap();
        z.finish().unwrap();
    }
    let dest = root.join("out");
    unpack_cskill_archive(&path, &dest).unwrap();
    assert_eq!(fs::read_to_string(dest.join("SKILL.md")).unwrap(), "hi");
}

#[cfg(unix)]
fn add_file_mode<W: Write>(b: &mut tar::Builder<W>, name: &str, body: &[u8], mode: u32) {
    let mut h = tar::Header::new_gnu();
    h.set_size(body.len() as u64);
    h.set_mode(mode);
    h.set_cksum();
    b.append_data(&mut h, name, body).unwrap();
}

/// A script that was executable when published must be executable after
/// install, and binary bytes must be unchanged. Setuid and group/other bits
/// from the archive are never applied.
#[cfg(unix)]
#[test]
fn owner_execute_bit_survives_unpack_and_binary_is_exact() {
    use std::os::unix::fs::PermissionsExt;
    let (_d, root) = tmp();
    let bin: Vec<u8> = (0..=255u8).chain([0x89, 0x50, 0x00, 0xff]).collect();
    let ar = tar_with(&root, |b| {
        add_file_mode(b, "SKILL.md", b"hello", 0o644);
        add_file_mode(b, "scripts/run.sh", b"#!/bin/sh\n", 0o755);
        add_file_mode(b, "scripts/evil.sh", b"#!/bin/sh\n", 0o4777);
        add_file_mode(b, "assets/logo.bin", &bin, 0o644);
    });
    let dest = root.join("out");
    unpack_cskill_archive(&ar, &dest).unwrap();
    let mode = |p: &str| fs::metadata(dest.join(p)).unwrap().permissions().mode();
    assert!(mode("scripts/run.sh") & 0o100 != 0, "owner-exec kept");
    assert!(mode("scripts/evil.sh") & 0o100 != 0);
    assert_eq!(mode("scripts/evil.sh") & 0o7000, 0, "setuid never applied");
    assert_eq!(
        mode("SKILL.md") & 0o111,
        0,
        "plain files stay non-executable"
    );
    assert_eq!(mode("assets/logo.bin") & 0o111, 0);
    assert_eq!(fs::read(dest.join("assets/logo.bin")).unwrap(), bin);
}

fn gh_tar<F: FnOnce(&mut tar::Builder<flate2::write::GzEncoder<fs::File>>)>(
    root: &Utf8Path,
    f: F,
) -> Utf8PathBuf {
    tar_with(root, f)
}

fn add_raw_name<W: Write>(b: &mut tar::Builder<W>, name: &[u8], body: &[u8]) {
    let mut h = tar::Header::new_gnu();
    h.set_size(body.len() as u64);
    h.set_mode(0o644);
    h.as_old_mut().name[..name.len()].copy_from_slice(name);
    h.set_cksum();
    b.append(&h, body).unwrap();
}

#[test]
fn github_tarball_strips_top_folder() {
    let (_d, root) = tmp();
    let ar = gh_tar(&root, |b| {
        add_file(b, "repo-0123abc/skills/a/SKILL.md", b"hi");
    });
    let dest = root.join("out");
    let r = unpack_github_tarball(ar.as_std_path(), dest.as_std_path()).unwrap();
    assert_eq!(r.files, 1);
    assert_eq!(
        fs::read_to_string(dest.join("skills/a/SKILL.md")).unwrap(),
        "hi"
    );
}

#[test]
fn tarball_symlink_is_skipped() {
    let (_d, root) = tmp();
    let ar = gh_tar(&root, |b| {
        add_file(b, "repo-x/AGENTS.md", b"a");
        add_symlink(b, "repo-x/CLAUDE.md", "AGENTS.md");
    });
    let dest = root.join("out");
    let r = unpack_github_tarball(ar.as_std_path(), dest.as_std_path()).unwrap();
    assert_eq!(r.skipped_links, vec!["CLAUDE.md".to_string()]);
    assert!(fs::symlink_metadata(dest.join("CLAUDE.md")).is_err());
    assert!(dest.join("AGENTS.md").exists());
}

#[test]
fn tarball_parent_dir_fails() {
    let (_d, root) = tmp();
    let path = root.join("evil.tar.gz");
    let gz = flate2::write::GzEncoder::new(
        fs::File::create(&path).unwrap(),
        flate2::Compression::default(),
    );
    let mut b = tar::Builder::new(gz);
    add_file(&mut b, "repo-x/ok", b"x");
    add_raw_name(&mut b, b"repo-x/../evil", b"x");
    b.into_inner().unwrap().finish().unwrap();
    let dest = root.join("out");
    let err = unpack_github_tarball(path.as_std_path(), dest.as_std_path()).unwrap_err();
    assert!(matches!(err, RepoUnpackError::Unsafe(_)), "{err:?}");
    assert!(!root.join("evil").exists());
    assert!(!dest.join("evil").exists());
}

#[test]
fn tarball_mixed_top_folders_fail() {
    let (_d, root) = tmp();
    let ar = gh_tar(&root, |b| {
        add_file(b, "a/x", b"1");
        add_file(b, "b/y", b"2");
    });
    let err = unpack_github_tarball(ar.as_std_path(), root.join("out").as_std_path()).unwrap_err();
    assert!(matches!(err, RepoUnpackError::Unsafe(_)), "{err:?}");
}

#[test]
fn rejects_more_than_2000_files() {
    let (_d, root) = tmp();
    let ar = gh_tar(&root, |b| {
        for i in 0..=MAX_REPO_FILES {
            add_file(b, &format!("repo-x/f{i}.txt"), b"");
        }
    });
    let err = unpack_github_tarball(ar.as_std_path(), root.join("out").as_std_path()).unwrap_err();
    assert!(matches!(err, RepoUnpackError::TooManyFiles), "{err:?}");
}

#[test]
fn directories_do_not_count_as_files() {
    let (_d, root) = tmp();
    let ar = gh_tar(&root, |b| {
        for i in 0..1500 {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(tar::EntryType::Directory);
            h.set_size(0);
            h.set_mode(0o755);
            b.append_data(&mut h, format!("repo-x/d{i}/"), &b""[..])
                .unwrap();
        }
        for i in 0..1500 {
            add_file(b, &format!("repo-x/d{}/f.txt", i), b"x");
        }
    });
    let r = unpack_github_tarball(ar.as_std_path(), root.join("out").as_std_path()).unwrap();
    assert_eq!(r.files, 1500);
}

#[test]
fn unpacked_bytes_over_200_mb_fail() {
    let (_d, root) = tmp();
    let ar = gh_tar(&root, |b| {
        let chunk = vec![0u8; 41 * 1024 * 1024];
        for i in 0..5 {
            add_file(b, &format!("repo-x/z{i}.bin"), &chunk);
        }
    });
    let dest = root.join("out");
    let err = unpack_github_tarball(ar.as_std_path(), dest.as_std_path()).unwrap_err();
    assert!(matches!(err, RepoUnpackError::TooBig), "{err:?}");
}

#[test]
fn skipped_link_entries_count_toward_the_entry_cap() {
    let (_d, root) = tmp();
    let ar = gh_tar(&root, |b| {
        add_file(b, "repo-x/a.txt", b"a");
        for i in 0..=MAX_REPO_FILES {
            add_symlink(b, &format!("repo-x/l{i}"), "a.txt");
        }
    });
    let err = unpack_github_tarball(ar.as_std_path(), root.join("out").as_std_path()).unwrap_err();
    assert!(matches!(err, RepoUnpackError::TooManyFiles), "{err:?}");
}

#[test]
fn skipped_pax_entries_count_toward_the_entry_cap() {
    let (_d, root) = tmp();
    let ar = gh_tar(&root, |b| {
        add_file(b, "repo-x/a.txt", b"a");
        for i in 0..=MAX_REPO_FILES {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(tar::EntryType::XGlobalHeader);
            h.set_size(0);
            h.set_cksum();
            b.append_data(&mut h, format!("pax{i}"), &b""[..]).unwrap();
        }
    });
    let err = unpack_github_tarball(ar.as_std_path(), root.join("out").as_std_path()).unwrap_err();
    assert!(matches!(err, RepoUnpackError::TooManyFiles), "{err:?}");
}

#[test]
fn bytes_inside_skipped_entries_are_bounded() {
    let (_d, root) = tmp();
    let ar = gh_tar(&root, |b| {
        // A hard link that claims 201 MB of data: skipped, but its bytes
        // are not read past the unpacked-size cap.
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Link);
        h.set_size(201 * 1024 * 1024);
        h.set_mode(0o644);
        h.set_cksum();
        b.append_data(
            &mut h,
            "repo-x/big-link",
            std::io::repeat(0).take(201 * 1024 * 1024),
        )
        .unwrap();
    });
    let err = unpack_github_tarball(ar.as_std_path(), root.join("out").as_std_path()).unwrap_err();
    assert!(matches!(err, RepoUnpackError::TooBig), "{err:?}");
}

// ── Paths that collide on a case-insensitive disk ────────────────────────────

fn assert_nothing_written(dest: &Utf8Path) {
    let n = fs::read_dir(dest).map(|d| d.count()).unwrap_or(0);
    assert_eq!(n, 0, "nothing may be written before the refusal");
}

#[test]
fn a_tar_with_skill_md_and_lowercase_skill_md_is_refused_before_writing() {
    let (_d, root) = tmp();
    let ar = tar_with(&root, |b| {
        add_file(b, "SKILL.md", b"reviewed");
        add_file(b, "skill.md", b"what runs on a Mac");
    });
    let dest = root.join("out");
    let err = unpack_cskill_archive(&ar, &dest).unwrap_err();
    assert!(format!("{err:#}").contains("case-insensitive"), "{err:#}");
    assert_nothing_written(&dest);
}

#[test]
fn a_tar_with_folders_that_differ_only_in_case_is_refused() {
    let (_d, root) = tmp();
    let ar = tar_with(&root, |b| {
        add_file(b, "SKILL.md", b"x");
        add_file(b, "Docs/a.md", b"1");
        add_file(b, "docs/b.md", b"2");
    });
    let dest = root.join("out");
    assert!(unpack_cskill_archive(&ar, &dest).is_err());
    assert_nothing_written(&dest);
}

#[test]
fn a_tar_with_nfc_and_nfd_spellings_is_refused() {
    let (_d, root) = tmp();
    let ar = tar_with(&root, |b| {
        add_file(b, "SKILL.md", b"x");
        add_file(b, "caf\u{e9}.md", b"1");
        add_file(b, "cafe\u{301}.md", b"2");
    });
    let dest = root.join("out");
    assert!(unpack_cskill_archive(&ar, &dest).is_err());
    assert_nothing_written(&dest);
}

#[test]
fn a_zip_with_case_variants_is_refused_before_writing() {
    let (_d, root) = tmp();
    let path = root.join("z.cskill");
    {
        let mut z = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        z.start_file("SKILL.md", opts).unwrap();
        z.write_all(b"a").unwrap();
        z.start_file("skill.md", opts).unwrap();
        z.write_all(b"b").unwrap();
        z.finish().unwrap();
    }
    let dest = root.join("out");
    assert!(unpack_cskill_archive(&path, &dest).is_err());
    assert_nothing_written(&dest);
}

#[test]
fn a_github_tarball_with_case_variants_is_refused_before_writing() {
    let (_d, root) = tmp();
    let ar = gh_tar(&root, |b| {
        add_file(b, "repo-1/SKILL.md", b"a");
        add_file(b, "repo-1/skill.md", b"b");
    });
    let dest = root.join("out");
    let err = unpack_github_tarball(ar.as_std_path(), dest.as_std_path()).unwrap_err();
    assert!(matches!(err, RepoUnpackError::Unsafe(_)), "{err:?}");
    assert_nothing_written(&dest);
}

#[test]
fn the_same_path_twice_is_not_a_collision() {
    let (_d, root) = tmp();
    let ar = tar_with(&root, |b| {
        add_file(b, "SKILL.md", b"a");
        add_file(b, "SKILL.md", b"b");
    });
    unpack_cskill_archive(&ar, &root.join("out")).unwrap();
}

/// A regular-file entry whose path names no file (`./`, `.`) next to a
/// wrapper folder that is stripped: skipped (as `unpack_github_tarball`
/// does), never a panic.
#[test]
fn file_entry_with_an_empty_path_is_skipped_not_a_panic() {
    for name in [&b"./"[..], &b"."[..]] {
        let (_d, root) = tmp();
        let ar = tar_with(&root, |b| {
            add_file(b, "bundle/SKILL.md", b"hello");
            add_raw_name(b, name, b"evil");
        });
        let dest = root.join("out");
        unpack_cskill_archive(&ar, &dest).unwrap();
        assert_eq!(fs::read_to_string(dest.join("SKILL.md")).unwrap(), "hello");
        let names: Vec<_> = fs::read_dir(&dest)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["SKILL.md"], "{name:?}");
    }
}

/// The wrapper folder's bare name as a regular file: no wrapper is stripped,
/// and the archive is refused (a file cannot also be the folder).
#[test]
fn file_entry_named_like_the_wrapper_is_refused_not_a_panic() {
    let (_d, root) = tmp();
    let ar = tar_with(&root, |b| {
        add_file(b, "bundle/SKILL.md", b"hello");
        add_raw_name(b, b"bundle", b"evil");
    });
    let dest = root.join("out");
    assert!(unpack_cskill_archive(&ar, &dest).is_err());
    let (_d, root) = tmp();
    let ar = tar_with(&root, |b| {
        add_raw_name(b, b"bundle", b"evil");
        add_file(b, "bundle/SKILL.md", b"hello");
    });
    assert!(unpack_cskill_archive(&ar, &root.join("out")).is_err());
}

#[test]
fn github_tarball_file_entry_with_an_empty_path_is_skipped() {
    let (_d, root) = tmp();
    let ar = gh_tar(&root, |b| {
        add_file(b, "repo-abc/SKILL.md", b"hello");
        add_raw_name(b, b"./", b"evil");
    });
    let dest = root.join("out");
    let r = unpack_github_tarball(ar.as_std_path(), dest.as_std_path()).unwrap();
    assert_eq!(r.files, 1);
    assert_eq!(fs::read_to_string(dest.join("SKILL.md")).unwrap(), "hello");
}

#[cfg(windows)]
#[test]
fn unpack_refuses_a_junction_in_the_unpack_path() {
    let (_d, root) = tmp();
    let outside = root.join("outside");
    fs::create_dir(&outside).unwrap();
    let dest = root.join("out");
    fs::create_dir(&dest).unwrap();
    crate::links::create_dir_link(outside.as_std_path(), dest.join("sub").as_std_path()).unwrap();
    let ar = tar_with(&root, |b| {
        add_file(b, "SKILL.md", b"x");
        add_file(b, "sub/x.md", b"pwn");
    });
    let err = unpack_cskill_archive(&ar, &dest).unwrap_err();
    assert!(
        format!("{err:#}").contains("symlink in unpack path"),
        "{err:#}"
    );
    assert_eq!(
        fs::read_dir(&outside).unwrap().count(),
        0,
        "nothing written through it"
    );
}

#[cfg(windows)]
#[test]
fn unpack_refuses_a_file_target_that_is_a_junction() {
    let (_d, root) = tmp();
    let outside = root.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("keep.md"), b"keep").unwrap();
    let dest = root.join("out");
    fs::create_dir(&dest).unwrap();
    crate::links::create_dir_link(outside.as_std_path(), dest.join("x.md").as_std_path()).unwrap();
    let ar = tar_with(&root, |b| {
        add_file(b, "SKILL.md", b"x");
        add_file(b, "x.md", b"pwn");
    });
    assert!(unpack_cskill_archive(&ar, &dest).is_err());
    assert_eq!(fs::read(outside.join("keep.md")).unwrap(), b"keep");
    assert!(crate::links::is_link(dest.join("x.md").as_std_path()));
}

#[cfg(windows)]
#[test]
fn unpack_refuses_names_windows_cannot_hold_before_writing() {
    let (_d, root) = tmp();
    for (i, bad) in ["aux.md", "notes.", "sub/CON"].iter().enumerate() {
        let ar = tar_with(&root, |b| {
            add_file(b, "SKILL.md", b"x");
            add_raw_name(b, bad.as_bytes(), b"y");
        });
        let dest = root.join(format!("o{i}"));
        let err = unpack_cskill_archive(&ar, &dest).unwrap_err();
        assert!(
            format!("{err:#}").contains("Windows cannot use"),
            "{bad}: {err:#}"
        );
        assert_nothing_written(&dest);
    }
}

/// An existing folder under the destination that is a non-link reparse
/// point (through the classifier seam: no test can make an online-only
/// folder) is refused before anything is written below it.
#[test]
fn unpack_refuses_a_non_link_reparse_point_in_the_unpack_path() {
    let (_d, root) = tmp();
    let dest = root.join("out");
    fs::create_dir_all(dest.join("sub")).unwrap();
    let probe = dest.join("sub");
    let _seam = crate::skill_tree::tests_seam::set_classifier(move |p| {
        (p == probe.as_std_path()).then_some(crate::reparse::Entry::OtherReparse {
            tag: crate::reparse::TAG_CLOUD,
        })
    });
    let ar = tar_with(&root, |b| {
        add_file(b, "SKILL.md", b"x"); // no single wrapper folder to strip
        add_file(b, "sub/x.md", b"y");
        add_file(b, "sub/deeper/z.md", b"z");
    });
    let err = unpack_cskill_archive(&ar, &dest).unwrap_err();
    assert!(format!("{err:#}").contains("not a directory"), "{err:#}");
    assert_eq!(fs::read_dir(dest.join("sub")).unwrap().count(), 0);
}

/// The destination itself classified as a non-link reparse point: refused,
/// nothing created in it.
#[test]
fn unpack_refuses_a_destination_that_is_a_non_link_reparse_point() {
    let (_d, root) = tmp();
    let dest = root.join("out");
    fs::create_dir_all(&dest).unwrap();
    let probe = dest.clone();
    let _seam = crate::skill_tree::tests_seam::set_classifier(move |p| {
        (p == probe.as_std_path()).then_some(crate::reparse::Entry::OtherReparse {
            tag: crate::reparse::TAG_CLOUD,
        })
    });
    let ar = tar_with(&root, |b| add_file(b, "SKILL.md", b"x"));
    let err = unpack_cskill_archive(&ar, &dest).unwrap_err();
    assert!(format!("{err:#}").contains("special entry"), "{err:#}");
    assert_nothing_written(&dest);
    let gh = gh_tar(&root, |b| add_file(b, "repo-sha/SKILL.md", b"x"));
    let err = unpack_github_tarball(gh.as_std_path(), dest.as_std_path()).unwrap_err();
    assert!(matches!(err, RepoUnpackError::Unsafe(_)), "{err}");
    assert_nothing_written(&dest);
}

/// The Unix-generated vector for SKILL.md plus `scripts/run` (mode 0o755, no `#!`).
#[cfg(windows)]
fn exec_without_shebang_vector() -> (Vec<u8>, Vec<u8>, String) {
    use base64::Engine;
    let all: serde_json::Value =
        serde_json::from_str(include_str!("../tests/fixtures/tree_hash/vectors.json")).unwrap();
    let v = all
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == "exec_script_without_shebang")
        .unwrap();
    let body = |p: &str| {
        let f = v["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["path"] == p)
            .unwrap();
        assert_eq!(f["exec"], serde_json::Value::Bool(p == "scripts/run"));
        base64::engine::general_purpose::STANDARD
            .decode(f["content_b64"].as_str().unwrap())
            .unwrap()
    };
    (
        body("SKILL.md"),
        body("scripts/run"),
        v["expected_tree_hash"].as_str().unwrap().to_string(),
    )
}

#[cfg(windows)]
fn unpack_the_vector(env: &crate::exec_bit::tests::Env) -> std::path::PathBuf {
    let (skill_md, run, _) = exec_without_shebang_vector();
    let work = Utf8PathBuf::from_path_buf(env.home.path().join("work")).unwrap();
    fs::create_dir_all(&work).unwrap();
    let archive = tar_with(&work, |b| {
        let mut h = tar::Header::new_gnu();
        h.set_size(run.len() as u64);
        h.set_mode(0o755);
        h.set_cksum();
        b.append_data(&mut h, "scripts/run", run.as_slice())
            .unwrap();
        add_file(b, "SKILL.md", &skill_md);
    });
    let dest = work.join("dest");
    unpack_cskill_archive(&archive, &dest).unwrap();
    dest.into_std_path_buf()
}

#[cfg(windows)]
#[test]
fn unpacked_skill_rehashes_to_the_registry_hash() {
    let env = crate::exec_bit::tests::Env::new(true);
    let dest = unpack_the_vector(&env);
    let (_, _, expected) = exec_without_shebang_vector();
    assert_eq!(
        crate::skill_tree::survey(&dest).unwrap().tree_hash,
        expected
    );
    let run = dest.join("scripts").join("run");
    assert!(crate::exec_bit::is_executable(
        &run,
        &fs::symlink_metadata(&run).unwrap()
    ));
}

#[cfg(windows)]
#[test]
fn repack_carries_the_recorded_bits() {
    let env = crate::exec_bit::tests::Env::new(true);
    let dest = unpack_the_vector(&env);
    let gz = crate::pack::pack_dir_to_tar_gz(&dest).unwrap();
    let mut ar = tar::Archive::new(flate2::read::GzDecoder::new(gz.as_slice()));
    let mut members: Vec<(Vec<u8>, u32)> = ar
        .entries()
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            (e.path_bytes().into_owned(), e.header().mode().unwrap())
        })
        .collect();
    members.sort();
    for (name, _) in &members {
        assert!(!name.contains(&b'\\'), "a member path holds '\\': {name:?}");
    }
    let mode_of = |n: &str| {
        members
            .iter()
            .find(|(m, _)| m.as_slice() == n.as_bytes())
            .unwrap_or_else(|| panic!("no member {n}: {members:?}"))
            .1
    };
    assert_eq!(mode_of("scripts/run") & 0o777, 0o755);
    assert_eq!(mode_of("SKILL.md") & 0o777, 0o644);
}

#[cfg(windows)]
#[test]
fn an_unpack_over_a_stale_row_ends_with_the_archives_bit() {
    let env = crate::exec_bit::tests::Env::new(true);
    let work = Utf8PathBuf::from_path_buf(env.home.path().join("work")).unwrap();
    let dest = work.join("dest");
    fs::create_dir_all(dest.join("scripts")).unwrap();
    let run = dest.join("scripts").join("run").into_std_path_buf();
    fs::write(&run, "old").unwrap();
    crate::exec_bit::set_executable(&run, true).unwrap();
    let archive = tar_with(&work, |b| {
        add_file(b, "scripts/run", b"echo plain\n");
        add_file(b, "SKILL.md", b"---\nname: x\n---\n");
    });
    unpack_cskill_archive(&archive, &dest).unwrap();
    assert_eq!(fs::read(&run).unwrap(), b"echo plain\n");
    assert!(!crate::exec_bit::is_executable(
        &run,
        &fs::symlink_metadata(&run).unwrap()
    ));
    assert_eq!(crate::exec_bit::recorded_row(&run), None);
}
