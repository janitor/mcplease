use std::{collections::BTreeMap, sync::Arc};

use async_trait::async_trait;
use mcplease::{
    catalog::ToolCatalog,
    error::Result,
    mcp::Tool,
    router::ToolRouter,
    upstream::{BoxedUpstream, UpstreamTransport},
};
use serde_json::{json, Value};
use tokio::sync::Mutex;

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
    catalog
        .add_upstream_tools("github", vec![tool("search")])
        .unwrap();

    let tools = catalog.list_tools();
    assert_eq!(tools[0].name, "github_search");
    assert_eq!(tools[0].description.as_deref(), Some("search description"));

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
