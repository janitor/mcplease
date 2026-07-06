use std::{collections::BTreeMap, sync::Arc};

use async_trait::async_trait;
use mcplease::{
    catalog::{expose_upstream_tools, rewrite_tool_references, ToolCatalog},
    error::Result,
    mcp::Tool,
    router::ToolRouter,
    upstream::{BoxedUpstream, UpstreamTransport},
};
use serde_json::{json, Value};
use tokio::sync::Mutex;

fn tool(name: &str) -> Tool {
    let mut tool = Tool::new(name);
    tool.description = Some("Upstream tool".to_string());
    tool
}

#[test]
fn expose_upstream_tools_preserves_title_and_output_schema() {
    let mut tool = Tool::new("search");
    tool.title = Some("Search".to_string());
    tool.output_schema = Some(json!({"type": "object"}));

    let exposed = expose_upstream_tools("github", vec![tool]);

    assert_eq!(exposed[0].1.title.as_deref(), Some("Search"));
    assert!(exposed[0].1.output_schema.is_some());
}

#[test]
fn catalog_remove_upstream_bumps_generation() {
    let mut catalog = ToolCatalog::default();
    let initial = catalog.generation();
    catalog
        .add_upstream_tools("github", vec![tool("search")])
        .unwrap();
    assert!(catalog.generation() > initial);

    let after_add = catalog.generation();
    catalog.remove_upstream("github");
    assert!(catalog.generation() > after_add);
}

#[test]
fn rewrite_replaces_backtick_quoted_and_bare_tool_names() {
    let names = vec!["list_connections".to_string(), "query".to_string()];

    let input = "Call `list_connections` first, then \"query\", then query.";
    let output = rewrite_tool_references(input, "tablepro", &names);

    assert_eq!(
        output,
        "Call `tablepro_list_connections` first, then \"tablepro_query\", then tablepro_query."
    );
}

#[test]
fn rewrite_prefers_longer_tool_names_first() {
    let names = vec!["search".to_string(), "search_repositories".to_string()];

    let input = "Use `search_repositories` and `search`.";
    let output = rewrite_tool_references(input, "github", &names);

    assert_eq!(
        output,
        "Use `github_search_repositories` and `github_search`."
    );
}

#[test]
fn rewrite_does_not_touch_unknown_names() {
    let names = vec!["query".to_string()];

    let input = "See fibery_search for cross-upstream usage.";
    let output = rewrite_tool_references(input, "tablepro", &names);

    assert_eq!(output, input);
}

#[test]
fn rewrite_does_not_replace_substring_inside_longer_identifier() {
    let names = vec!["search".to_string()];

    let input = "Use github_search when already prefixed.";
    let output = rewrite_tool_references(input, "github", &names);

    assert_eq!(output, input);
}

#[test]
fn catalog_rewrites_intra_upstream_tool_references_in_description() {
    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools(
            "tablepro",
            vec![
                {
                    let mut tool = Tool::new("list_connections");
                    tool.description =
                        Some("Lists connections. Use query after `list_connections`.".to_string());
                    tool
                },
                {
                    let mut tool = Tool::new("query");
                    tool.description =
                        Some("Run query once list_connections is ready.".to_string());
                    tool
                },
            ],
        )
        .unwrap();

    let mut tools = catalog.list_tools();
    tools.sort_by(|a, b| a.name.cmp(&b.name));

    assert_eq!(tools[0].name, "tablepro_list_connections");
    assert_eq!(
        tools[0].description.as_deref(),
        Some("Lists connections. Use tablepro_query after `tablepro_list_connections`.")
    );
    assert_eq!(tools[1].name, "tablepro_query");
    assert_eq!(
        tools[1].description.as_deref(),
        Some("Run tablepro_query once tablepro_list_connections is ready.")
    );
}

