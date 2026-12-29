#![allow(clippy::unwrap_used)]
use super::*;
use serde_json::json;

fn win_ctx() -> MaskContext {
    MaskContext {
        homes: vec![r"C:\Users\Alice Smith".into(), r"C:\Users\ALICES~1".into()],
        user_names: vec!["alice".into(), "Alice Smith".into()],
        host_names: vec!["DESKTOP-7Q2".into()],
    }
}

/// A home outside `C:\Users` whose account name has a space.
fn profiles_ctx() -> MaskContext {
    MaskContext {
        homes: vec![r"D:\Profiles\Jean -Luc".into()],
        user_names: vec!["Jean -Luc".into()],
        host_names: vec!["PC-JEAN".into()],
    }
}

/// Registers the guard's log call sites once, before any test uses them: a
/// call site that one test thread registers while another has set a
/// subscriber may cache "never" for it, and the captured log is empty.
fn setup() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let mut warm = json!({"x": "C%3A%5CUsers%5Cbob"});
        let _ = guard_value("t", &mut warm, &MaskContext::default(), &[]);
        let _ = guard_text("t", "C%3A%5CUsers%5Cbob", &MaskContext::default(), false);
    });
}

fn gv(
    what: &'static str,
    body: &mut serde_json::Value,
    ctx: &MaskContext,
    keeps: &[Keep],
) -> Guarded {
    setup();
    guard_value(what, body, ctx, keeps)
}

fn gt(what: &'static str, text: &str, ctx: &MaskContext, free: bool) -> String {
    setup();
    guard_text(what, text, ctx, free)
}

/// Runs `f` with every log line written to a buffer, and returns the buffer.
fn capture_logs(f: impl FnOnce()) -> String {
    #[derive(Clone, Default)]
    struct Buf(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for Buf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    setup();
    let buf = Buf::default();
    let out = buf.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || out.clone())
        .with_ansi(false)
        .finish();
    // With a single scoped subscriber alive, tracing works out a call site's
    // interest from the default of whichever thread asks, so another test
    // thread could turn this one's events off. A second dispatcher makes it
    // ask every live dispatcher instead.
    let _second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    tracing::subscriber::with_default(subscriber, || {
        tracing::callsite::rebuild_interest_cache();
        f()
    });
    let bytes = buf.0.lock().unwrap().clone();
    String::from_utf8(bytes).unwrap()
}

// ── The brief's tests (guard_json is the Windows-only entry point) ──────────

#[cfg(windows)]
#[test]
fn masked_body_passes_unchanged_after_masking() {
    setup();
    let mut v = json!({"p": r"C:\Users\Alice Smith\x"});
    let g = guard_json("t", &mut v, &win_ctx());
    assert_eq!(v, json!({"p": "~/x"}));
    assert!(g.cut.is_empty());
}

#[cfg(windows)]
#[test]
fn tool_names_keep_the_account_name() {
    setup();
    let mut v = json!({"name": "alice-notes", "slug": "alice"});
    let g = guard_json("t", &mut v, &win_ctx());
    assert_eq!(v, json!({"name": "alice-notes", "slug": "alice"}));
    assert!(g.cut.is_empty());
}

#[cfg(windows)]
#[test]
fn leftover_name_in_free_text_is_cut_and_logged() {
    setup();
    // Not a whole word: masking keeps it and the guard lets it pass.
    let mut v = json!({"error": "x-alice-y failed"});
    assert!(guard_json("t", &mut v, &win_ctx()).cut.is_empty());
    assert_eq!(v, json!({"error": "x-alice-y failed"}));
    // A whole word: masking hides it.
    let mut v = json!({"error": "ALICE failed"});
    assert!(guard_json("t", &mut v, &win_ctx()).cut.is_empty());
    assert_eq!(v, json!({"error": "~ failed"}));
    // A home spelled the way masking misses (percent-encoded) is cut.
    let mut v = json!({"error": "open C%3A%5CUsers%5CAlice%20Smith%5Cx failed"});
    let mut g = Guarded::default();
    let logs = capture_logs(|| g = guard_json("crash report upload", &mut v, &win_ctx()));
    assert_eq!(v["error"], CUT_TEXT);
    assert_eq!(g.cut, vec!["/error".to_string()]);
    assert!(logs.contains("/error"), "{logs}");
    assert!(logs.contains("crash report upload"), "{logs}");
    assert!(!logs.to_lowercase().contains("alice"), "{logs}");
}

// Windows: on Windows the guard does its work; this pins the Unix no-op (Plan 3).
#[cfg(unix)]
#[test]
fn unix_bodies_are_never_touched() {
    let mut v = json!({"p": "/Users/adam/x"});
    let before = v.clone();
    assert_eq!(
        guard_json(
            "t",
            &mut v,
            &MaskContext::for_home(std::path::Path::new("/Users/adam"))
        ),
        Guarded::default()
    );
    assert_eq!(v, before);
}

// Windows: on Windows these fields are masked and cut; this pins the Unix no-op (Plan 3).
#[cfg(unix)]
#[test]
fn unix_text_fields_are_never_touched() {
    let ctx = win_ctx();
    let leaky = r"C%3A%5CUsers%5Calice ALICE DESKTOP-7Q2";
    assert_eq!(guard_free_text("t", leaky, &ctx), leaky);
    assert_eq!(guard_path_text("t", leaky, &ctx), leaky);
    let mut v = json!({"error": leaky, "slug": "DESKTOP-7Q2", "files": {leaky: 1}});
    let before = v.clone();
    let keeps = vec![Keep::Name("/slug".into())];
    assert_eq!(
        guard_json_keeping("t", &mut v, &ctx, &keeps),
        Guarded::default()
    );
    assert_eq!(v, before);
}

