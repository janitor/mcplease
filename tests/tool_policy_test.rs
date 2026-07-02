use mcplease::{
    mcp::Tool,
    storage::open_database,
    tool_policy::{
        disabled_tool_names, is_tool_disabled, list_tool_rows, record_known_tools,
        set_tool_disabled,
    },
};
use serde_json::json;
use tempfile::NamedTempFile;

fn tool(name: &str) -> Tool {
    Tool {
        name: name.to_string(),
        description: Some(format!("{name} description")),
        input_schema: json!({"type": "object"}),
    }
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
        vec![(
            "search".to_string(),
            Tool {
                name: "github_search".to_string(),
                description: Some("new description".to_string()),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "q": {"type": "string"}
                    }
                }),
            },
        )],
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
