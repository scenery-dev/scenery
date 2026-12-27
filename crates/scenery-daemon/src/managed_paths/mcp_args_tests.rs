#![allow(clippy::unwrap_used)]

use super::*;

fn golden() -> Vec<serde_json::Value> {
    let v: serde_json::Value = serde_json::from_str(include_str!("mcp_args_golden.json")).unwrap();
    v["vectors"].as_array().unwrap().clone()
}

fn strings(v: &serde_json::Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_string())
        .collect()
}

/// What the runner does to a config entry's `command` + `args`.
fn run(command: &str, args: &[String]) -> (String, Vec<String>) {
    let (exe, mut extra) = split_command(command);
    if exe.is_empty() {
        // No usable executable: the runner sends neither command nor args.
        return (String::new(), Vec::new());
    }
    extra.extend(args.iter().cloned());
    let base = super::super::mcp_discovery::command_basename_of(&exe);
    let out = redact_args(&base, &extra);
    (base, out)
}

#[test]
fn golden_vectors_match_exactly() {
    let vectors = golden();
    assert!(vectors.len() >= 15);
    for v in vectors {
        let (base, got) = run(v["command"].as_str().unwrap(), &strings(&v["args"]));
        assert_eq!(got, strings(&v["expected"]), "vector {:?}", v["name"]);
        match v.get("expected_command") {
            Some(serde_json::Value::String(want)) => {
                assert_eq!(&base, want, "vector {:?} expected_command", v["name"]);
            }
            // null: no usable command
            Some(serde_json::Value::Null) => {
                assert!(
                    base.is_empty(),
                    "vector {:?} expected no command",
                    v["name"]
                );
            }
            _ => {}
        }
    }
}

#[test]
fn golden_field_vectors_match_exactly() {
    let v: serde_json::Value = serde_json::from_str(include_str!("mcp_args_golden.json")).unwrap();
    let fields = v["field_vectors"].as_array().unwrap();
    assert!(fields.len() >= 14);
    for f in fields {
        assert_eq!(
            mask_secret_text(f["input"].as_str().unwrap()),
            f["expected"].as_str().unwrap(),
            "field vector {:?}",
            f["name"]
        );
    }
}

#[test]
fn no_golden_expected_value_contains_a_secret_input() {
    for v in golden() {
        for secret in [
            "opaque", "tok@", "TOKEN=x", "sk-ant", "SECRET", "pw", "ghp_abc", "=abc",
        ] {
            // Inputs whose expected output legitimately keeps the word are not secrets.
            let expected = strings(&v["expected"]).join(" ");
            assert!(
                !expected.contains(secret) || secret == "pw" && expected.contains("pwd"),
                "vector {:?} leaks {secret}: {expected}",
                v["name"]
            );
        }
    }
}

#[test]
fn windows_paths_are_recognised_by_shape_only() {
    assert_eq!(windows_path(r"C:\x"), Some(WindowsPath::Drive(r"C:\x")));
    assert_eq!(windows_path("c:/x"), Some(WindowsPath::Drive("c:/x")));
    assert_eq!(windows_path(r"\\?\D:\x"), Some(WindowsPath::Drive(r"D:\x")));
    assert_eq!(windows_path(r"\\?\UNC\s\sh"), Some(WindowsPath::Unc));
    assert_eq!(windows_path(r"\\s\sh"), Some(WindowsPath::Unc));
    for not_windows in ["C:", "C:x", "/Users/a", "//Users/a", "node", r"a\b", "~/x"] {
        assert_eq!(windows_path(not_windows), None, "{not_windows}");
    }
}

#[test]
fn a_unc_path_is_redacted_without_a_unc_home() {
    let home = std::path::Path::new(if cfg!(windows) {
        r"C:\Users\alice"
    } else {
        "/Users/alice"
    });
    for unc in [
        r"\\fs01\share\t.js",
        r"\\?\UNC\fs01\share\t.js",
        r"\\.\pipe\x",
    ] {
        let kind = windows_path(unc).unwrap();
        assert_eq!(mask_windows_path(unc, kind, Some(home)), REDACTED, "{unc}");
        assert_eq!(mask_windows_path(unc, kind, None), REDACTED, "{unc}");
    }
}