// ── The rules, through the platform-independent core (any host) ─────────────

#[test]
fn masking_then_guard_on_a_windows_context() {
    let mut v = json!({"p": r"C:\Users\Alice Smith\x", "name": "alice-notes", "slug": "alice"});
    let g = gv("t", &mut v, &win_ctx(), &[]);
    assert_eq!(
        v,
        json!({"p": "~/x", "name": "alice-notes", "slug": "alice"})
    );
    assert!(g.cut.is_empty());
}

#[test]
fn percent_encoded_home_is_cut() {
    let mut v = json!({"a": {"b": ["ok", "C%3A%5CUsers%5Calice%5Cx"]}});
    let g = gv("t", &mut v, &win_ctx(), &[]);
    assert_eq!(g.cut, vec!["/a/b/1".to_string()]);
    assert_eq!(v, json!({"a": {"b": ["ok", CUT_TEXT]}}));
    assert!(leaks("C%3a%5cusers%5calice", &win_ctx(), false));
}

#[test]
fn doubled_mixed_and_file_url_spellings_are_masked_not_cut() {
    for s in [
        r"C:\\Users\\Alice Smith\\x",
        r"C:/\Users//Alice Smith\/x",
        "file:///C:/Users/Alice Smith/x",
        r"\\?\C:\Users\Alice Smith\x",
    ] {
        let mut v = json!({ "p": s });
        let g = gv("t", &mut v, &win_ctx(), &[]);
        assert!(g.cut.is_empty(), "{s} -> {v}");
        let out = v["p"].as_str().unwrap().to_lowercase();
        assert!(!out.contains("alice"), "{s} -> {out}");
    }
}

#[test]
fn leaks_sees_every_spelling_of_a_home() {
    let ctx = profiles_ctx();
    for s in [
        r"D:\Profiles\Jean -Luc\x",
        r"d:/profiles//JEAN -LUC",
        r"D:\\Profiles\\Jean -Luc\\bin",
        "file:///D:/Profiles/Jean -Luc/x",
        r"\\?\D:\Profiles\Jean -Luc",
        "D%3A%5CProfiles%5CJean%20-Luc",
    ] {
        assert!(leaks(s, &ctx, false), "{s}");
    }
    // Another person's folder next to it is not this home.
    assert!(!leaks(r"D:\Profiles\Jean -Lucas\x", &ctx, false));
    assert!(!leaks("~/x", &ctx, false));
}

