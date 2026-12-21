//! Tests for the appended TOML block editor. Temp dirs only.
#![allow(clippy::unwrap_used)]

use super::toml_block::*;
use serde_json::Value;
use std::cell::Cell;
use std::fs;
use std::path::Path;
use toml_edit::{value, Array, InlineTable, Table};

const KEY: &str = "supermemory@scn-o-r";

fn p(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

fn server(command: &str, args: &[&str], env: &[(&str, &str)]) -> Table {
    let mut t = Table::new();
    t["command"] = value(command);
    let mut a = Array::new();
    for x in args {
        a.push(*x);
    }
    t["args"] = value(a);
    if !env.is_empty() {
        let mut e = InlineTable::new();
        for (k, v) in env {
            e.insert(*k, (*v).into());
        }
        t["env"] = value(e);
    }
    t
}

type Made = (Block, Vec<Vec<String>>, Vec<(Vec<String>, Value)>);

fn blk(name: &str, t: Table) -> Made {
    let path = p(&["mcp_servers", name]);
    let rec = table_json(&t);
    let b = render(KEY, &[(path.clone(), t)]);
    (b, vec![path.clone()], vec![(path, rec)])
}

fn tmp() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn no_aside(_: &str, _: &str) -> anyhow::Result<()> {
    panic!("nothing should be set aside")
}

#[test]
fn toml_block_bytes_are_pinned() {
    let t = server(
        "node",
        &[
            "/Users/a/Library/Application Support/Scenery/market/plugins/scn-o-r/supermemory/hooks/mcp-proxy.js",
            "https://mcp.supermemory.ai/mcp",
        ],
        &[("TOKEN", "a\"b")],
    );
    let (b, tables, _) = blk("supermemory", t);
    let d = tmp();
    let f = d.path().join("config.toml");
    fs::write(&f, "model = \"x\"\n").unwrap();
    let a = append(&f, &b, &tables, false).unwrap();
    assert_eq!(
        a.text,
        "\n# >>> scenery plugin supermemory@scn-o-r >>>\n\
# Added by Scenery with this plugin; Scenery removes it with the plugin.\n\
[mcp_servers.supermemory]\n\
command = \"node\"\n\
args = [\"/Users/a/Library/Application Support/Scenery/market/plugins/scn-o-r/supermemory/hooks/mcp-proxy.js\", \"https://mcp.supermemory.ai/mcp\"]\n\
env = { TOKEN = 'a\"b' }\n\
# <<< scenery plugin supermemory@scn-o-r <<<\n"
    );
    assert!(!a.created_file);
    assert_eq!(
        fs::read_to_string(&f).unwrap(),
        format!("model = \"x\"\n{}", a.text)
    );
}

#[test]
fn toml_append_then_remove_is_byte_exact() {
    let sources = [
        "model = \"x\"\n",
        "model = \"x\"",
        "# top comment\r\nmodel = \"x\"\r\n\r\n[profiles.a]\r\nk = 1\r\n",
        "# only a comment",
        "[mcp_servers.other]\ncommand = \"o\"\n",
        "a = 1\n\n\n[t]\nx = 2 # trailing",
        "mcp_servers.a.command = \"x\"\n",
    ];
    for src in sources {
        let d = tmp();
        let f = d.path().join("config.toml");
        fs::write(&f, src).unwrap();
        let (b, tables, rec) = blk("supermemory", server("node", &["x"], &[]));
        let a = append(&f, &b, &tables, false).unwrap();
        let now = fs::read_to_string(&f).unwrap();
        assert!(now.starts_with(src) && now.ends_with(&a.text), "{src:?}");
        if src.contains("\r\n") {
            assert!(a.text.contains("\r\n") && !a.text.replace("\r\n", "").contains('\n'));
        }
        let r = remove(&f, &a.text, &rec, true, &mut no_aside).unwrap();
        assert!(r.exact && r.kept.is_empty() && r.set_aside == 0);
        assert_eq!(fs::read_to_string(&f).unwrap(), src, "pair on {src:?}");
    }
}

#[test]
fn toml_created_file_is_deleted_and_blank_file_restored() {
    let d = tmp();
    let (b, tables, rec) = blk("supermemory", server("node", &[], &[]));
    // Absent: created with the block only, 0600, deleted again.
    let f = d.path().join("new.toml");
    let a = append(&f, &b, &tables, true).unwrap();
    assert!(a.created_file && !a.text.starts_with('\n'));
    assert_eq!(fs::read_to_string(&f).unwrap(), a.text);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&f).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    remove(&f, &a.text, &rec, true, &mut no_aside).unwrap();
    assert!(tidy(&f, true, None).unwrap());
    assert!(!f.exists());
    // Not created without `create`.
    assert!(append(&f, &b, &tables, false).is_err());
    // Blank: block only, the original bytes come back.
    let g = d.path().join("blank.toml");
    fs::write(&g, "  \n\n").unwrap();
    let a = append(&g, &b, &tables, false).unwrap();
    assert!(!a.created_file && !a.text.starts_with('\n'));
    remove(&g, &a.text, &rec, true, &mut no_aside).unwrap();
    assert!(tidy(&g, false, Some(b"  \n\n")).unwrap());
    assert_eq!(fs::read(&g).unwrap(), b"  \n\n");
    // A file with something else left is not touched by tidy.
    fs::write(&g, "a = 1\n").unwrap();
    assert!(!tidy(&g, true, Some(b"x")).unwrap());
}

