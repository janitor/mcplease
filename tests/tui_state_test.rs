use mcplease::{
    mcp::Tool,
    storage::open_database,
    tool_policy::{is_tool_disabled, record_known_tools},
    tui::{Screen, TuiApp},
};
use serde_json::json;
use tempfile::tempdir;

#[test]
fn tui_switches_between_upstreams_and_tools() {
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("config.yaml");
    let db_path = dir.path().join("mcplease.db");
    std::fs::write(
        &config_path,
        format!(
            r#"version: 1
server:
  listen: 127.0.0.1:7331
storage:
  path: {}
upstreams: {{}}
"#,
            db_path.display()
        ),
    )
    .unwrap();

    let mut app = TuiApp::new(config_path).unwrap();
    assert_eq!(app.screen(), Screen::Upstreams);
    app.next_screen();
    assert_eq!(app.screen(), Screen::Tools);
    app.next_screen();
    assert_eq!(app.screen(), Screen::Upstreams);
}

#[test]
fn tui_toggles_selected_tool_disabled_state() {
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("config.yaml");
    let db_path = dir.path().join("mcplease.db");
    std::fs::write(
        &config_path,
        format!(
            r#"version: 1
server:
  listen: 127.0.0.1:7331
storage:
  path: {}
upstreams: {{}}
"#,
            db_path.display()
        ),
    )
    .unwrap();

    let connection = open_database(&db_path).unwrap();
    record_known_tools(
        &connection,
        "github",
        vec![("search".to_string(), Tool::new("github_search"))],
    )
    .unwrap();
    drop(connection);

    let mut app = TuiApp::new(config_path).unwrap();
    app.next_screen();
    app.toggle_selected().unwrap();

    let connection = open_database(&db_path).unwrap();
    assert!(is_tool_disabled(&connection, "github_search").unwrap());

    app.toggle_selected().unwrap();
    assert!(!is_tool_disabled(&connection, "github_search").unwrap());
}

#[test]
fn tui_loads_tool_hints_from_mcp_annotations() {
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("config.yaml");
    let db_path = dir.path().join("mcplease.db");
    std::fs::write(
        &config_path,
        format!(
            r#"version: 1
server:
  listen: 127.0.0.1:7331
storage:
  path: {}
upstreams: {{}}
"#,
            db_path.display()
        ),
    )
    .unwrap();

    let connection = open_database(&db_path).unwrap();
    record_known_tools(
        &connection,
        "github",
        vec![("search".to_string(), {
            let mut tool = Tool::new("github_search");
            tool.annotations = Some(json!({"readOnlyHint": true}));
            tool
        })],
    )
    .unwrap();
    drop(connection);

    let app = TuiApp::new(config_path).unwrap();
    assert_eq!(app.tool_rows()[0].hints, vec!["read-only"]);
}
