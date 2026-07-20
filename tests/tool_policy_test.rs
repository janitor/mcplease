use mcplease::{
    mcp::Tool,
    storage::open_database,
    tool_policy::{
        disabled_tool_names, is_tool_disabled, list_tool_rows, record_known_tools,
        set_tool_disabled, sync_known_tools,
    },
};
use serde_json::json;
use tempfile::NamedTempFile;

fn tool(name: &str) -> Tool {
    let mut tool = Tool::new(name);
    tool.description = Some(format!("{name} description"));
    tool
}

#[test]
fn record_known_tools_upserts_rows_for_tui() {
    let file = NamedTempFile::new().unwrap();
    let connection = open_database(file.path()).unwrap();

    record_known_tools(
        &connection,
        "github",
        vec![("search".to_string(), tool("github_search"))],
    )
    .unwrap();
    record_known_tools(
        &connection,
        "github",
        vec![("search".to_string(), {
            let mut tool = Tool::new("github_search");
            tool.description = Some("new description".to_string());
            tool.input_schema = json!({
                "type": "object",
                "properties": {
                    "q": {"type": "string"}
                }
            });
            tool
        })],
    )
    .unwrap();

    let rows = list_tool_rows(&connection).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].namespace, "github");
    assert_eq!(rows[0].original_name, "search");
    assert_eq!(rows[0].exposed_name, "github_search");
    assert_eq!(rows[0].description.as_deref(), Some("new description"));
    assert!(!rows[0].disabled);
}

#[test]
fn record_known_tools_exposes_mcp_tool_hints_for_tui() {
    let file = NamedTempFile::new().unwrap();
    let connection = open_database(file.path()).unwrap();

    record_known_tools(
        &connection,
        "github",
        vec![("search".to_string(), {
            let mut tool = tool("github_search");
            tool.annotations = Some(json!({
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }));
            tool
        })],
    )
    .unwrap();

    let rows = list_tool_rows(&connection).unwrap();
    assert_eq!(
        rows[0].hints,
        vec!["read-only", "non-destructive", "idempotent", "closed-world"]
    );
}

#[test]
fn disabled_tools_can_be_toggled_and_listed() {
    let file = NamedTempFile::new().unwrap();
    let connection = open_database(file.path()).unwrap();

    record_known_tools(
        &connection,
        "github",
        vec![("search".to_string(), tool("github_search"))],
    )
    .unwrap();

    assert!(!is_tool_disabled(&connection, "github_search").unwrap());
    set_tool_disabled(&connection, "github_search", true).unwrap();
    assert!(is_tool_disabled(&connection, "github_search").unwrap());
    assert!(disabled_tool_names(&connection)
        .unwrap()
        .contains("github_search"));

    let rows = list_tool_rows(&connection).unwrap();
    assert!(rows[0].disabled);

    set_tool_disabled(&connection, "github_search", false).unwrap();
    assert!(!is_tool_disabled(&connection, "github_search").unwrap());
    assert!(disabled_tool_names(&connection).unwrap().is_empty());
}

#[test]
fn sync_known_tools_hides_stale_tools_but_preserves_disabled_state() {
    let file = NamedTempFile::new().unwrap();
    let connection = open_database(file.path()).unwrap();

    sync_known_tools(
        &connection,
        "github",
        vec![
            ("search".to_string(), tool("github_search")),
            ("create".to_string(), tool("github_create")),
        ],
    )
    .unwrap();
    set_tool_disabled(&connection, "github_create", true).unwrap();

    sync_known_tools(
        &connection,
        "github",
        vec![("search".to_string(), tool("github_search"))],
    )
    .unwrap();

    let rows = list_tool_rows(&connection).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].exposed_name, "github_search");
    assert!(is_tool_disabled(&connection, "github_create").unwrap());

    sync_known_tools(
        &connection,
        "github",
        vec![
            ("search".to_string(), tool("github_search")),
            ("create".to_string(), tool("github_create")),
        ],
    )
    .unwrap();

    let rows = list_tool_rows(&connection).unwrap();
    let returned = rows
        .iter()
        .find(|row| row.exposed_name == "github_create")
        .unwrap();
    assert!(returned.disabled);
}