#[cfg(unix)]
#[test]
fn toml_refuses_link_inline_mcp_servers_and_invalid_toml() {
    let d = tmp();
    let (b, tables, _) = blk("supermemory", server("node", &[], &[]));
    let target = d.path().join("real.toml");
    fs::write(&target, "a = 1\n").unwrap();
    let link = d.path().join("config.toml");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert_eq!(read(&link).unwrap_err(), TomlError::Symlink);
    assert_eq!(
        append(&link, &b, &tables, true).unwrap_err(),
        TomlError::Symlink
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), "a = 1\n");

    for (name, src) in [
        ("inline", "mcp_servers = { a = { command = \"x\" } }\n"),
        ("scalar", "mcp_servers = \"x\"\n"),
        ("dotted", "mcp_servers.supermemory.command = \"x\"\n"),
        (
            "dotted-inner",
            "[mcp_servers]\nsupermemory.command = \"x\"\n",
        ),
        ("dup", "[mcp_servers.supermemory]\ncommand = \"mine\"\n"),
    ] {
        let f = d.path().join(format!("{name}.toml"));
        fs::write(&f, src).unwrap();
        let e = append(&f, &b, &tables, false).unwrap_err();
        assert!(matches!(e, TomlError::NotAPlainTable(_)), "{name}: {e:?}");
        assert!(matches!(
            can_append(src, &tables).unwrap_err(),
            TomlError::NotAPlainTable(_)
        ));
        assert_eq!(fs::read_to_string(&f).unwrap(), src, "{name} untouched");
    }
    let bad = d.path().join("bad.toml");
    fs::write(&bad, "a = = 1\n").unwrap();
    assert_eq!(read(&bad).unwrap_err(), TomlError::NotToml);
    assert_eq!(
        append(&bad, &b, &tables, true).unwrap_err(),
        TomlError::NotToml
    );
    let bom = d.path().join("bom.toml");
    fs::write(&bom, b"\xEF\xBB\xBFa = 1\n").unwrap();
    assert_eq!(read(&bom).unwrap_err(), TomlError::NotToml);
    let bin = d.path().join("bin.toml");
    fs::write(&bin, b"a = \"\xff\"\n").unwrap();
    assert_eq!(read(&bin).unwrap_err(), TomlError::NotUtf8);
    assert_eq!(read(&d.path().join("none")).unwrap(), TomlState::Absent);
    assert!(TomlError::Symlink
        .message("~/.codex/config.toml")
        .contains("~/.codex/config.toml"));
}

