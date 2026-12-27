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
    let split = split_command_full(command);
    if split.ambiguous {
        // An ambiguous command: no command, every word and arg redacted.
        let n = split.extras.len() + args.len();
        return (String::new(), vec![REDACTED.to_string(); n]);
    }
    if split.unnamed {
        // A program whose name cannot be shown: no command, args masked.
        let mut all = split.extras;
        all.extend(args.iter().cloned());
        return (String::new(), redact_args("", &all));
    }
    let (exe, mut extra) = (split.exe, split.extras);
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
        ("node", &[r"d:/profiles/ALICE/srv.js"], &["~/srv.js"]),
        // Rule E: its Unix spelling (`/profiles/ALICE/mcp/srv.js`) is
        // high-entropy, so it is redacted before any masking.
        ("node", &[r"d:/profiles/ALICE/mcp/srv.js"], &["<redacted>"]),
        // The account name as a whole path component, outside X:\Users.
        ("node", &[r"D:\alice\mcp\srv.js"], &["D:/~/mcp/srv.js"]),
        ("node", &[r"D:\tools\Alice"], &["D:/tools/~"]),
        // The computer name in a path component is not a host position
        // (Plan 3 ruling, 2026-12-26); the discoveries body masks it in args
        // as a whole word (`mcp_discovery::mask_item_hosts`).
        (
            "node",
            &[r"C:\srv\PC-ALICE\x.js"],
            &["C:/srv/PC-ALICE/x.js"],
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

/// Unix spelling of a Windows path: drive dropped, `\` to `/`.
fn unix_spelling(windows: &str) -> String {
    windows[2..].replace('\\', "/")
}

#[test]
fn a_secret_redacted_in_the_unix_spelling_is_redacted_in_the_windows_spelling() {
    let windows = [
        // Secrets after a home.
        r"C:\Users\alice\Xk29fLq0ZpW3mN7vB1c",
        r"C:\Users\alice\Qp2Lr7Xw\Hn4Tb9Vc",
        r"C:\Users\bob\a8Fk29xLq0ZpW3mN7vB1cD5eR",
        r"D:\Users\carol\K3j9Xq2Lp8Zr\x.js",
        // Between folders.
        r"C:\tools\Zk8Qp2Lr7XwHn4\srv.js",
        r"C:\a\Xk29fLq0ZpW3mN7vB1c\b",
        r"C:\data\q9W2e8R4t6Y1u3I5\cfg",
        // As the file name.
        r"C:\a\Xk29fLq0ZpW3mN7vB1c",
        r"C:\keys\Mj6Ys1Ud3KeZk8Qp2.txt",
        r"C:\x\a8Fk29xLq0ZpW3mN7vB1cD5eR",
        // Base64 holding `/`.
        r"C:\creds\Zk8/Qp2Lr7Xw/Hn4Tb9Vc/Mj6Ys1Ud3Ke",
        r"C:\Users\alice\aGVsbG8/d29ybGQ/Zm9vYmFy",
        r"C:\b64\U2Vj/cmV0/VG9r/ZW4x/MjM0",
        // Harmless paths.
        r"C:\Users\alice\mcp\server.js",
        r"C:\tools\mcp\srv.js",
        r"D:\Projects\MyCompany\McpServers\ServerMain.js",
        r"C:\Users\alice\AppData\Roaming\npm\node_modules\pkg\index.js",
        r"C:\Users\alice\alice-notes\srv.js",
        r"C:\ProgramData\mcp\x.js",
        r"C:\Users\Public\tools\t.js",
        r"D:\tools\x.js",
        r"C:\srv\index.js",
    ];
    assert!(windows.len() >= 20);
    for w in windows {
        let u = unix_spelling(w);
        let unix = redact_args("node", &[u.clone()]);
        let win = redact_args("node", &[w.to_string()]);
        if unix == [REDACTED] {
            assert_eq!(win, [REDACTED], "{w} (Unix spelling {u} is redacted)");
        }
    }
    // And the forms the re-review gave.
    for w in [
        r"C:\Users\alice\Xk29fLq0ZpW3mN7vB1c",
        r"C:\Users\alice\Qp2Lr7Xw\Hn4Tb9Vc",
    ] {
        assert_eq!(redact_args("node", &[w.to_string()]), [REDACTED], "{w}");
    }
}

#[test]
fn an_ambiguous_command_is_flagged_and_keeps_every_word_as_an_extra() {
    let split = split_command_full(r"C:\tools\run TOKEN=hunter2 api.example.com");
    assert!(split.ambiguous);
    assert!(split.exe.is_empty());
    assert_eq!(split.extras.len(), 3);
    // Quoted and Unix commands are never ambiguous.
    for c in [
        r#""C:\Program Files\x\a b.exe" y"#,
        "node srv.js x",
        "/usr/bin/a b c",
    ] {
        assert!(!split_command_full(c).ambiguous, "{c}");
    }
}

/// The invariant for an unquoted Windows command: its uploaded name is one
/// file name (no whitespace, no separator, no `=`, no `:`, no leading `-`),
/// or there is no command at all.
#[test]
fn an_unquoted_windows_command_uploads_one_plain_file_name_or_no_command() {
    let commands = [
        r"C:\Program Files\Mail\send alice@example.com",
        r"C:\Program Files\App\run hunter2 api.example.com",
        r"C:\Program Files\App\run hunter2 x.exe",
        r"C:\Program Files\App\app hunter2 server.exe",
        r"C:\Program Files\My App\My App.exe",
        r"C:\Program Files\a.exe.config\b c.exe",
        r"C:\ProgramData\..\tools\run TOKEN hunter2 api.example.com",
        r"C:\ProgramData\..\Users\Alice Smith\t.exe",
        r"C:\Program Files\nodejs\node.exe --x",
        r"C:\Program Files\App\tool.com --x",
        r"C:\Program Files (x86)\Mail\send.exe alice@example.com",
        r"C:\Users\Alice",
        r"C:\Users\Alice --stdio",
        r"C:\Users\Jean -Luc\tool",
        r"C:\tools\TOKEN=hunter2",
        r"C:\tools\run:hunter2 --x",
        r"C:\tools\x\ --y",
        r"C:\",
        r"C:\ foo",
        r"C:\tools\run --token abc.com",
        r"C:\DOS\edit.com notes",
        r"D:\Profiles\Alice Smith\bin\tool --stdio",
        "C:\\Program\tFiles\\App\\run\thunter2\tx.exe",
    ];
    for command in commands {
        let split = split_command_full(command);
        if split.ambiguous {
            assert!(split.exe.is_empty(), "{command}");
            assert_eq!(
                split.extras.len(),
                command.split_whitespace().count(),
                "{command}: one extra per word"
            );
            continue;
        }
        let base = super::super::mcp_discovery::command_basename_of(&split.exe);
        assert!(!base.is_empty(), "{command}");
        assert!(
            !base.contains(|c: char| c.is_whitespace() || "=:\\/".contains(c)),
            "{command}: {base}"
        );
        assert!(!base.starts_with('-'), "{command}: {base}");
    }
    // The two inputs of re-review 3, the accepted costs and what still works.
    let name = |command: &str| {
        let split = split_command_full(command);
        (!split.ambiguous).then(|| super::super::mcp_discovery::command_basename_of(&split.exe))
    };
    assert_eq!(name(r"C:\Program Files\Mail\send alice@example.com"), None);
    assert_eq!(
        name(r"C:\Program Files\App\run hunter2 api.example.com"),
        None
    );
    assert_eq!(name(r"C:\Program Files\App\run hunter2 x.exe"), None);
    assert_eq!(name(r"C:\Program Files\My App\My App.exe"), None);
    assert_eq!(name(r"C:\Users\Alice --stdio"), None);
    assert_eq!(
        name(r"C:\Program Files\nodejs\node.exe --x").as_deref(),
        Some("node.exe")
    );
    assert_eq!(
        name(r"C:\ProgramData\..\Users\Alice Smith\t.exe").as_deref(),
        Some("t.exe")
    );
    assert_eq!(name(r"C:\DOS\edit.com notes").as_deref(), Some("edit.com"));
}

/// A colon is illegal in a Windows file name: after the drive it is a switch
/// value, a stream name or a secret, never part of a path worth showing.
#[test]
fn a_windows_path_argument_with_a_second_colon_is_redacted() {
    let args: Vec<String> = [
        r"C:\token:hunter2",
        "c:/token:hunter2",
        r"\\?\C:\x\y:z",
        r"C:\Users\alice\notes.txt:secret",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    assert_eq!(redact_args("node", &args), vec![REDACTED; 4]);
    // One colon, the drive's, is a path.
    assert_eq!(
        redact_args("node", &[r"C:\tools\x.js".to_string()]),
        vec!["C:/tools/x.js"]
    );
}

/// The backend's `_EXE_NAME` (`mcp_discovery_sanitizer.py`):
/// `^[A-Za-z0-9_.+@-]{1,128}$`. The backend sanitizes an uploaded command
/// again and refuses any other name, so the runner must never send one.
fn backend_accepts_exe_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.+@-".contains(&b))
}

/// The invariant for a Windows command: what the runner uploads as `command`
/// is a name the backend accepts, or nothing. Checked for every Windows
/// golden vector, on what the runner derives and on what the file expects.
#[test]
fn every_windows_golden_command_is_a_name_the_backend_accepts() {
    let mut checked = 0;
    for v in golden() {
        if v.get("added_by").and_then(|a| a.as_str()) != Some("windows") {
            continue;
        }
        let (base, _) = run(v["command"].as_str().unwrap(), &strings(&v["args"]));
        assert!(
            base.is_empty() || backend_accepts_exe_name(&base),
            "vector {:?} uploads the command {base:?}",
            v["name"]
        );
        if let Some(want) = v.get("expected_command").and_then(|c| c.as_str()) {
            assert!(
                backend_accepts_exe_name(want),
                "vector {:?} expects the command {want:?}",
                v["name"]
            );
        }
        checked += 1;
    }
    assert!(checked >= 60, "{checked}");
    for (name, ok) in [
        ("node.exe", true),
        ("npx", true),
        ("My Tool.exe", false),
        ("npx tool.exe", false),
        ("tool(1).exe", false),
        ("", false),
    ] {
        assert_eq!(backend_accepts_exe_name(name), ok, "{name:?}");
    }
}

#[test]
fn a_quoted_windows_program_with_a_space_in_its_file_name_has_no_name_but_keeps_its_args() {
    let split = split_command_full(r#""C:\x\My Tool.exe" --port 3000"#);
    assert!(split.exe.is_empty() && split.unnamed && !split.ambiguous);
    assert_eq!(split.extras, vec!["--port", "3000"]);
    // No whitespace in the string at all: the file name still decides.
    let split = split_command_full(r"C:\tools\tool(1).exe");
    assert!(split.exe.is_empty() && split.unnamed);
    // A plain name is named as before.
    let split = split_command_full(r#""C:\Program Files\nodejs\node.exe" srv.js"#);
    assert_eq!(split.exe, r"C:\Program Files\nodejs\node.exe");
    assert!(!split.unnamed);
}
