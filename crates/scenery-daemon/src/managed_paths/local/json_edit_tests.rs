//! Tests for the byte-exact JSON member editor. Temp dirs only.
#![allow(clippy::unwrap_used)]

use super::json_edit::*;
use serde_json::{json, Value};
use std::cell::Cell;
use std::fs;
use std::path::Path;

const EP: &str = "enabledPlugins";

fn ins(text: &str, path: &[&str], v: Value) -> (String, EditOutcome) {
    edit_text(text, &MemberEdit::Insert { path, value: &v }).unwrap()
}

fn rm(text: &str, path: &[&str], drop: usize) -> (String, EditOutcome) {
    edit_text(
        text,
        &MemberEdit::Remove {
            path,
            drop_empty_parents: drop,
        },
    )
    .unwrap()
}

fn tmp() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

#[test]
fn insert_into_existing_pretty_object_reuses_indent() {
    let src = "{\n    \"enabledPlugins\": {\n        \"a@m\": true\n    }\n}\n";
    let (out, o) = ins(src, &[EP, "w@scn-o-r"], json!(true));
    assert_eq!(
        out,
        "{\n    \"enabledPlugins\": {\n        \"w@scn-o-r\": true,\n        \"a@m\": true\n    }\n}\n"
    );
    assert!(o.changed && !o.created_file && o.created_parents == 0 && !o.file_now_empty);
}

#[test]
fn insert_creates_missing_parent_objects() {
    let src = "{\n  \"theme\": \"dark\"\n}\n";
    // serde_json (no preserve_order) keeps object keys sorted: path, source.
    let v = json!({"source":{"source":"directory","path":"/x"}});
    let (out, o) = ins(src, &["extraKnownMarketplaces", "scn-o-r"], v);
    assert_eq!(
        out,
        "{\n  \"extraKnownMarketplaces\": {\"scn-o-r\":{\"source\":{\"path\":\"/x\",\"source\":\"directory\"}}},\n  \"theme\": \"dark\"\n}\n"
    );
    assert_eq!(o.created_parents, 1);
}

#[test]
fn insert_into_empty_and_one_line_objects() {
    let (out, o) = ins("{}", &[EP, "k"], json!(true));
    assert_eq!(out, "{\"enabledPlugins\":{\"k\":true}}");
    assert_eq!(o.created_parents, 1);
    let (out, _) = ins("{\"a\":1}", &[EP, "k"], json!(true));
    assert_eq!(out, "{\"enabledPlugins\":{\"k\":true},\"a\":1}");
}

#[test]
fn insert_keeps_crlf_and_missing_trailing_newline() {
    let src = "{\r\n  \"a\": 1\r\n}";
    let (out, _) = ins(src, &["k"], json!(true));
    assert_eq!(out, "{\r\n  \"k\": true,\r\n  \"a\": 1\r\n}");
    assert!(!out.ends_with('\n'));
}

#[test]
fn insert_keeps_unusual_formatting() {
    let src = "{ \"a\" :1 ,\"b\":[1,2.50e1] ,\n\t\"enabledPlugins\":{ } }";
    let (out, _) = ins(src, &[EP, "k"], json!(true));
    assert_eq!(
        out,
        "{ \"a\" :1 ,\"b\":[1,2.50e1] ,\n\t\"enabledPlugins\":{\"k\":true } }"
    );
}

#[test]
fn insert_existing_leaf_is_exists() {
    let src = "{\"enabledPlugins\":{\"k\":false}}";
    let v = json!(true);
    let r = edit_text(
        src,
        &MemberEdit::Insert {
            path: &[EP, "k"],
            value: &v,
        },
    );
    assert_eq!(r.unwrap_err(), EditError::Exists("k".into()));
}

#[test]
fn replace_changes_only_the_value_bytes() {
    let src = "{ \"a\" : 1 ,\n \"enabledPlugins\" : { \"k\" :  false  , \"z\": 2.50 } }\n";
    let v = json!(true);
    let (out, o) = edit_text(
        src,
        &MemberEdit::Replace {
            path: &[EP, "k"],
            value: &v,
        },
    )
    .unwrap();
    assert_eq!(
        out,
        "{ \"a\" : 1 ,\n \"enabledPlugins\" : { \"k\" :  true  , \"z\": 2.50 } }\n"
    );
    assert!(o.changed);
    let r = edit_text(
        src,
        &MemberEdit::Replace {
            path: &[EP, "nope"],
            value: &v,
        },
    );
    assert_eq!(r.unwrap_err(), EditError::Missing("nope".into()));
}