#[test]
fn toml_taken_sees_header_dotted_and_inline_forms() {
    let k = p(&["mcp_servers", "a"]);
    assert!(taken("[mcp_servers.a]\ncommand = \"x\"\n", &k).unwrap());
    assert!(taken("mcp_servers.a.command = \"x\"\n", &k).unwrap());
    assert!(taken("[mcp_servers]\na = { command = \"x\" }\n", &k).unwrap());
    assert!(taken("mcp_servers = { a = { command = \"x\" } }\n", &k).unwrap());
    assert!(!taken("[mcp_servers.b]\ncommand = \"x\"\n", &k).unwrap());
    assert!(!taken("a = 1\n", &k).unwrap());
    assert!(!taken("mcp_servers = 1\n", &k).unwrap());
    assert_eq!(taken("= =", &k).unwrap_err(), TomlError::NotToml);
}

#[test]
fn toml_markers_dropped_removes_only_our_table() {
    let d = tmp();
    let f = d.path().join("config.toml");
    fs::write(&f, "model = \"x\"\n").unwrap();
    let (b, tables, rec) = blk("supermemory", server("node", &["x"], &[]));
    let a = append(&f, &b, &tables, false).unwrap();
    // A client re-emitted the file: comments gone, a user table after ours.
    fs::write(
        &f,
        "model = \"x\"\n\n[mcp_servers.supermemory]\ncommand = \"node\"\nargs = [\"x\"]\n\n[mcp_servers.mine]\ncommand = \"m\"\n",
    )
    .unwrap();
    let r = remove(&f, &a.text, &rec, true, &mut no_aside).unwrap();
    assert!(!r.exact && r.set_aside == 0 && r.kept.is_empty());
    assert_eq!(
        fs::read_to_string(&f).unwrap(),
        "model = \"x\"\n\n[mcp_servers.mine]\ncommand = \"m\"\n"
    );
    // Absent table: nothing.
    // Deleted by the user: removed, so not kept.
    assert_eq!(
        remove(&f, &a.text, &rec, true, &mut no_aside).unwrap(),
        Removed::default()
    );
}

#[test]
fn toml_user_table_added_after_block_survives() {
    let d = tmp();
    let f = d.path().join("config.toml");
    fs::write(&f, "# head\nmodel = \"x\"\n").unwrap();
    let (b, tables, rec) = blk("supermemory", server("node", &["x"], &[]));
    let a = append(&f, &b, &tables, false).unwrap();
    let with_user = format!(
        "{}\n# mine\n[mcp_servers.mine]\ncommand = \"m\"\n",
        fs::read_to_string(&f).unwrap()
    );
    fs::write(&f, &with_user).unwrap();
    // The exact block is still there: one range cut.
    assert_eq!(
        remove(&f, &a.text, &rec, true, &mut no_aside).unwrap(),
        Removed {
            exact: true,
            ..Default::default()
        }
    );
    assert_eq!(
        fs::read_to_string(&f).unwrap(),
        "# head\nmodel = \"x\"\n\n# mine\n[mcp_servers.mine]\ncommand = \"m\"\n"
    );
    // Marker lines moved (the user added a line inside the block): by table,
    // the user's comment above their own table stays.
    let f2 = d.path().join("c2.toml");
    fs::write(&f2, "model = \"x\"\n").unwrap();
    let a = append(&f2, &b, &tables, false).unwrap();
    let edited = fs::read_to_string(&f2)
        .unwrap()
        .replace("command = \"node\"\n", "command = \"node\"\n# note\n")
        + "\n# mine\n[mcp_servers.mine]\ncommand = \"m\"\n";
    fs::write(&f2, edited).unwrap();
    // A comment is not a value: nothing to set aside.
    let r = remove(&f2, &a.text, &rec, true, &mut no_aside).unwrap();
    assert!(!r.exact && r.set_aside == 0 && r.kept.is_empty());
    let left = fs::read_to_string(&f2).unwrap();
    assert!(left.contains("# mine\n[mcp_servers.mine]") && !left.contains("supermemory"));
    assert!(left.starts_with("model = \"x\"\n"));
}