#[test]
fn expose_upstream_tools_returns_original_and_rewritten_exposed_tools() {
    let exposed = mcplease::catalog::expose_upstream_tools(
        "tablepro",
        vec![
            {
                let mut tool = Tool::new("list_connections");
                tool.description = Some("Use query after list_connections.".to_string());
                tool
            },
            {
                let mut tool = Tool::new("query");
                tool.description = Some("Run query.".to_string());
                tool
            },
        ],
    );

    assert_eq!(exposed[0].0, "list_connections");
    assert_eq!(exposed[0].1.name, "tablepro_list_connections");
    assert_eq!(
        exposed[0].1.description.as_deref(),
        Some("Use tablepro_query after tablepro_list_connections.")
    );
    assert_eq!(exposed[1].0, "query");
    assert_eq!(exposed[1].1.name, "tablepro_query");
}

#[test]
fn catalog_namespaces_tools_and_preserves_original_name() {
    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("github", vec![tool("search")])
        .unwrap();

    let tools = catalog.list_tools();
    assert_eq!(tools[0].name, "github_search");
    assert_eq!(tools[0].description.as_deref(), Some("Upstream tool"));

    let mapping = catalog.resolve("github_search").unwrap();
    assert_eq!(mapping.namespace, "github");
    assert_eq!(mapping.original_name, "search");
}

#[test]
fn resolving_unknown_tool_fails() {
    let catalog = ToolCatalog::default();

    let err = catalog.resolve("github.search").unwrap_err().to_string();

    assert!(err.contains("unknown tool"));
}

#[derive(Default)]
struct FakeUpstream {
    calls: Mutex<Vec<(String, Value)>>,
}

#[async_trait]
impl UpstreamTransport for FakeUpstream {
    async fn initialize(&self) -> Result<()> {
        Ok(())
    }

    async fn list_tools(&self) -> Result<Vec<Tool>> {
        Ok(vec![tool("search")])
    }

    async fn call_tool(&self, original_name: &str, arguments: Value) -> Result<Value> {
        self.calls
            .lock()
            .await
            .push((original_name.to_string(), arguments));
        Ok(json!({"content": [{"type": "text", "text": "ok"}]}))
    }
}

#[tokio::test]
async fn router_calls_original_tool_name_on_matching_upstream() {
    let fake = Arc::new(FakeUpstream::default());
    let mut upstreams: BTreeMap<String, BoxedUpstream> = BTreeMap::new();
    upstreams.insert("github".to_string(), fake.clone());

    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("github", vec![tool("search")])
        .unwrap();

    let router = ToolRouter::new(catalog, upstreams);
    let result = router
        .call("github_search", json!({"query": "rust"}))
        .await
        .unwrap();

    assert_eq!(result["content"][0]["text"], "ok");
    let calls = fake.calls.lock().await;
    assert_eq!(calls[0].0, "search");
    assert_eq!(calls[0].1, json!({"query": "rust"}));
}

#[tokio::test]
async fn router_calls_original_tool_name_for_underscored_tool() {
    let fake = Arc::new(FakeUpstream::default());
    let mut upstreams: BTreeMap<String, BoxedUpstream> = BTreeMap::new();
    upstreams.insert("tablepro".to_string(), fake.clone());

    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("tablepro", vec![tool("list_connections")])
        .unwrap();

    let router = ToolRouter::new(catalog, upstreams);
    let result = router
        .call("tablepro_list_connections", json!({}))
        .await
        .unwrap();

    assert_eq!(result["content"][0]["text"], "ok");
    let calls = fake.calls.lock().await;
    assert_eq!(calls[0].0, "list_connections");
}

#[tokio::test]
async fn router_rejects_unlisted_tool() {
    let router = ToolRouter::new(ToolCatalog::default(), BTreeMap::new());

    let err = router
        .call("search", json!({}))
        .await
        .unwrap_err()
        .to_string();

    assert!(err.contains("unknown tool"));
}

#[tokio::test]
async fn router_rejects_unknown_namespace() {
    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("github", vec![tool("search")])
        .unwrap();
    let router = ToolRouter::new(catalog, BTreeMap::new());

    let err = router
        .call("github_search", json!({}))
        .await
        .unwrap_err()
        .to_string();

    assert!(err.contains("unknown namespace"));
}

#[test]
fn catalog_remove_upstream_drops_exposed_tools() {
    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("github", vec![tool("search")])
        .unwrap();

    let removed = catalog.remove_upstream("github");

    assert_eq!(removed, 1);
    assert!(catalog.list_tools().is_empty());
    assert!(catalog.resolve("github_search").is_err());
}