#[cfg(windows)]
#[test]
fn a_unc_path_under_the_unc_home_is_masked() {
    let home = std::path::Path::new(r"\\fs01\home\alice");
    let cases = [
        (r"\\fs01\home\alice\mcp\x.js", "~/mcp/x.js"),
        (r"\\FS01\Home\Alice\x.js", "~/x.js"),
        (r"\\?\UNC\fs01\home\alice\x.js", "~/x.js"),
        (r"\\fs01\home\alice", "~"),
        (r"\\fs01\home\bob\x.js", REDACTED),
        (r"\\fs01\home\alice\..\bob\x.js", REDACTED),
    ];
    for (input, want) in cases {
        let kind = windows_path(input).unwrap();
        assert_eq!(mask_windows_path(input, kind, Some(home)), want, "{input}");
    }
}

#[cfg(windows)]
#[test]
fn a_windows_home_outside_users_is_masked() {
    let home = std::path::Path::new(r"D:\Profiles\Alice");
    let input = r"d:\profiles\alice\mcp\x.js";
    let kind = windows_path(input).unwrap();
    assert_eq!(mask_windows_path(input, kind, Some(home)), "~/mcp/x.js");
}

#[test]
fn a_unix_command_string_splits_as_before() {
    let cases: [(&str, &str, &[&str]); 5] = [
        ("node", "node", &[]),
        ("  node  ", "node", &[]),
        ("TOKEN=x node srv.js", "node", &["TOKEN=x", "srv.js"]),
        ("\"/opt/my app/node\" x", "\"/opt/my", &["app/node\"", "x"]),
        ("/usr/bin/sshpass -p pw", "/usr/bin/sshpass", &["-p", "pw"]),
    ];
    for (command, exe, extras) in cases {
        let (e, x) = split_command(command);
        assert_eq!(
            (e.as_str(), x),
            (exe, extras.iter().map(|s| s.to_string()).collect())
        );
    }
    assert_eq!(
        split_command("A=1 B=2"),
        (String::new(), vec!["A=1".into(), "B=2".into()])
    );
    assert_eq!(split_command("   "), ("   ".to_string(), Vec::new()));
}