#[test]
fn toml_edited_value_is_set_aside_when_confirmed_and_kept_when_not() {
    let d = tmp();
    let f = d.path().join("config.toml");
    fs::write(&f, "a = 1\n").unwrap();
    let (b, tables, rec) = blk("supermemory", server("node", &["x"], &[]));
    let a = append(&f, &b, &tables, false).unwrap();
    let edited = fs::read_to_string(&f)
        .unwrap()
        .replace("\"node\"", "\"bun\"");
    fs::write(&f, &edited).unwrap();
    // Not confirmed: left alone.
    let r = remove(&f, &a.text, &rec, false, &mut no_aside).unwrap();
    assert_eq!(r.kept, vec![p(&["mcp_servers", "supermemory"])]);
    assert!(!r.exact && r.set_aside == 0);
    assert_eq!(fs::read_to_string(&f).unwrap(), edited);
    // Confirmed: saved whole, then removed.
    let mut got = Vec::new();
    let r = remove(&f, &a.text, &rec, true, &mut |t, body| {
        got.push((t.to_string(), body.to_string()));
        Ok(())
    })
    .unwrap();
    assert!(!r.exact && r.set_aside == 1 && r.kept.is_empty());
    assert_eq!(got[0].0, "mcp_servers.supermemory");
    assert!(got[0].1.starts_with("[mcp_servers.supermemory]") && got[0].1.contains("\"bun\""));
    assert!(!got[0].1.contains("scenery plugin"));
    assert_eq!(fs::read_to_string(&f).unwrap(), "a = 1\n\n");
}

#[test]
fn toml_mode_0600_is_kept() {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let d = tmp();
        let f = d.path().join("config.toml");
        fs::write(&f, "a = 1\n").unwrap();
        fs::set_permissions(&f, fs::Permissions::from_mode(0o600)).unwrap();
        let (b, tables, rec) = blk("supermemory", server("node", &[], &[]));
        let a = append(&f, &b, &tables, false).unwrap();
        let mode = || fs::metadata(&f).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(), 0o600);
        remove(&f, &a.text, &rec, true, &mut no_aside).unwrap();
        assert_eq!(mode(), 0o600);
    }
}

#[test]
fn toml_changed_between_read_and_write_retries() {
    let d = tmp();
    let f = d.path().join("config.toml");
    fs::write(&f, "a = 1\n").unwrap();
    let (b, tables, _) = blk("supermemory", server("node", &[], &[]));
    let n = Cell::new(0);
    let hook = |path: &Path| {
        if n.get() == 0 {
            fs::write(path, "a = 1\nb = 2\n").unwrap();
        }
        n.set(n.get() + 1);
    };
    let a = append_with(&f, &b, &tables, false, &hook).unwrap();
    assert!(n.get() >= 2);
    let now = fs::read_to_string(&f).unwrap();
    assert!(now.starts_with("a = 1\nb = 2\n") && now.ends_with(&a.text));
    // Keeps changing: refused, nothing written.
    let g = d.path().join("g.toml");
    fs::write(&g, "a = 1\n").unwrap();
    let c = Cell::new(0);
    let hook = |path: &Path| {
        c.set(c.get() + 1);
        fs::write(path, format!("a = {}\n", c.get() + 1)).unwrap();
    };
    assert_eq!(
        append_with(&g, &b, &tables, false, &hook).unwrap_err(),
        TomlError::KeepsChanging
    );
    assert!(!fs::read_to_string(&g).unwrap().contains("scenery"));
}

