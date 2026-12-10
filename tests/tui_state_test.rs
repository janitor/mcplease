use std::os::unix::net::UnixListener;

use mcplease::{
    mcp::Tool,
    reload::socket::reload_socket_path,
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

    let daemon = UnixListener::bind(reload_socket_path(&config_path)).unwrap();
    daemon.set_nonblocking(true).unwrap();
    let mut app = TuiApp::new(config_path).unwrap();
    app.next_screen();
    app.toggle_selected().unwrap();

    let connection = open_database(&db_path).unwrap();
    assert!(is_tool_disabled(&connection, "github_search").unwrap());
    daemon.accept().expect("the daemon to be told");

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

#[test]
fn tui_filters_tools_by_namespace_and_hint() {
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
        vec![
            ("search".to_string(), {
                let mut tool = Tool::new("github_search");
                tool.annotations = Some(json!({"readOnlyHint": true}));
                tool
            }),
            ("create".to_string(), {
                let mut tool = Tool::new("github_create");
                tool.annotations = Some(json!({"readOnlyHint": false}));
                tool
            }),
        ],
    )
    .unwrap();
    record_known_tools(
        &connection,
        "linear",
        vec![("create".to_string(), {
            let mut tool = Tool::new("linear_create");
            tool.annotations = Some(json!({"readOnlyHint": false}));
            tool
        })],
    )
    .unwrap();
    drop(connection);

    let mut app = TuiApp::new(config_path).unwrap();
    assert_eq!(
        visible_tool_names(&app),
        vec!["github_create", "github_search", "linear_create"]
    );

    app.cycle_tool_namespace_filter();
    assert_eq!(app.tool_namespace_filter(), Some("github"));
    assert_eq!(
        visible_tool_names(&app),
        vec!["github_create", "github_search"]
    );

    app.cycle_tool_hint_filter();
    assert_eq!(app.tool_hint_filter(), Some("read-only"));
    assert_eq!(visible_tool_names(&app), vec!["github_search"]);

    app.next_screen();
    app.toggle_selected().unwrap();
    let connection = open_database(&db_path).unwrap();
    assert!(is_tool_disabled(&connection, "github_search").unwrap());
    assert!(!is_tool_disabled(&connection, "github_create").unwrap());
    drop(connection);

    app.reset_tool_filters();
    assert_eq!(app.tool_namespace_filter(), None);
    assert_eq!(app.tool_hint_filter(), None);
    assert_eq!(
        visible_tool_names(&app),
        vec!["github_create", "github_search", "linear_create"]
    );
}

#[test]
fn tui_filters_tools_by_enabled_state() {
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
        vec![
            ("search".to_string(), Tool::new("github_search")),
            ("create".to_string(), Tool::new("github_create")),
        ],
    )
    .unwrap();
    drop(connection);

    let mut app = TuiApp::new(config_path).unwrap();
    app.next_screen();
    app.toggle_selected().unwrap();

    assert_eq!(app.tool_state_filter(), None);
    assert_eq!(
        visible_tool_names(&app),
        vec!["github_create", "github_search"]
    );

    app.cycle_tool_state_filter();
    assert_eq!(app.tool_state_filter(), Some("enabled"));
    assert_eq!(visible_tool_names(&app), vec!["github_search"]);

    app.cycle_tool_state_filter();
    assert_eq!(app.tool_state_filter(), Some("disabled"));
    assert_eq!(visible_tool_names(&app), vec!["github_create"]);

    app.cycle_tool_state_filter();
    assert_eq!(app.tool_state_filter(), None);
    assert_eq!(
        visible_tool_names(&app),
        vec!["github_create", "github_search"]
    );

    app.cycle_tool_state_filter();
    app.reset_tool_filters();
    assert_eq!(app.tool_state_filter(), None);
}

fn visible_tool_names(app: &TuiApp) -> Vec<&str> {
    app.visible_tool_rows()
        .into_iter()
        .map(|row| row.exposed_name.as_str())
        .collect()
}