#[test]
fn a_home_cut_at_its_space_is_a_leak() {
    // Arguments split at the space leave `D:\Profiles\Jean` behind.
    let ctx = profiles_ctx();
    assert!(leaks(r"D:\Profiles\Jean", &ctx, false));
    assert!(leaks(r#""D:\Profiles\Jean" -Luc\bin"#, &ctx, false));
    assert!(!leaks(r"D:\Profiles\Jeanne\x", &ctx, false));
}

#[test]
fn a_command_name_that_is_part_of_the_account_name_passes() {
    // `Jean` alone is not the account name `Jean -Luc`, and a command's file
    // name is not free text: the guard cannot tell it from any other word, so
    // it is sent. What it does catch is the home it came from.
    let ctx = profiles_ctx();
    let mut v = json!({"detail": {
        "command_basename": "Jean",
        "command": r"D:\Profiles\Jean",
    }});
    let g = gv("t", &mut v, &ctx, &[]);
    assert_eq!(v["detail"]["command_basename"], "Jean");
    assert_eq!(g.cut, vec!["/detail/command".to_string()]);
    // Even as free text a part of the name is not a whole name.
    assert!(!leaks("Jean failed", &ctx, true));
    assert!(leaks("jean -luc failed", &ctx, true));
}

#[test]
fn users_folders_that_name_no_person_pass() {
    let ctx = MaskContext::default();
    assert!(!leaks(r"C:\Users\Public\Documents", &ctx, false));
    assert!(!leaks(r"C:\Users\Default User\x", &ctx, false));
    assert!(!leaks(r"C:\Users\", &ctx, false));
    assert!(!leaks("C:/Users/~/x", &ctx, false));
    assert!(leaks(r"C:\Users\bob\x", &ctx, false));
    assert!(leaks(r"\\pc\c$\Users\bob\x", &ctx, false));
    assert!(leaks(r"C:\Users\Public\..\bob", &ctx, false));
    assert!(leaks("C%3A%2FUsers%2Fbob", &ctx, false));
    // Not a drive: a URL path.
    assert!(!leaks("https://api.github.com/users/bob", &ctx, false));
}

#[test]
fn sids_of_both_kinds_are_leaks() {
    let ctx = MaskContext::default();
    assert!(leaks(
        "S-1-5-21-1004336348-1177238915-682003330-1001",
        &ctx,
        false
    ));
    assert!(leaks("pipe s-1-5-21-1-2-3", &ctx, false));
    assert!(leaks("S-1-12-1-1234-5678-9012-3456", &ctx, false));
    assert!(leaks("S%2D1%2D5%2D21%2D1%2D2%2D3", &ctx, false));
    assert!(!leaks("S-1-5-18", &ctx, false));
    assert!(!leaks("<sid>", &ctx, false));
}

#[test]
fn computer_name_is_a_leak_as_a_host_and_account_name_only_in_free_text() {
    let ctx = win_ctx();
    assert!(!leaks("built on desktop-7q2", &ctx, false));
    assert!(leaks("built on desktop-7q2", &ctx, true));
    assert!(leaks(r"see \\desktop-7q2\x", &ctx, false));
    assert!(!leaks(r"see \\desktop-7q2x\x", &ctx, false));
    assert!(!leaks("alice", &ctx, false));
    assert!(leaks("alice", &ctx, true));
    assert!(leaks("Alice Smith said", &ctx, true));
    assert!(!leaks("x-alice-y", &ctx, true));
    // What masking writes is never a leak, whatever the names are.
    let odd = MaskContext {
        homes: vec![],
        user_names: vec!["sid".into()],
        host_names: vec!["host".into()],
    };
    assert!(!leaks("<host> and <sid>", &odd, true));
    assert!(!leaks("host", &odd, false));
    assert!(!leaks("on host", &odd, false));
    assert!(leaks("http://host/x", &odd, false));
}

#[test]
fn the_computer_name_is_masked_outside_free_text_and_cut_when_encoded() {
    let mut v = json!({"url": "http://DESKTOP-7Q2:8080/x", "u": "http://DESKTOP%2D7Q2/"});
    let g = gv("t", &mut v, &win_ctx(), &[]);
    assert_eq!(v["url"], "http://<host>:8080/x");
    assert_eq!(g.cut, vec!["/u".to_string()]);
}

// ── Keeps: the server's identity, the user's own bytes ──────────────────────

fn mcp_body() -> serde_json::Value {
    json!({"device_id": "d", "items": [
        {"kind": "skill", "slug": "desktop-7q2", "source_path": r"C:\Users\Alice Smith\.claude\skills\desktop-7q2",
         "detail": null},
        {"kind": "mcp", "slug": "claude-code:fs@DESKTOP-7Q2",
         "source_path": "~/.claude.json#fs@DESKTOP-7Q2",
         "detail": {"server_key": "fs@DESKTOP-7Q2", "command": "DESKTOP-7Q2-tool",
                    "url": "http://DESKTOP-7Q2/x"}},
    ]})
}

#[test]
fn an_mcp_servers_name_keeps_the_computer_name() {
    let mut v = mcp_body();
    let keeps = mcp_item_keeps(&v, "/items");
    assert_eq!(
        keeps,
        vec![
            Keep::Name("/items/1/slug".into()),
            Keep::Name("/items/1/detail/server_key".into()),
            Keep::NameAfterHash {
                pointer: "/items/1/source_path".into(),
                key: "fs@DESKTOP-7Q2".into()
            },
        ]
    );
    let g = gv("t", &mut v, &win_ctx(), &keeps);
    assert!(g.cut.is_empty(), "{:?}", g.cut);
    let item = &v["items"][1];
    assert_eq!(item["slug"], "claude-code:fs@DESKTOP-7Q2");
    assert_eq!(item["detail"]["server_key"], "fs@DESKTOP-7Q2");
    assert_eq!(item["source_path"], "~/.claude.json#fs@DESKTOP-7Q2");
    // A URL host still has it masked; a skill's slug keeps it.
    assert_eq!(item["detail"]["url"], "http://<host>/x");
    assert_eq!(v["items"][0]["slug"], "desktop-7q2");
}

#[test]
fn a_kept_name_still_has_homes_and_sids_masked_and_cut() {
    let mut v = json!({"items": [
        {"kind": "mcp", "slug": r"cc:C:\Users\alice\srv",
         "source_path": r"C:\Users\alice\.claude.json#S-1-5-21-1-2-3-1001",
         "detail": {"server_key": "S-1-5-21-1-2-3-1001"}},
        {"kind": "mcp", "slug": "cc:C%3A%5CUsers%5Calice",
         "source_path": "~/.claude.json#C%3A%5CUsers%5Calice",
         "detail": {"server_key": "C%3A%5CUsers%5Calice"}},
    ]});
    let keeps = mcp_item_keeps(&v, "/items");
    let mut g = gv("t", &mut v, &win_ctx(), &keeps);
    g.cut.sort();
    assert_eq!(v["items"][0]["slug"], "cc:~/srv");
    assert_eq!(v["items"][0]["detail"]["server_key"], "<sid>");
    assert_eq!(v["items"][0]["source_path"], "~/.claude.json#<sid>");
    assert_eq!(
        g.cut,
        vec![
            "/items/1/detail/server_key".to_string(),
            "/items/1/slug".to_string(),
            "/items/1/source_path".to_string(),
        ]
    );
}

#[test]
fn the_config_path_before_the_key_is_not_kept() {
    let mut v = json!({"items": [{"kind": "mcp", "slug": "cc:k",
        "source_path": r"\\DESKTOP-7Q2\share\.claude.json#k", "detail": {"server_key": "k"}}]});
    let keeps = mcp_item_keeps(&v, "/items");
    let g = gv("t", &mut v, &win_ctx(), &keeps);
    assert!(g.cut.is_empty());
    assert_eq!(
        v["items"][0]["source_path"],
        r"\\<host>\share\.claude.json#k"
    );
}

#[test]
fn as_is_values_are_not_rewritten_and_words_are_free_text() {
    let mut v = json!({"content_b64": "QzpcVXNlcnNcYWxpY2U=/Users/x", "device": {
        "hostname": "DESKTOP-7Q2", "os_username": "alice"}});
    let keeps = vec![
        Keep::AsIs("/content_b64".into()),
        Keep::AsIs("/device/hostname".into()),
        Keep::Words("/device/os_username".into()),
    ];
    let g = gv("t", &mut v, &win_ctx(), &keeps);
    assert!(g.cut.is_empty());
    assert_eq!(v["content_b64"], "QzpcVXNlcnNcYWxpY2U=/Users/x");
    assert_eq!(v["device"]["hostname"], "DESKTOP-7Q2");
    assert_eq!(v["device"]["os_username"], "~");
}

#[test]
fn text_fields_are_masked_then_cut() {
    let ctx = win_ctx();
    assert_eq!(gt("t", r"C:\Users\Alice Smith\x", &ctx, false), "~/x");
    assert_eq!(gt("t", "ALICE failed", &ctx, true), "~ failed");
    assert_eq!(gt("t", "alice", &ctx, false), "alice");
    assert_eq!(gt("t", "C%3A%5CUsers%5Calice", &ctx, false), CUT_TEXT);
}

#[test]
fn pointers_escape_slash_and_tilde() {
    let mut v = json!({"a/b": {"c~d": "C%3A%5CUsers%5Cbob"}});
    let g = gv("t", &mut v, &MaskContext::default(), &[]);
    assert_eq!(g.cut, vec!["/a~1b/c~0d".to_string()]);
}

#[test]
fn a_long_body_is_guarded_in_linear_time() {
    // 200k separators and drive letters: a rescan per position would take
    // minutes; the guard reads it a few times over.
    let ctx = win_ctx();
    let text = r"C:\\Users\\".repeat(20_000) + &r"C:/".repeat(20_000);
    let mut v = json!({ "error": text });
    let start = std::time::Instant::now();
    let _ = gv("t", &mut v, &ctx, &[]);
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn a_cut_is_logged_with_the_pointer_never_the_value() {
    let mut v = json!({"items": [{"error": "C%3A%5CUsers%5Calice", "token": "x"}]});
    let mut g = Guarded::default();
    let logs = capture_logs(|| g = gv("audit upload", &mut v, &win_ctx(), &[]));
    assert_eq!(g.cut, vec!["/items/0/error".to_string()]);
    assert_eq!(logs.lines().count(), 1, "{logs}");
    assert!(logs.contains("WARN"), "{logs}");
    assert!(logs.contains("audit upload"), "{logs}");
    assert!(logs.contains("/items/0/error"), "{logs}");
    assert!(!logs.to_lowercase().contains("alice"), "{logs}");
    assert!(!logs.contains("%5C"), "{logs}");
}

// Windows: there the body is rebuilt from guarded JSON; this pins that macOS
// and Linux send exactly what `.json(body)` sends (Plan 3).
#[cfg(unix)]
#[test]
fn unix_request_bodies_are_byte_identical() {
    #[derive(serde::Serialize)]
    struct Body<'a> {
        zeta: &'a str,
        alpha: &'a str,
        error: &'a str,
    }
    let body = Body {
        zeta: "/Users/adam/x",
        alpha: "C%3A%5CUsers%5Calice",
        error: "DESKTOP-7Q2 S-1-5-21-1-2-3",
    };
    let url = "http://127.0.0.1:9/x";
    let blocking = reqwest::blocking::Client::new();
    let plain = blocking.post(url).json(&body).build().unwrap();
    let guarded = blocking
        .post(url)
        .guarded_json_keeping("t", &body, |_| panic!("keeps are never read on Unix"))
        .build()
        .unwrap();
    assert_eq!(
        plain.body().unwrap().as_bytes(),
        guarded.body().unwrap().as_bytes()
    );
    assert_eq!(plain.headers(), guarded.headers());
    let client = reqwest::Client::new();
    let plain = client.post(url).json(&body).build().unwrap();
    let guarded = client.post(url).guarded_json("t", &body).build().unwrap();
    assert_eq!(
        plain.body().unwrap().as_bytes(),
        guarded.body().unwrap().as_bytes()
    );
    let bytes = serde_json::to_vec(&body).unwrap();
    assert_eq!(
        guard_json_bytes("t", bytes.clone(), |_| panic!("never read on Unix")),
        Some(bytes)
    );
}

#[cfg(windows)]
#[test]
fn windows_request_bodies_are_guarded_with_the_current_context() {
    setup();
    let _one = context_lock();
    let _ctx = MaskContext::set_for_test(win_ctx());
    let body = json!({"p": r"C:\Users\Alice Smith\x", "e": "C%3A%5CUsers%5Calice",
        "items": [{"kind": "mcp", "slug": "cc:DESKTOP-7Q2", "detail": {"server_key": "DESKTOP-7Q2"},
                   "source_path": "~/.claude.json#DESKTOP-7Q2"}]});
    let url = "http://127.0.0.1:9/x";
    let req = reqwest::blocking::Client::new()
        .post(url)
        .guarded_json_keeping("t", &body, |v| mcp_item_keeps(v, "/items"))
        .build()
        .unwrap();
    let sent: serde_json::Value =
        serde_json::from_slice(req.body().unwrap().as_bytes().unwrap()).unwrap();
    assert_eq!(sent["p"], "~/x");
    assert_eq!(sent["e"], CUT_TEXT);
    assert_eq!(sent["items"][0]["slug"], "cc:DESKTOP-7Q2");
    assert_eq!(
        sent["items"][0]["source_path"],
        "~/.claude.json#DESKTOP-7Q2"
    );
    let req = reqwest::Client::new()
        .post(url)
        .guarded_json("t", &body)
        .build()
        .unwrap();
    let sent: serde_json::Value =
        serde_json::from_slice(req.body().unwrap().as_bytes().unwrap()).unwrap();
    // A bare single-token slug keeps the computer name, kept or not.
    assert_eq!(sent["items"][0]["slug"], "cc:DESKTOP-7Q2");
    let bytes = guard_json_bytes("t", serde_json::to_vec(&body).unwrap(), |_| Vec::new()).unwrap();
    let sent: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(sent["e"], CUT_TEXT);
    assert_eq!(
        guard_json_bytes("t", b"not json".to_vec(), |_| Vec::new()),
        None
    );
    assert_eq!(
        guard_path_text("t", "C%3A%5CUsers%5Calice", &win_ctx()),
        CUT_TEXT
    );
    assert_eq!(guard_free_text("t", "ALICE failed", &win_ctx()), "~ failed");
}

// ── Fix round 1: the computer name only in paths and free text ──────────────

#[test]
fn a_bare_token_naming_the_computer_is_not_a_leak() {
    let ctx = win_ctx();
    assert!(!leaks("DESKTOP-7Q2", &ctx, false));
    assert!(!leaks("acme~desktop-7q2", &ctx, false));
    assert!(!leaks("desktop-7q2.local", &ctx, false));
    assert!(leaks(r"\\DESKTOP-7Q2\c$\x", &ctx, false));
    assert!(!leaks("failed on DESKTOP-7Q2", &ctx, false));
    assert!(leaks("http://desktop-7q2/x", &ctx, false));
    // Free text always counts it, one token or not.
    assert!(leaks("DESKTOP-7Q2", &ctx, true));
    // Masking follows the same rule.
    assert_eq!(mask_paths_with("DESKTOP-7Q2", &ctx), "DESKTOP-7Q2");
    assert_eq!(mask_paths_with("on DESKTOP-7Q2", &ctx), "on DESKTOP-7Q2");
    assert_eq!(mask_free_text_with("DESKTOP-7Q2", &ctx), "<host>");
}

#[test]
fn a_skill_named_like_the_computer_goes_up_under_its_own_name() {
    // PC DESKTOP-7Q2, skill folder desktop-7q2 (the review's example).
    let ctx = win_ctx();
    // register / auto-manage / preview-scan: the multipart slug.
    assert_eq!(
        gt("skill register slug", "desktop-7q2", &ctx, false),
        "desktop-7q2"
    );
    assert_eq!(
        gt(
            "auto-manage source_path",
            r"C:\Users\Alice Smith\.claude\skills\x",
            &ctx,
            false
        ),
        "~/.claude/skills/x"
    );
    // share: the catalog name and version; own-skill uninstall: the own id.
    for body in [
        json!({"catalog_name": "desktop-7q2", "version": "1.0.0", "group_ids": ["g"]}),
        json!({"skill_id": "acme~desktop-7q2", "local_edits": false, "device_id": "d"}),
        json!({"skill_ids": ["acme~desktop-7q2"]}),
        json!([{"skill_id": "acme~desktop-7q2", "version": "1.0.0", "rating": 5}]),
    ] {
        let mut v = body.clone();
        let g = gv("t", &mut v, &ctx, &[]);
        assert!(g.cut.is_empty(), "{body}");
        assert_eq!(v, body);
    }
    // discoveries: slug unchanged, while a path or an error naming the PC in
    // the same body is still masked.
    let mut v = json!({"device_id": "d", "items": [
        {"kind": "skill", "slug": "desktop-7q2",
         "source_path": r"\\DESKTOP-7Q2\share\skills\x",
         "detail": {"error": "failed on DESKTOP-7Q2", "hold_reason": "unreadable"}},
        {"kind": "plugin", "slug": "desktop-7q2@market", "source_path": "~/x", "detail": null},
    ]});
    let keeps = mcp_item_keeps(&v, "/items");
    let g = gv("discoveries upload", &mut v, &ctx, &keeps);
    assert!(g.cut.is_empty(), "{:?}", g.cut);
    assert_eq!(v["items"][0]["slug"], "desktop-7q2");
    assert_eq!(v["items"][1]["slug"], "desktop-7q2@market");
    assert_eq!(v["items"][0]["source_path"], r"\\<host>\share\skills\x");
    assert_eq!(v["items"][0]["detail"]["error"], "failed on <host>");
}

#[test]
fn a_path_shaped_mcp_key_still_keeps_the_computer_name() {
    // Under the host-position rule a key with a space keeps the computer
    // name even without the keeps (see
    // `mcp_keeps_are_needed_for_a_key_that_is_a_url` for why they stay).
    let key = "fs on DESKTOP-7Q2";
    let mut v = json!({"items": [{"kind": "mcp", "slug": format!("cc:{key}"),
        "source_path": format!("~/.claude.json#{key}"), "detail": {"server_key": key}}]});
    let keeps = mcp_item_keeps(&v, "/items");
    let g = gv("t", &mut v, &win_ctx(), &keeps);
    assert!(g.cut.is_empty());
    assert_eq!(v["items"][0]["slug"], format!("cc:{key}"));
    assert_eq!(v["items"][0]["detail"]["server_key"], key);
    assert_eq!(
        v["items"][0]["source_path"],
        format!("~/.claude.json#{key}")
    );
}

// ── Fix round 1: object keys ────────────────────────────────────────────────

#[test]
fn object_keys_are_masked_cut_and_never_logged() {
    let ctx = win_ctx();
    let mut v = json!({"files": {
        r"C:\Users\Alice Smith\x": 1,
        "~/x": 2,
        "C%3A%5CUsers%5Cbob": {"error": "C%3A%5CUsers%5Cbob"},
        "C%3A%5CUsers%5Ccarol": 3,
        "plain": 4,
    }});
    let mut g = Guarded::default();
    let logs = capture_logs(|| g = gv("audit upload", &mut v, &ctx, &[]));
    let files = v["files"].as_object().unwrap();
    let mut keys: Vec<&str> = files.keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(
        keys,
        vec!["[removed 2]", "[removed]", "plain", "~/x", "~/x 2"]
    );
    // No entry was dropped: both `~/x` values and both removed values are there.
    let mut tilde = vec![files["~/x"].clone(), files["~/x 2"].clone()];
    tilde.sort_by_key(|x| x.to_string());
    assert_eq!(tilde, vec![json!(1), json!(2)]);
    let removed: Vec<_> = [&files["[removed]"], &files["[removed 2]"]]
        .into_iter()
        .cloned()
        .collect();
    assert!(removed.contains(&json!(3)), "{removed:?}");
    assert!(removed.contains(&json!({"error": CUT_TEXT})), "{removed:?}");
    // Keys are reported by their parent; the value under a removed key by a
    // pointer whose segment is the replacement.
    let mut cut = g.cut.clone();
    cut.sort();
    assert_eq!(cut.iter().filter(|c| *c == "/files").count(), 2, "{cut:?}");
    assert!(
        cut.iter()
            .any(|c| c.starts_with("/files/[removed") && c.ends_with("/error")),
        "{cut:?}"
    );
    let lower = logs.to_lowercase();
    for name in ["alice", "bob", "carol", "%5c"] {
        assert!(!lower.contains(name), "{name} in {logs}");
    }
    assert_eq!(logs.lines().count(), 3, "{logs}");
}

#[test]
fn a_key_naming_the_computer_follows_the_value_rule() {
    let ctx = win_ctx();
    let mut v = json!({"DESKTOP-7Q2": 1, r"\\DESKTOP-7Q2\share": 2});
    let g = gv("t", &mut v, &ctx, &[]);
    assert!(g.cut.is_empty());
    assert_eq!(v, json!({"DESKTOP-7Q2": 1, r"\\<host>\share": 2}));
}

#[test]
fn a_root_level_leaking_key_is_reported_by_the_root_pointer() {
    let mut v = json!({"C%3A%5CUsers%5Cbob": 1});
    let g = gv("t", &mut v, &MaskContext::default(), &[]);
    assert_eq!(g.cut, vec![String::new()]);
    assert_eq!(v, json!({"[removed]": 1}));
}

// ── Fix round 3: a whole host only ──────────────────────────────────────────

#[test]
fn a_host_is_the_computer_only_when_the_whole_host_is_its_name() {
    let p = pc_alice_ctx();
    for (t, want) in [
        ("http://PC-ALICE:3000", "http://<host>:3000"),
        ("http://pc-alice.local/x", "http://<host>.local/x"),
        ("http://pc-alice.LAN/x", "http://<host>.LAN/x"),
        ("http://pc-alice.home", "http://<host>.home"),
        (
            "https://pc-alice.internal:8443/x",
            "https://<host>.internal:8443/x",
        ),
        (r"\\PC-ALICE\c$", r"\\<host>\c$"),
        (r"\\pc-alice.local\share", r"\\<host>.local\share"),
        // Ends of a host the openers allow before it.
        (r"(\\PC-ALICE)", r"(\\<host>)"),
        (
            "--hosts=http://PC-ALICE,http://x",
            "--hosts=http://<host>,http://x",
        ),
    ] {
        assert_eq!(mask_paths_with(t, &p), want, "{t}");
        assert!(leaks(t, &p, false), "{t}");
    }
    for t in [
        "http://pc-alice.corp.example.com/x",
        "http://pc-alice.local.example.com/x",
        "http://pc-alice.localhost/x",
        r"\\pc-alice.corp\share",
        // A drive and a doubled separator is a path, not a URL.
        r"C:\\PC-ALICE\x",
        "C://PC-ALICE/x",
    ] {
        assert_eq!(mask_paths_with(t, &p), t, "{t}");
        assert!(!leaks(t, &p, false), "{t}");
    }
    // PC ACME: what the user typed goes up as written.
    let a = acme_ctx();
    for t in [
        "https://acme.com/mcp",
        "npx mcp-remote https://acme.example.com/mcp",
    ] {
        assert_eq!(mask_paths_with(t, &a), t, "{t}");
        assert!(!leaks(t, &a, false), "{t}");
        let mut v = json!({ "url": t, "raw_input": t });
        let before = v.clone();
        let g = gv("t", &mut v, &a, &[]);
        assert!(g.cut.is_empty());
        assert_eq!(v, before);
    }
}

// ── Fix round 2: the computer name only as a UNC server or URL host ─────────

fn surface_ctx() -> MaskContext {
    MaskContext {
        homes: vec![r"C:\Users\alice".into()],
        user_names: vec!["alice".into()],
        host_names: vec!["SURFACE".into()],
    }
}

fn acme_ctx() -> MaskContext {
    MaskContext {
        homes: vec![r"C:\Users\alice".into()],
        user_names: vec!["alice".into()],
        host_names: vec!["ACME".into()],
    }
}

fn pc_alice_ctx() -> MaskContext {
    MaskContext {
        homes: vec![r"C:\Users\bob".into()],
        user_names: vec!["bob".into()],
        host_names: vec!["PC-ALICE".into()],
    }
}

#[test]
fn the_computer_name_is_masked_only_as_a_unc_server_or_url_host() {
    let s = surface_ctx();
    assert_eq!(mask_paths_with(r"\\SURFACE\c$\x", &s), r"\\<host>\c$\x");
    assert_eq!(mask_paths_with("//surface/share/x", &s), "//<host>/share/x");
    assert_eq!(
        mask_paths_with(r"\\?\UNC\Surface\share", &s),
        r"\\?\UNC\<host>\share"
    );
    let p = pc_alice_ctx();
    assert_eq!(
        mask_paths_with("http://PC-ALICE:3000/mcp", &p),
        "http://<host>:3000/mcp"
    );
    // A multi-label DNS name is never the computer (fix round 3).
    assert_eq!(
        mask_paths_with("http://pc-alice.corp.example.com/x", &p),
        "http://pc-alice.corp.example.com/x"
    );
    assert_eq!(
        mask_paths_with("https://user:pw@PC-ALICE/x?PC-ALICE=1", &p),
        "https://user:pw@<host>/x?PC-ALICE=1"
    );
    // Not a host position: kept.
    for t in [
        "https://github.com/pc-alice/tools",
        r"C:\work\PC-ALICE\x",
        "PC-ALICE",
        "pc-alice notes",
        "http://pc-alice-2/x",
        "http://www.pc-alice.com/x",
        r"x\\PC-ALICE\y",
    ] {
        assert_eq!(mask_paths_with(t, &p), t, "{t}");
        assert!(!leaks(t, &p, false), "{t}");
    }
    // Free text: a whole word anywhere.
    assert_eq!(
        mask_free_text_with("failed on PC-ALICE", &p),
        "failed on <host>"
    );
    assert!(leaks("failed on PC-ALICE", &p, true));
    assert!(!leaks("failed on PC-ALICE", &p, false));
    // The leak check sees the same positions, encoded ones too.
    assert!(leaks(r"\\PC-ALICE\c$\x", &p, false));
    assert!(leaks("http://pc-alice:3000/mcp", &p, false));
    assert!(leaks("see http://PC%2DALICE/x", &p, false));
    // A non-ASCII name, also in its punycode form in a URL.
    let b = MaskContext {
        homes: vec![r"C:\Users\bob".into()],
        user_names: vec!["bob".into()],
        host_names: vec!["Bücher".into()],
    };
    assert_eq!(mask_paths_with(r"\\BÜCHER\x", &b), r"\\<host>\x");
    assert_eq!(
        mask_paths_with("http://xn--bcher-kva:80/x", &b),
        "http://<host>:80/x"
    );
    assert!(leaks("http://xn--bcher-kva/x", &b, false));
    assert_eq!(
        mask_paths_with("https://github.com/bücher", &b),
        "https://github.com/bücher"
    );
}

#[test]
fn a_skill_with_a_space_keeps_its_name_on_a_pc_with_that_word() {
    // PC SURFACE, folder `surface notes` (the re-review's first example).
    let ctx = surface_ctx();
    assert_eq!(
        gt("auto-manage slug", "surface notes", &ctx, false),
        "surface notes"
    );
    for body in [
        json!({"catalog_name": "Surface tools", "version": "1.0.0"}),
        json!({"skill_id": "alice~surface notes", "local_edits": false}),
        json!({"skill_ids": ["alice~surface notes", "surface tools"]}),
        json!({"skill_id": "surface tools", "source": "cli"}),
        json!([{"skill_id": "surface tools", "version": "1.0.0", "rating": "5", "rated_at": 1}]),
        json!({"items": [{"kind": "skill", "slug": "surface notes",
            "source_path": r"C:\Users\alice\.claude\skills\surface notes", "detail": null}]}),
    ] {
        let mut v = body.clone();
        let keeps = mcp_item_keeps(&v, "/items");
        let g = gv("t", &mut v, &ctx, &keeps);
        assert!(g.cut.is_empty(), "{body}");
        if body.get("items").is_some() {
            assert_eq!(v["items"][0]["slug"], "surface notes");
            assert_eq!(
                v["items"][0]["source_path"],
                "~/.claude/skills/surface notes"
            );
        } else {
            assert_eq!(v, body);
        }
    }
}

#[test]
fn what_the_user_typed_keeps_a_word_that_is_the_computer_name() {
    // PC ACME (the re-review's second example).
    let ctx = acme_ctx();
    for body in [
        json!({"url": "https://github.com/acme/tools"}),
        json!({"raw_input": "npx -y @acme/mcp-server --repo https://github.com/acme/tools"}),
        json!({"server_name": "acme-mcp", "package_source": "@acme/mcp-server"}),
    ] {
        let mut v = body.clone();
        let g = gv("t", &mut v, &ctx, &[]);
        assert!(g.cut.is_empty(), "{body}");
        assert_eq!(v, body);
    }
}

#[test]
fn mcp_keeps_are_needed_for_a_key_that_is_a_url() {
    // A server key is the user's text; one written as a URL to this PC has the
    // computer name in a host position, and only the keeps send it as written.
    let key = "http://DESKTOP-7Q2:3000/mcp";
    let body = json!({"items": [{"kind": "mcp", "slug": format!("cc:{key}"),
        "source_path": format!("~/.claude.json#{key}"), "detail": {"server_key": key}}]});
    let mut without = body.clone();
    let _ = gv("t", &mut without, &win_ctx(), &[]);
    assert_eq!(without["items"][0]["slug"], "cc:http://<host>:3000/mcp");
    let mut with = body.clone();
    let keeps = mcp_item_keeps(&with, "/items");
    let g = gv("t", &mut with, &win_ctx(), &keeps);
    assert!(g.cut.is_empty());
    assert_eq!(with, body);
}

/// One test at a time sets the process-wide test context.
#[cfg(windows)]
fn context_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// The real senders on Windows, against a local mock server.
#[cfg(windows)]
#[test]
fn windows_senders_send_names_and_typed_values_as_written() {
    use mockito::Matcher;
    setup();
    let _one = context_lock();
    let mut server = mockito::Server::new();
    let client = crate::registry::RegistryClient::new(server.url()).with_auth("t");
    {
        let _ctx = MaskContext::set_for_test(surface_ctx());
        let m = server
            .mock("POST", "/skills/status")
            .match_body(Matcher::Json(json!({"skill_ids": ["alice~surface notes"]})))
            .with_body(r#"{"statuses": {}, "unknown": []}"#)
            .create();
        let _ = client.check_skill_status(&["alice~surface notes".to_string()]);
        m.assert();
        let m = server
            .mock("POST", "/runner/skills/user-uninstall")
            .match_body(Matcher::PartialJson(
                json!({"skill_id": "alice~surface notes"}),
            ))
            .with_body(r#"{"archived": true}"#)
            .create();
        let _ = client.notify_own_skill_uninstalled("alice~surface notes", false);
        m.assert();
        let m = server
            .mock("POST", "/portal/custom-tools/skill/u/publish")
            .match_body(Matcher::PartialJson(
                json!({"catalog_name": "Surface tools"}),
            ))
            .with_status(422)
            .create();
        let _ = client.share_private_skill("u", "Surface tools", "1.0.0", &[], false);
        m.assert();
        let m = server
            .mock("POST", "/api/runner/skill-ratings")
            .match_body(Matcher::Json(json!([{"skill_id": "surface tools",
                "version": "1.0.0", "rating": "5", "rated_at": 1}])))
            .create();
        let _ = client.upload_skill_ratings(&[crate::ratings::LocalRating {
            id: 1,
            skill_id: "surface tools".into(),
            version: "1.0.0".into(),
            rating: "5".into(),
            rated_at: 1,
        }]);
        m.assert();
        // The auto-manage multipart `slug` is `gt` above (that upload is
        // still held on Windows until its own task).
    }
    {
        let _ctx = MaskContext::set_for_test(acme_ctx());
        let m = server
            .mock("POST", "/portal/import/preview")
            .match_body(Matcher::Json(
                json!({"url": "https://github.com/acme/tools"}),
            ))
            .with_body("{}")
            .create();
        let _ = client.import_preview("https://github.com/acme/tools");
        m.assert();
        let m = server
            .mock("POST", "/runner/import/preview")
            .match_body(Matcher::Json(
                json!({"raw_input": "npx -y @acme/mcp-server"}),
            ))
            .with_status(422)
            .create();
        let _ = client.runner_import_preview("npx -y @acme/mcp-server");
        m.assert();
        let m = server
            .mock("POST", "/portal/mcp/requests")
            .match_body(Matcher::Json(
                json!({"server_name": "acme", "package_source": "@acme/mcp-server"}),
            ))
            .with_body("{}")
            .create();
        let _ = crate::mcp_governance::submit_mcp_request(
            &server.url(),
            "acme",
            Some("@acme/mcp-server"),
            "t",
        );
        m.assert();
    }
}

#[test]
fn a_drift_reports_not_uploaded_error_text_is_free_text() {
    // The drift report puts the error words of a failed edit upload under
    // `detail.not_uploaded`; the account name there is hidden as a word,
    // also in a path outside the home.
    let mut v = json!({"items": [{"slug": "x", "detail": {
        "path": "~/.agents/skills/x",
        "reason": "catalog_skill_edited",
        "not_uploaded": r"could not pack the tree: D:\alice\x holds a link; alice was told",
    }}]});
    let g = gv("drift report", &mut v, &win_ctx(), &[]);
    let text = v["items"][0]["detail"]["not_uploaded"].as_str().unwrap();
    assert!(!text.to_lowercase().contains("alice"), "{text}");
    assert!(
        text == CUT_TEXT || g.cut.is_empty(),
        "masked or cut: {text} {:?}",
        g.cut
    );
    assert!(FREE_TEXT_KEYS.contains(&"not_uploaded"));
}