#[test]
fn toml_two_tables_and_pinned_rendering_round_trip() {
    let d = tmp();
    let f = d.path().join("config.toml");
    fs::write(&f, "a = 1\n").unwrap();
    let t1 = p(&["mcp_servers", "one"]);
    let t2 = p(&["mcp_servers", "two"]);
    let b = render(
        KEY,
        &[
            (t1.clone(), server("n", &["1"], &[])),
            (t2.clone(), server("m", &["2"], &[])),
        ],
    );
    assert_eq!(b.body.matches("[mcp_servers.").count(), 2);
    assert!(!b.body.contains("[mcp_servers]\n"));
    let a = append(&f, &b, &[t1.clone(), t2.clone()], false).unwrap();
    let rec = vec![
        (t1, table_json(&server("n", &["1"], &[]))),
        (t2, table_json(&server("m", &["2"], &[]))),
    ];
    // Markers dropped: both go by table, with their markers.
    let now = fs::read_to_string(&f).unwrap();
    let moved = now.replace("# >>>", "#").replace("# <<<", "#");
    fs::write(&f, moved).unwrap();
    let r = remove(&f, &a.text, &rec, true, &mut no_aside).unwrap();
    assert!(!r.exact && r.set_aside == 0 && r.kept.is_empty());
    assert!(!fs::read_to_string(&f).unwrap().contains("mcp_servers"));
}

#[test]
fn toml_inline_member_form_is_kept_not_nothing() {
    let d = tmp();
    let f = d.path().join("config.toml");
    fs::write(&f, "a = 1\n").unwrap();
    let (b, tables, rec) = blk("supermemory", server("node", &[], &[]));
    let a = append(&f, &b, &tables, false).unwrap();
    let rewritten = "a = 1\n\n[mcp_servers]\nsupermemory = { command = \"node\", args = [] }\n";
    fs::write(&f, rewritten).unwrap();
    let r = remove(&f, &a.text, &rec, true, &mut no_aside).unwrap();
    assert_eq!(r.kept, tables);
    assert_eq!(fs::read_to_string(&f).unwrap(), rewritten);
}

#[test]
fn toml_multi_table_one_kept_one_removed() {
    let d = tmp();
    let f = d.path().join("config.toml");
    fs::write(&f, "a = 1\n").unwrap();
    let t1 = p(&["mcp_servers", "one"]);
    let t2 = p(&["mcp_servers", "two"]);
    let b = render(
        KEY,
        &[
            (t1.clone(), server("n", &["1"], &[])),
            (t2.clone(), server("m", &["2"], &[])),
        ],
    );
    let a = append(&f, &b, &[t1.clone(), t2.clone()], false).unwrap();
    let rec = vec![
        (t1.clone(), table_json(&server("n", &["1"], &[]))),
        (t2.clone(), table_json(&server("m", &["2"], &[]))),
    ];
    let edited = fs::read_to_string(&f)
        .unwrap()
        .replace("\"m\"", "\"edited\"");
    fs::write(&f, edited).unwrap();
    let r = remove(&f, &a.text, &rec, false, &mut no_aside).unwrap();
    assert_eq!(r.kept, vec![t2]);
    let left = fs::read_to_string(&f).unwrap();
    assert!(left.contains("[mcp_servers.two]") && !left.contains("[mcp_servers.one]"));
}

#[test]
fn toml_set_aside_once_on_retry_and_never_on_verify_failure() {
    let d = tmp();
    let (b, tables, rec) = blk("supermemory", server("node", &["x"], &[]));
    // Edited value, file changes once between read and write.
    let f = d.path().join("config.toml");
    fs::write(&f, "a = 1\n").unwrap();
    let a = append(&f, &b, &tables, false).unwrap();
    let edited = fs::read_to_string(&f)
        .unwrap()
        .replace("\"node\"", "\"bun\"");
    fs::write(&f, &edited).unwrap();
    let n = Cell::new(0);
    let hook = |path: &Path| {
        if n.get() == 0 {
            let mut s = fs::read_to_string(path).unwrap();
            s.push_str("z = 1\n");
            fs::write(path, s).unwrap();
        }
        n.set(n.get() + 1);
    };
    let calls = Cell::new(0);
    let r = remove_with(
        &f,
        &a.text,
        &rec,
        true,
        &mut |_, _| {
            calls.set(calls.get() + 1);
            Ok(())
        },
        &hook,
    )
    .unwrap();
    assert_eq!(r.set_aside, 1);
    assert_eq!(
        calls.get(),
        1,
        "saved once, for the attempt that was written"
    );
    // Verify failure: a sub-table header before its parent is not cut.
    let g = d.path().join("g.toml");
    let src = "[mcp_servers.supermemory.env]\nK = \"v\"\n\n[mcp_servers.supermemory]\ncommand = \"node\"\nargs = [\"x\"]\n";
    fs::write(&g, src).unwrap();
    let e = remove(&g, "", &rec, true, &mut |_, _| panic!("never")).unwrap_err();
    assert_eq!(e, TomlError::VerifyFailed("mcp_servers.supermemory".into()));
    assert_eq!(fs::read_to_string(&g).unwrap(), src);
}