#[test]
fn remove_restores_the_original_bytes_exactly() {
    let fixtures: Vec<(&str, Vec<&str>)> = vec![
        (
            "{\n    \"enabledPlugins\": {\n        \"a@m\": true\n    }\n}\n",
            vec![EP, "w@scn-o-r"],
        ),
        (
            "{\n  \"theme\": \"dark\"\n}\n",
            vec!["extraKnownMarketplaces", "scn-o-r"],
        ),
        ("{}", vec![EP, "k"]),
        ("{\"a\":1}", vec![EP, "k"]),
        ("{\r\n  \"a\": 1\r\n}", vec!["k"]),
        (
            "{ \"a\" :1 ,\"b\":[1,2.50e1] ,\n\t\"enabledPlugins\":{ } }",
            vec![EP, "k"],
        ),
        ("{\n  \"enabledPlugins\": {}\n}\n", vec![EP, "k"]),
        ("{ \"a\":1}", vec!["x", "y"]),
    ];
    for (src, path) in fixtures {
        let (ins_text, o) = ins(src, &path, json!({"v": [1, 2]}));
        let (back, r) = rm(&ins_text, &path, o.created_parents);
        assert_eq!(back, src, "fixture {src:?}");
        assert!(r.changed);
    }
}

#[test]
fn remove_absent_is_unchanged() {
    let src = "{\n  \"enabledPlugins\": {\"a\": true}\n}\n";
    let (out, o) = rm(src, &[EP, "nope"], 1);
    assert_eq!(out, src);
    assert!(!o.changed);
    let (out, o) = rm(src, &["other", "nope"], 1);
    assert_eq!(out, src);
    assert!(!o.changed);
}

#[test]
fn remove_reports_file_now_empty() {
    let (out, o) = rm("{\"enabledPlugins\":{\"k\":true}}", &[EP, "k"], 1);
    assert_eq!(out, "{}");
    assert!(o.file_now_empty);
}

#[test]
fn duplicate_key_on_path_is_refused() {
    let src = "{\"enabledPlugins\":{\"a\":1},\"enabledPlugins\":{}}";
    let v = json!(true);
    let r = edit_text(
        src,
        &MemberEdit::Insert {
            path: &[EP, "k"],
            value: &v,
        },
    );
    assert_eq!(r.unwrap_err(), EditError::Duplicate(EP.into()));
    let src = "{\"enabledPlugins\":{\"k\":1,\"k\":2}}";
    let r = edit_text(
        src,
        &MemberEdit::Remove {
            path: &[EP, "k"],
            drop_empty_parents: 0,
        },
    );
    assert_eq!(r.unwrap_err(), EditError::Duplicate("k".into()));
}

#[test]
fn non_object_on_path_is_refused() {
    let v = json!(true);
    let r = edit_text(
        "{\"enabledPlugins\": []}",
        &MemberEdit::Insert {
            path: &[EP, "k"],
            value: &v,
        },
    );
    assert_eq!(r.unwrap_err(), EditError::NotAnObject(EP.into()));
}

