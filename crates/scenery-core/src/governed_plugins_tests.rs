#![allow(clippy::unwrap_used)]

use super::*;

fn state(dir: &tempfile::TempDir) -> AppState {
    let root = camino::Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    AppState::bootstrap_in(root).unwrap()
}

#[test]
fn a_recorded_plugin_survives_a_restart_and_is_forgotten() {
    let dir = tempfile::tempdir().unwrap();
    record(&state(&dir), "toolkit", "inst-1", "1.0.0").unwrap();
    record(&state(&dir), "toolkit", "inst-2", "1.1.0").unwrap();
    let again = state(&dir);
    let conn = Connection::open(&again.db_path).unwrap();
    assert_eq!(
        get(&conn, "toolkit"),
        Some(GovernedPlugin {
            slug: "toolkit".into(),
            installation_id: "inst-2".into(),
            version: "1.1.0".into(),
        })
    );
    assert_eq!(list(&conn).len(), 1);
    assert!(forget(&again, "toolkit").unwrap());
    assert!(!forget(&again, "toolkit").unwrap());
    assert_eq!(get(&conn, "toolkit"), None);
}

#[test]
fn a_plugin_s_mcp_children_are_found_by_source() {
    let dir = tempfile::tempdir().unwrap();
    let st = state(&dir);
    for (id, name) in [("srv-a", "Alpha"), ("srv-b", "Beta"), ("srv-c", "Gamma")] {
        st.upsert_mcp_install(&crate::state::McpInstallRow {
            mcp_server_id: id.into(),
            installation_id: format!("inst-{id}"),
            mcp_server_name: name.into(),
            package_source: "npm".into(),
            version_pin: None,
            server_config: None,
            auth_type: "none".into(),
            gateway_server_id: None,
            gateway_url: None,
        })
        .unwrap();
    }
    set_mcp_source(&st, "srv-a", "plugin:toolkit").unwrap();
    set_mcp_source(&st, "srv-b", "user").unwrap();
    set_mcp_source(&st, "srv-c", "plugin:other").unwrap();
    set_mcp_source(&st, "srv-b", "plugin:toolkit").unwrap();
    let conn = Connection::open(&st.db_path).unwrap();
    assert_eq!(
        mcp_children(&conn, "toolkit"),
        vec![
            ("srv-a".into(), "inst-srv-a".into(), "Alpha".into()),
            ("srv-b".into(), "inst-srv-b".into(), "Beta".into()),
        ]
    );
    assert_eq!(mcp_parent(&conn, "srv-c").as_deref(), Some("other"));
    set_mcp_source(&st, "srv-c", "user").unwrap();
    assert_eq!(mcp_parent(&conn, "srv-c"), None);
    assert_eq!(mcp_parent(&conn, "srv-x"), None);
}