#[test]
fn toml_verify_failed_message_names_the_table_and_file() {
    let m =
        TomlError::VerifyFailed("mcp_servers.supermemory".into()).message("~/.codex/config.toml");
    assert!(
        m.contains("~/.codex/config.toml") && m.contains("[mcp_servers.supermemory]"),
        "{m}"
    );
}

#[test]
fn toml_written_unverified_message_is_accurate() {
    let m = TomlError::WrittenUnverified("mcp_servers.x".into()).message("~/.codex/config.toml");
    assert!(
        m.contains("was changed") && !m.contains("left it as it is"),
        "{m}"
    );
    assert!(
        m.contains("~/.codex/config.toml") && m.contains("[mcp_servers.x]"),
        "{m}"
    );
}

fn block_of(key: &str, name: &str, cmd: &str) -> Made {
    let path = p(&["mcp_servers", name]);
    let t = server(cmd, &["x"], &[]);
    let rec = table_json(&t);
    (
        render(key, &[(path.clone(), t)]),
        vec![path.clone()],
        vec![(path, rec)],
    )
}

#[test]
fn toml_fallback_removal_leaves_the_next_plugins_block_alone() {
    let d = tmp();
    let f = d.path().join("config.toml");
    fs::write(&f, "model = \"x\"\n").unwrap();
    let (ba, ta, ra) = block_of("a@scn-o-r", "a", "node");
    let (bb, tb, rb) = block_of("b@scn-o-r", "b", "node");
    let aa = append(&f, &ba, &ta, false).unwrap();
    let ab = append(&f, &bb, &tb, false).unwrap();
    let with_b_only = {
        let g = d.path().join("only-b.toml");
        fs::write(&g, "model = \"x\"\n").unwrap();
        append(&g, &bb, &tb, false).unwrap();
        fs::read_to_string(&g).unwrap()
    };
    // The user edits a value in A's table, so A's exact text no longer fits.
    let now = fs::read_to_string(&f).unwrap();
    fs::write(
        &f,
        now.replace(
            "command = \"node\"\nargs = [\"x\"]\n# <<< scenery plugin a",
            "command = \"mine\"\nargs = [\"x\"]\n# <<< scenery plugin a",
        ),
    )
    .unwrap();
    let mut aside: Vec<String> = Vec::new();
    let r = remove(&f, &aa.text, &ra, true, &mut |_, body| {
        aside.push(body.to_string());
        Ok(())
    })
    .unwrap();
    assert!(!r.exact && r.set_aside == 1 && r.kept.is_empty(), "{r:?}");
    assert!(
        aside.iter().all(|b| !b.contains("scenery plugin")),
        "{aside:?}"
    );
    // B's bytes are exactly what they were with B alone.
    assert_eq!(fs::read_to_string(&f).unwrap(), with_b_only);
    // And B removes by its exact path.
    let r = remove(&f, &ab.text, &rb, true, &mut no_aside).unwrap();
    assert!(r.exact, "{r:?}");
    assert_eq!(fs::read_to_string(&f).unwrap(), "model = \"x\"\n");
}
