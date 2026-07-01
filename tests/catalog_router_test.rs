use serde_json::json;

use mcplease::{catalog::ToolCatalog, mcp::Tool};

fn tool(name: &str) -> Tool {
    Tool {
        name: name.to_string(),
        description: Some(format!("{name} description")),
        input_schema: json!({"type": "object"}),
    }
}

#[test]
fn catalog_namespaces_tools_and_preserves_original_name() {
    let mut catalog = ToolCatalog::default();
    catalog.add_upstream_tools("github", vec![tool("search")]).unwrap();

    let tools = catalog.list_tools();
    assert_eq!(tools[0].name, "github.search");
    assert_eq!(tools[0].description.as_deref(), Some("search description"));

    let mapping = catalog.resolve("github.search").unwrap();
    assert_eq!(mapping.namespace, "github");
    assert_eq!(mapping.original_name, "search");
}

#[test]
fn resolving_unknown_tool_fails() {
    let catalog = ToolCatalog::default();

    let err = catalog.resolve("github.search").unwrap_err().to_string();

    assert!(err.contains("unknown tool"));
}