#[test]
fn output_has_one_element_per_input_element() {
    let args: Vec<String> = ["-y", "pkg", "--token", "t", "-pX", "a b"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    // `--token t` is two inputs and two outputs; `-pX` and `a b` one each.
    assert_eq!(redact_args("npx", &args).len(), args.len());
}

#[test]
fn p_is_not_a_benign_flag() {
    assert!(!BENIGN_FLAGS.contains(&"-p"));
    assert_eq!(
        redact_args("mysql", &["-p".into(), "hunter2".into()]),
        vec!["-p", REDACTED]
    );
}

#[test]
fn a_command_string_is_split_and_redacted_like_args() {
    let (exe, extra) = split_command("npx -y pkg --api-key sk-ant-abcdefghijklmnopqrstuvwx");
    assert_eq!(exe, "npx");
    assert_eq!(extra.len(), 4);
    let (exe, extra) = split_command("/usr/local/bin/node");
    assert_eq!((exe.as_str(), extra.len()), ("/usr/local/bin/node", 0));
}

#[test]
fn package_refs_split_for_the_registry_fetch() {
    let p = package_of("npx", "@modelcontextprotocol/server-everything@1.2.3").unwrap();
    assert_eq!(
        (p.ecosystem.as_str(), p.name.as_str(), p.version.as_deref()),
        (
            "npm",
            "@modelcontextprotocol/server-everything",
            Some("1.2.3")
        )
    );
    let p = package_of("npx", "@scope/unpinned").unwrap();
    assert_eq!((p.name.as_str(), p.version), ("@scope/unpinned", None));
    let p = package_of("uvx", "mcp-server-git==0.6.2").unwrap();
    assert_eq!(
        (p.ecosystem.as_str(), p.name.as_str(), p.version.as_deref()),
        ("pypi", "mcp-server-git", Some("0.6.2"))
    );
    let p = package_of("docker", "ghcr.io/org/img:1.4").unwrap();
    assert_eq!(
        (p.ecosystem.as_str(), p.name.as_str(), p.version.as_deref()),
        ("docker", "ghcr.io/org/img", Some("1.4"))
    );
    let p = package_of("docker", "localhost:5000/img").unwrap();
    assert_eq!((p.name.as_str(), p.version), ("localhost:5000/img", None));
    assert!(package_of("node", "x").is_none());
}

fn device_context() -> scenery_core::mask_context::MaskContext {
    scenery_core::mask_context::MaskContext {
        homes: vec![r"D:\Profiles\alice".to_string()],
        user_names: vec!["alice".to_string(), "al".to_string()],
        host_names: vec!["PC-ALICE".to_string()],
    }
}

fn upload(command: &str, args: &[&str]) -> Vec<String> {
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    redact_args_for_upload(command, &args)
}

#[test]
fn the_upload_path_masks_this_devices_home_host_and_account_name() {
    let _env = crate::managed_paths::ENV_MUTEX
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _ctx = scenery_core::mask_context::MaskContext::set_for_test(device_context());
    let cases: &[(&str, &[&str], &[&str])] = &[
        // A redirected profile, in any spelling.
        (
            "node",
            &[r"D:\Profiles\alice\mcp\srv.js"],
            &["~/mcp/srv.js"],
        ),
        (
            "node",
            &[r"d:/profiles/ALICE/mcp/srv.js"],
            &["~/mcp/srv.js"],
        ),
        // The account name as a whole path component, outside X:\Users.
        ("node", &[r"D:\alice\mcp\srv.js"], &["D:/~/mcp/srv.js"]),
        ("node", &[r"D:\tools\Alice"], &["D:/tools/~"]),
        // The computer name.
        (
            "node",
            &[r"C:\ProgramData\PC-ALICE\x.js"],
            &["C:/ProgramData/<host>/x.js"],
        ),
        // A --from path value is a path too.
        ("uvx", &[r"--from=D:\alice\pkg"], &["--from=D:/~/pkg"]),
        // Never a longer word, a short name, a package, a flag value or a key.
        (
            "node",
            &[r"C:\tools\alice-notes\srv.js"],
            &["C:/tools/alice-notes/srv.js"],
        ),
        ("node", &[r"C:\tools\al\x.js"], &["C:/tools/al/x.js"]),
        ("npx", &["-y", "alice-notes"], &["-y", "alice-notes"]),
        ("node", &["--name", "alice"], &["--name", "<redacted>"]),
        ("node", &["ALICE=1"], &["ALICE=<redacted>"]),
    ];
    for (command, args, want) in cases {
        assert_eq!(&upload(command, args), want, "{command} {args:?}");
    }
}

#[test]
fn the_upload_path_leaves_unix_paths_as_the_golden_rules_give_them() {
    let _env = crate::managed_paths::ENV_MUTEX
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _ctx = scenery_core::mask_context::MaskContext::set_for_test(
        scenery_core::mask_context::MaskContext {
            homes: vec!["/Users/alice".to_string()],
            user_names: vec!["alice".to_string()],
            host_names: Vec::new(),
        },
    );
    for args in [
        &["/home/linuxbrew/.linuxbrew/bin/node"][..],
        &["/Users/Shared/x"],
        &["/opt/alice/x"],
    ] {
        let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        if cfg!(windows) {
            continue;
        }
        assert_eq!(
            redact_args_for_upload("node", &owned),
            redact_args("node", &owned),
            "{args:?}"
        );
    }
}

#[test]
fn the_upload_path_masks_the_computer_name_in_every_argument() {
    let _env = crate::managed_paths::ENV_MUTEX
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _ctx = scenery_core::mask_context::MaskContext::set_for_test(device_context());
    let cases: &[(&str, &[&str], &[&str])] = &[
        (
            "node",
            &["srv.js", "http://PC-ALICE:3000/mcp"],
            &["<redacted>", "http://<host>:3000"],
        ),
        (
            "node",
            &["file://PC-ALICE/c$/Users/alice/x"],
            &["file://<host>"],
        ),
        (
            "uvx",
            &["--from=git+https://pc-alice/x"],
            &["--from=git+https://<host>"],
        ),
        // A longer word holding the name stays.
        ("npx", &["-y", "pc-alice-tools"], &["-y", "pc-alice-tools"]),
    ];
    for (command, args, want) in cases {
        assert_eq!(&upload(command, args), want, "{command} {args:?}");
    }
}

#[test]
fn a_command_basename_never_holds_a_flag_word() {
    for command in [
        r#""C:\tools\My -Tool.exe" x"#,
        r"C:\tools\run -x --y",
        r"C:\Python312\python -m srv --password hunter2 --host api.example.com",
    ] {
        let (exe, _) = split_command(command);
        let base = super::super::mcp_discovery::command_basename_of(&exe);
        assert!(
            !base.split_whitespace().any(|w| w.starts_with('-')),
            "{command}: {base}"
        );
    }
}