#[test]
fn bom_comments_and_invalid_json_are_refused() {
    let v = json!(true);
    for src in [
        "\u{feff}{}",
        "{ // c\n}",
        "{ /* c */ }",
        "{\"a\":1,}",
        "{\"a\":",
        "[]",
        "",
    ] {
        let r = edit_text(
            src,
            &MemberEdit::Insert {
                path: &["k"],
                value: &v,
            },
        );
        assert!(
            matches!(r, Err(EditError::NotJson) | Err(EditError::NotAnObject(_))),
            "{src:?}: {r:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn symlink_is_refused() {
    let d = tmp();
    let target = d.path().join("elsewhere.json");
    fs::write(&target, "{}").unwrap();
    let link = d.path().join("settings.json");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let v = json!(true);
    let edit = MemberEdit::Insert {
        path: &["k"],
        value: &v,
    };
    assert_eq!(
        edit_file(&link, &edit, true, &|_| {}).unwrap_err(),
        EditError::Symlink
    );
    assert_eq!(read_member(&link, &["k"]).unwrap_err(), EditError::Symlink);
    assert_eq!(
        delete_if_empty_object(&link).unwrap_err(),
        EditError::Symlink
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), "{}");
    assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
}

#[test]
fn not_utf8_is_refused() {
    let d = tmp();
    let p = d.path().join("s.json");
    fs::write(&p, [b'{', 0xff, b'}']).unwrap();
    let v = json!(true);
    let edit = MemberEdit::Insert {
        path: &["k"],
        value: &v,
    };
    assert_eq!(
        edit_file(&p, &edit, false, &|_| {}).unwrap_err(),
        EditError::NotUtf8
    );
    assert_eq!(fs::read(&p).unwrap(), [b'{', 0xff, b'}']);
}

#[cfg(unix)]
#[test]
fn absent_file_is_created_only_with_create() {
    use std::os::unix::fs::PermissionsExt;
    let d = tmp();
    let p = d.path().join("settings.json");
    let v = json!(true);
    let edit = MemberEdit::Insert {
        path: &[EP, "k"],
        value: &v,
    };
    assert_eq!(
        edit_file(&p, &edit, false, &|_| {}).unwrap_err(),
        EditError::Io("not found".into())
    );
    assert!(!p.exists());
    let o = edit_file(&p, &edit, true, &|_| {}).unwrap();
    assert!(o.created_file && o.changed);
    assert_eq!(
        fs::read_to_string(&p).unwrap(),
        "{\n  \"enabledPlugins\": {\"k\":true}\n}\n"
    );
    assert_eq!(
        fs::metadata(&p).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // A blank file counts as absent.
    let q = d.path().join("blank.json");
    fs::write(&q, " \n").unwrap();
    let o = edit_file(&q, &edit, true, &|_| {}).unwrap();
    // The file was there (blank): Scenery did not create it.
    assert!(!o.created_file && o.changed);
    assert_eq!(
        fs::read_to_string(&q).unwrap(),
        fs::read_to_string(&p).unwrap()
    );
    assert_eq!(
        edit_file(
            &d.path().join("b2.json"),
            &MemberEdit::Insert {
                path: &["k"],
                value: &v
            },
            true,
            &|_| {}
        )
        .unwrap()
        .created_parents,
        0
    );
}

#[cfg(unix)]
#[test]
fn edit_file_edits_in_place_and_keeps_mode() {
    use std::os::unix::fs::PermissionsExt;
    let d = tmp();
    let p = d.path().join("s.json");
    fs::write(&p, "{\n  \"a\": 1\n}\n").unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o640)).unwrap();
    let v = json!("x");
    let o = edit_file(
        &p,
        &MemberEdit::Insert {
            path: &["k"],
            value: &v,
        },
        false,
        &|_| {},
    )
    .unwrap();
    assert!(o.changed && !o.created_file);
    assert_eq!(
        fs::read_to_string(&p).unwrap(),
        "{\n  \"k\": \"x\",\n  \"a\": 1\n}\n"
    );
    assert_eq!(
        fs::metadata(&p).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert_eq!(read_member(&p, &["k"]).unwrap(), Some(json!("x")));
    assert_eq!(read_member(&p, &["zz"]).unwrap(), None);
    assert_eq!(
        read_member(&d.path().join("none.json"), &["k"]).unwrap(),
        None
    );
    // No lock file is created.
    assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
}

#[test]
fn file_changing_between_read_and_write_is_retried() {
    let d = tmp();
    let p = d.path().join("s.json");
    fs::write(&p, "{\"a\":1}").unwrap();
    let calls = Cell::new(0);
    let hook = |path: &Path| {
        if calls.get() == 0 {
            fs::write(path, "{\"b\": 2}").unwrap();
        }
        calls.set(calls.get() + 1);
    };
    let v = json!(true);
    let o = edit_file(
        &p,
        &MemberEdit::Insert {
            path: &["k"],
            value: &v,
        },
        false,
        &hook,
    )
    .unwrap();
    assert!(o.changed);
    assert_eq!(fs::read_to_string(&p).unwrap(), "{\"k\":true,\"b\": 2}");
    assert_eq!(calls.get(), 2);
}

#[test]
fn file_that_keeps_changing_is_refused() {
    let d = tmp();
    let p = d.path().join("s.json");
    fs::write(&p, "{\"a\":1}").unwrap();
    let n = Cell::new(0);
    let hook = |path: &Path| {
        n.set(n.get() + 1);
        fs::write(path, format!("{{\"n\":{}}}", n.get())).unwrap();
    };
    let v = json!(true);
    let r = edit_file(
        &p,
        &MemberEdit::Insert {
            path: &["k"],
            value: &v,
        },
        false,
        &hook,
    );
    assert_eq!(r.unwrap_err(), EditError::KeepsChanging);
    assert_eq!(n.get(), 3);
    assert_eq!(fs::read_to_string(&p).unwrap(), "{\"n\":3}");
}

#[test]
fn rewrite_after_write_fails_verification() {
    let d = tmp();
    let p = d.path().join("s.json");
    fs::write(&p, "{\"a\":1}").unwrap();
    let v = json!(true);
    let r = edit_file_with(
        &p,
        &MemberEdit::Insert {
            path: &["k"],
            value: &v,
        },
        false,
        &|_| {},
        &|path| fs::write(path, "{\"a\":1}").unwrap(),
    );
    assert_eq!(r.unwrap_err(), EditError::VerifyFailed);
}

#[test]
fn delete_if_empty_object_only_deletes_braces() {
    let d = tmp();
    for (name, body, gone) in [
        ("a.json", "{}", true),
        ("b.json", " {\n}\n", true),
        ("c.json", "{\"a\":1}", false),
        ("d.json", "", false),
        ("e.json", "[]", false),
        ("f.json", "{ // c\n}", false),
    ] {
        let p = d.path().join(name);
        fs::write(&p, body).unwrap();
        assert_eq!(delete_if_empty_object(&p).unwrap(), gone, "{name}");
        assert_eq!(p.exists(), !gone, "{name}");
    }
    assert!(!delete_if_empty_object(&d.path().join("none.json")).unwrap());
}

#[test]
fn messages_name_the_label() {
    let m = EditError::Duplicate("enabledPlugins".into()).message("~/.claude/settings.json");
    assert!(m.contains("~/.claude/settings.json") && m.contains("enabledPlugins"));
    assert!(EditError::Symlink.message("L").contains('L'));
}

#[test]
fn remove_on_absent_or_blank_file_is_ok_unchanged() {
    let d = tmp();
    let edit = MemberEdit::Remove {
        path: &[EP, "k"],
        drop_empty_parents: 1,
    };
    let none = d.path().join("none.json");
    for create in [false, true] {
        let o = edit_file(&none, &edit, create, &|_| {}).unwrap();
        assert!(!o.changed && !o.created_file, "create={create}");
        assert!(!none.exists());
    }
    let blank = d.path().join("blank.json");
    fs::write(&blank, " \n").unwrap();
    for create in [false, true] {
        let o = edit_file(&blank, &edit, create, &|_| {}).unwrap();
        assert!(!o.changed && !o.created_file, "create={create}");
        assert_eq!(fs::read_to_string(&blank).unwrap(), " \n");
    }
}

#[test]
fn blank_file_is_not_reported_as_created() {
    let d = tmp();
    let v = json!(true);
    let edit = MemberEdit::Insert {
        path: &["k"],
        value: &v,
    };
    let blank = d.path().join("blank.json");
    fs::write(&blank, "\n\n").unwrap();
    assert!(
        !edit_file(&blank, &edit, true, &|_| {})
            .unwrap()
            .created_file
    );
    let absent = d.path().join("absent.json");
    assert!(
        edit_file(&absent, &edit, true, &|_| {})
            .unwrap()
            .created_file
    );
}

#[test]
fn delete_if_empty_object_rechecks_before_unlinking() {
    let d = tmp();
    let p = d.path().join("s.json");
    fs::write(&p, "{}").unwrap();
    // The file gains a member after the first look.
    let deleted =
        delete_if_empty_object_with(&p, &|path| fs::write(path, "{\"a\":1}").unwrap()).unwrap();
    assert!(!deleted);
    assert_eq!(fs::read_to_string(&p).unwrap(), "{\"a\":1}");
    // Unchanged between the looks: deleted.
    fs::write(&p, "{}").unwrap();
    assert!(delete_if_empty_object_with(&p, &|_| {}).unwrap());
    assert!(!p.exists());
}

#[test]
fn shared_created_parent_round_trips_to_the_original_bytes() {
    let src = "{\n    \"model\" : \"sonnet\" ,\n  \"x\": 1\n}";
    let (a, oa) = ins(src, &[EP, "a@m"], json!(true));
    assert_eq!(oa.created_parents, 1);
    let (b, ob) = ins(&a, &[EP, "b@m"], json!(true));
    assert_eq!(ob.created_parents, 0);
    // Reverse order: the later insert drops nothing, the earlier drops the
    // parent it created.
    let (c, _) = rm(&b, &[EP, "b@m"], ob.created_parents);
    let (d, _) = rm(&c, &[EP, "a@m"], oa.created_parents);
    assert_eq!(d, src);
}

#[test]
fn stacked_inserts_come_out_in_any_order_to_the_original_bytes() {
    for src in [
        "{\n  \"model\": \"x\"\n}\n",
        "{ \"model\": 1 }",
        "{\"model\":1}",
        "{\n    \"m\" : 1 ,\n  \"n\": 2\n}",
    ] {
        let (a, _) = ins(src, &["pa"], json!(1));
        let (b, _) = ins(&a, &["pb"], json!(2));
        let (c, _) = ins(&b, &["pc"], json!(3));
        for order in [
            ["pa", "pb", "pc"],
            ["pa", "pc", "pb"],
            ["pb", "pa", "pc"],
            ["pb", "pc", "pa"],
            ["pc", "pa", "pb"],
            ["pc", "pb", "pa"],
        ] {
            let mut cur = c.clone();
            for k in order {
                cur = rm(&cur, &[k], 0).0;
            }
            assert_eq!(cur, src, "order {order:?}");
        }
    }
}

// ── Array elements ────────────────────────────────────────────────────────────

fn app(text: &str, path: &[&str], v: &Value) -> String {
    edit_text(text, &MemberEdit::Append { path, value: v })
        .unwrap()
        .0
}

fn rme(text: &str, path: &[&str], v: &Value) -> (String, EditOutcome) {
    edit_text(text, &MemberEdit::RemoveElement { path, value: v }).unwrap()
}

#[test]
fn append_then_remove_element_is_byte_exact() {
    let v = json!({"type": "command", "command": "x"});
    let sources = [
        "{\n  \"hooks\": {\n    \"Stop\": [\n      {\"a\": 1},\n      {\"b\": 2}\n    ]\n  }\n}\n",
        "{\"hooks\":{\"Stop\":[{\"a\":1}, {\"b\":2}]}}",
        "{\"hooks\":{\"Stop\":[]}}",
        "{\"hooks\":{\"Stop\":[ ]}}",
        "{\n  \"hooks\": {\n    \"Stop\": [\n    ]\n  }\n}\n",
        "{\r\n  \"hooks\": {\r\n    \"Stop\": [\r\n      1\r\n    ]\r\n  }\r\n}\r\n",
        "{\"hooks\":{\"Stop\":[1]}}",
        "{\"hooks\":{\"Stop\":[1,2,3]}} ",
    ];
    for src in sources {
        let added = app(src, &["hooks", "Stop"], &v);
        assert_ne!(added, src);
        let (back, o) = rme(&added, &["hooks", "Stop"], &v);
        assert_eq!(back, src, "pair on {src:?}");
        assert!(o.changed);
    }
}

#[test]
fn append_copies_the_last_elements_indentation() {
    let src = "{\n  \"a\": [\n    1,\n    2\n  ]\n}\n";
    assert_eq!(
        app(src, &["a"], &json!(3)),
        "{\n  \"a\": [\n    1,\n    2,\n    3\n  ]\n}\n"
    );
    assert_eq!(app("{\"a\":[]}", &["a"], &json!("x")), "{\"a\":[\"x\"]}");
}

#[test]
fn remove_element_takes_the_last_equal_one_and_ignores_unequal() {
    let (out, o) = rme("{\"a\":[1,2,1,3]}", &["a"], &json!(1));
    assert_eq!(out, "{\"a\":[1,2,3]}");
    assert!(o.changed);
    // A middle or first element goes with its comma.
    assert_eq!(rme("{\"a\":[1,2,3]}", &["a"], &json!(1)).0, "{\"a\":[2,3]}");
    // Parsed compare: spelling does not matter.
    assert_eq!(
        rme(
            "{\"a\":[{\"x\":1,\"y\":2}]}",
            &["a"],
            &json!({"y": 2, "x": 1})
        )
        .0,
        "{\"a\":[]}"
    );
    for src in ["{\"a\":[1,2]}", "{\"b\":[1]}", "{}"] {
        let (out, o) = rme(src, &["a"], &json!(9));
        assert_eq!(out, src);
        assert!(!o.changed);
    }
}

#[cfg(unix)]
#[test]
fn append_refuses_a_non_array_and_a_link() {
    let v = json!(1);
    let e = edit_text(
        "{\"a\":{}}",
        &MemberEdit::Append {
            path: &["a"],
            value: &v,
        },
    )
    .unwrap_err();
    assert!(matches!(e, EditError::NotAnArray(_)));
    let e = edit_text(
        "{}",
        &MemberEdit::Append {
            path: &["a"],
            value: &v,
        },
    )
    .unwrap_err();
    assert!(matches!(e, EditError::Missing(_)));
    let e = edit_text(
        "{\"a\":1}",
        &MemberEdit::RemoveElement {
            path: &["a"],
            value: &v,
        },
    )
    .unwrap_err();
    assert!(matches!(e, EditError::NotAnArray(_)));

    let d = tmp();
    let target = d.path().join("t.json");
    fs::write(&target, "{\"a\":[]}").unwrap();
    let link = d.path().join("hooks.json");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert_eq!(
        edit_file(
            &link,
            &MemberEdit::Append {
                path: &["a"],
                value: &v
            },
            true,
            &|_| {}
        )
        .unwrap_err(),
        EditError::Symlink
    );
    assert_eq!(elements_at(&link, &["a"]).unwrap_err(), EditError::Symlink);
    assert_eq!(fs::read_to_string(&target).unwrap(), "{\"a\":[]}");
}

#[test]
fn messages_name_the_file_given() {
    let m = EditError::NotJson.message("~/.cursor/hooks.json");
    assert!(
        m.starts_with("~/.cursor/hooks.json is not plain JSON"),
        "{m}"
    );
    assert!(EditError::NotAnArray("hooks".into())
        .message("~/.cursor/hooks.json")
        .contains("~/.cursor/hooks.json"));
    assert_eq!(
        super::json_edit::scan_fail("~/.cursor/hooks.json"),
        "~/.cursor/hooks.json could not be read safely for a byte-exact edit."
    );
}

#[test]
fn array_edits_work_on_files_and_elements_at_reads() {
    let d = tmp();
    let f = d.path().join("hooks.json");
    fs::write(&f, "{\n  \"a\": [\n    1\n  ]\n}\n").unwrap();
    let v = json!(2);
    let o = edit_file(
        &f,
        &MemberEdit::Append {
            path: &["a"],
            value: &v,
        },
        false,
        &|_| {},
    )
    .unwrap();
    assert!(o.changed);
    assert_eq!(
        elements_at(&f, &["a"]).unwrap(),
        Some(vec![json!(1), json!(2)])
    );
    assert_eq!(elements_at(&f, &["zz"]).unwrap(), None);
    assert_eq!(
        elements_at(&d.path().join("none.json"), &["a"]).unwrap(),
        None
    );
    edit_file(
        &f,
        &MemberEdit::RemoveElement {
            path: &["a"],
            value: &v,
        },
        false,
        &|_| {},
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(&f).unwrap(),
        "{\n  \"a\": [\n    1\n  ]\n}\n"
    );
    // On an absent file a removal is a no-op.
    let none = d.path().join("none.json");
    let o = edit_file(
        &none,
        &MemberEdit::RemoveElement {
            path: &["a"],
            value: &v,
        },
        false,
        &|_| {},
    )
    .unwrap();
    assert!(!o.changed && !none.exists());
}
