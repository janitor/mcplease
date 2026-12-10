use std::{collections::BTreeMap, sync::Arc, time::Duration};

use async_trait::async_trait;
use axum::{
    body::{to_bytes, Body},
    http::{header, Method, Request, StatusCode},
};
use mcplease::{
    catalog::ToolCatalog,
    client_events::ClientEventHub,
    error::{McpleaseError, Result},
    mcp::{JsonRpcResponse, Tool},
    router::ToolRouter,
    server::app,
    session::ClientSessions,
    stats::StatsRecorder,
    storage::open_database,
    tool_policy::{record_known_tools, set_tool_disabled},
    tool_search::SqliteFtsToolSearchIndex,
    upstream::{BoxedUpstream, UpstreamTransport},
};
use serde_json::{json, Value};
use tempfile::NamedTempFile;
use tokio::sync::{oneshot, Mutex, RwLock};
use tower::ServiceExt;

fn tool(name: &str) -> Tool {
    Tool::new(name)
}

#[derive(Default)]
struct FakeUpstream {
    calls: Mutex<usize>,
}

#[async_trait]
impl UpstreamTransport for FakeUpstream {
    async fn initialize(&self) -> Result<()> {
        Ok(())
    }

    async fn list_tools(&self) -> Result<Vec<Tool>> {
        Ok(vec![tool("search")])
    }

    async fn call_tool(&self, _original_name: &str, _arguments: Value) -> Result<Value> {
        *self.calls.lock().await += 1;
        Ok(json!({"content": [{"type": "text", "text": "ok"}]}))
    }
}

struct BlockingUpstream {
    entered_call: Mutex<Option<oneshot::Sender<()>>>,
    release_call: Mutex<Option<oneshot::Receiver<()>>>,
}

#[async_trait]
impl UpstreamTransport for BlockingUpstream {
    async fn initialize(&self) -> Result<()> {
        Ok(())
    }

    async fn list_tools(&self) -> Result<Vec<Tool>> {
        Ok(vec![tool("search")])
    }

    async fn call_tool(&self, _original_name: &str, _arguments: Value) -> Result<Value> {
        if let Some(sender) = self.entered_call.lock().await.take() {
            let _ = sender.send(());
        }
        if let Some(receiver) = self.release_call.lock().await.take() {
            let _ = receiver.await;
        }
        Ok(json!({"content": [{"type": "text", "text": "ok"}]}))
    }
}

fn test_app(router: ToolRouter) -> axum::Router {
    app(
        Arc::new(RwLock::new(router)),
        ClientSessions::new(),
        None,
        None,
        ClientEventHub::new(),
        None,
    )
}

#[tokio::test]
async fn tools_call_releases_router_read_lock_while_upstream_runs() {
    let (entered_tx, entered_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    let blocking: BoxedUpstream = Arc::new(BlockingUpstream {
        entered_call: Mutex::new(Some(entered_tx)),
        release_call: Mutex::new(Some(release_rx)),
    });
    let mut upstreams = BTreeMap::new();
    upstreams.insert("github".to_string(), blocking);

    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("github", vec![tool("search")])
        .unwrap();
    let router = Arc::new(RwLock::new(ToolRouter::new(catalog, upstreams)));
    let service = app(
        router.clone(),
        ClientSessions::new(),
        None,
        None,
        ClientEventHub::new(),
        None,
    );

    let request = tokio::spawn(async move {
        service
            .oneshot(rpc(
                "tools/call",
                json!({"name": "github_search", "arguments": {}}),
            ))
            .await
            .unwrap()
    });

    entered_rx.await.unwrap();
    let write_guard = tokio::time::timeout(Duration::from_millis(100), router.write()).await;
    assert!(
        write_guard.is_ok(),
        "router write lock should be available while upstream call is pending"
    );
    drop(write_guard);

    release_tx.send(()).unwrap();
    let response = request.await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn server_returns_initialize_result() {
    let router = ToolRouter::new(ToolCatalog::default(), BTreeMap::new());
    let response = test_app(router)
        .oneshot(rpc("initialize", json!({"protocolVersion": "2025-06-18"})))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn initialize_returns_session_id_header() {
    let router = ToolRouter::new(ToolCatalog::default(), BTreeMap::new());
    let sessions = ClientSessions::new();
    let response = app(
        Arc::new(RwLock::new(router)),
        sessions.clone(),
        None,
        None,
        ClientEventHub::new(),
        None,
    )
    .oneshot(rpc(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "cursor", "version": "1.0"}
        }),
    ))
    .await
    .unwrap();

    let session_id = response
        .headers()
        .get("mcp-session-id")
        .expect("session header")
        .to_str()
        .unwrap()
        .to_string();
    assert_eq!(
        sessions.client_name(&session_id),
        Some("cursor".to_string())
    );
}

#[tokio::test]
async fn tools_call_records_stats_row() {
    let fake: BoxedUpstream = Arc::new(FakeUpstream::default());
    let mut upstreams = BTreeMap::new();
    upstreams.insert("github".to_string(), fake);

    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("github", vec![tool("search")])
        .unwrap();
    let router = ToolRouter::new(catalog, upstreams);

    let file = NamedTempFile::new().unwrap();
    let recorder = StatsRecorder::open(file.path()).unwrap();
    let stats = recorder.sender();
    let sessions = ClientSessions::new();

    let init_response = app(
        Arc::new(RwLock::new(router.clone())),
        sessions.clone(),
        Some(stats.clone()),
        None,
        ClientEventHub::new(),
        None,
    )
    .oneshot(rpc(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "cursor", "version": "1.0"}
        }),
    ))
    .await
    .unwrap();
    let session_id = init_response
        .headers()
        .get("mcp-session-id")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();

    let call_response = app(
        Arc::new(RwLock::new(router)),
        sessions,
        Some(stats),
        None,
        ClientEventHub::new(),
        None,
    )
    .oneshot(
        Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .header("mcp-session-id", session_id)
            .body(Body::from(
                json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": {
                        "name": "github_search",
                        "arguments": {}
                    }
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(call_response.status(), StatusCode::OK);
    recorder.shutdown();

    let conn = rusqlite::Connection::open(file.path()).unwrap();
    let (client, tool_name, namespace, success): (String, String, String, i64) = conn
        .query_row(
            "SELECT client_name, tool_name, namespace, success FROM tool_calls",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();

    assert_eq!(client, "cursor");
    assert_eq!(tool_name, "github_search");
    assert_eq!(namespace, "github");
    assert_eq!(success, 1);
}

#[tokio::test]
async fn server_lists_namespaced_tools() {
    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("github", vec![tool("search")])
        .unwrap();
    let router = ToolRouter::new(catalog, BTreeMap::new());

    let response = test_app(router)
        .oneshot(rpc("tools/list", json!({})))
        .await
        .unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(value["result"]["tools"][0]["name"], "github_search");
}

#[tokio::test]
async fn tools_list_hides_disabled_tools() {
    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("github", vec![tool("search"), tool("create_issue")])
        .unwrap();
    let router = ToolRouter::new(catalog, BTreeMap::new());

    let file = NamedTempFile::new().unwrap();
    let connection = open_database(file.path()).unwrap();
    record_known_tools(
        &connection,
        "github",
        vec![
            ("search".to_string(), tool("github_search")),
            ("create_issue".to_string(), tool("github_create_issue")),
        ],
    )
    .unwrap();
    set_tool_disabled(&connection, "github_create_issue", true).unwrap();
    drop(connection);

    let response = app(
        Arc::new(RwLock::new(router)),
        ClientSessions::new(),
        None,
        Some(file.path().to_path_buf()),
        ClientEventHub::new(),
        None,
    )
    .oneshot(rpc("tools/list", json!({})))
    .await
    .unwrap();

    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();
    let names: Vec<String> = value["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_string())
        .collect();

    assert_eq!(names, vec!["github_search".to_string()]);
}

#[tokio::test]
async fn tools_call_rejects_disabled_tool_without_calling_upstream() {
    let fake = Arc::new(FakeUpstream::default());
    let mut upstreams: BTreeMap<String, BoxedUpstream> = BTreeMap::new();
    upstreams.insert("github".to_string(), fake.clone());

    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("github", vec![tool("search")])
        .unwrap();
    let router = ToolRouter::new(catalog, upstreams);

    let file = NamedTempFile::new().unwrap();
    let connection = open_database(file.path()).unwrap();
    set_tool_disabled(&connection, "github_search", true).unwrap();
    drop(connection);

    let response = app(
        Arc::new(RwLock::new(router)),
        ClientSessions::new(),
        None,
        Some(file.path().to_path_buf()),
        ClientEventHub::new(),
        None,
    )
    .oneshot(rpc(
        "tools/call",
        json!({"name": "github_search", "arguments": {}}),
    ))
    .await
    .unwrap();

    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(value["error"]["code"], -32000);
    assert_eq!(value["error"]["message"], "tool disabled: github_search");
    assert_eq!(*fake.calls.lock().await, 0);
}

#[tokio::test]
async fn server_answers_cors_preflight_for_root_endpoint() {
    let router = ToolRouter::new(ToolCatalog::default(), BTreeMap::new());

    let response = test_app(router)
        .oneshot(
            Request::builder()
                .method(Method::OPTIONS)
                .uri("/")
                .header(header::ORIGIN, "http://127.0.0.1:6274")
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .unwrap(),
        "*"
    );
}

#[tokio::test]
async fn server_accepts_initialized_notification() {
    let router = ToolRouter::new(ToolCatalog::default(), BTreeMap::new());
    let response = test_app(router)
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "jsonrpc": "2.0",
                        "method": "notifications/initialized",
                        "params": {}
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::ACCEPTED);
}

struct FailingUpstream;

#[async_trait]
impl UpstreamTransport for FailingUpstream {
    async fn initialize(&self) -> Result<()> {
        Ok(())
    }

    async fn list_tools(&self) -> Result<Vec<Tool>> {
        Ok(vec![tool("fail")])
    }

    async fn call_tool(&self, _original_name: &str, _arguments: Value) -> Result<Value> {
        Err(McpleaseError::UpstreamJsonRpc {
            namespace: "demo".to_string(),
            message: "boom".to_string(),
        })
    }
}

#[tokio::test]
async fn initialize_advertises_tools_list_changed() {
    let router = ToolRouter::new(ToolCatalog::default(), BTreeMap::new());
    let response = test_app(router)
        .oneshot(rpc("initialize", json!({"protocolVersion": "2025-06-18"})))
        .await
        .unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(
        value["result"]["capabilities"]["tools"]["listChanged"],
        true
    );
}

#[tokio::test]
async fn get_mcp_returns_sse_stream() {
    let router = ToolRouter::new(ToolCatalog::default(), BTreeMap::new());
    let service = test_app(router);

    let init = service
        .clone()
        .oneshot(rpc("initialize", json!({"protocolVersion": "2025-06-18"})))
        .await
        .unwrap();
    let session_id = init
        .headers()
        .get("mcp-session-id")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();

    let response = service
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/mcp")
                .header("accept", "text/event-stream")
                .header("mcp-session-id", &session_id)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert!(response
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .starts_with("text/event-stream"));
}

#[tokio::test]
async fn tools_list_includes_catalog_generation() {
    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("github", vec![tool("search")])
        .unwrap();
    let router = ToolRouter::new(catalog, BTreeMap::new());
    let response = test_app(router)
        .oneshot(rpc("tools/list", json!({})))
        .await
        .unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();

    assert!(value["result"]["_meta"]["catalogGeneration"].is_number());
}

#[tokio::test]
async fn tools_call_upstream_failure_returns_is_error_result() {
    let upstream: BoxedUpstream = Arc::new(FailingUpstream);
    let mut upstreams = BTreeMap::new();
    upstreams.insert("demo".to_string(), upstream);

    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("demo", vec![tool("fail")])
        .unwrap();

    let response = test_app(ToolRouter::new(catalog, upstreams))
        .oneshot(rpc(
            "tools/call",
            json!({"name": "demo_fail", "arguments": {}}),
        ))
        .await
        .unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: JsonRpcResponse = serde_json::from_slice(&body).unwrap();

    assert!(value.error.is_none());
    let result = value.result.unwrap();
    assert_eq!(result["isError"], true);
    assert!(result["content"].is_array());
}

#[tokio::test]
async fn root_endpoint_accepts_mcp_post_requests() {
    let router = ToolRouter::new(ToolCatalog::default(), BTreeMap::new());

    let response = test_app(router)
        .oneshot(rpc_at(
            "/",
            "initialize",
            json!({"protocolVersion": "2025-06-18"}),
        ))
        .await
        .unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(value["result"]["serverInfo"]["name"], "mcplease");
}

#[tokio::test]
async fn mcp_search_tools_list_returns_only_gateway_tools() {
    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("github", vec![tool("search"), tool("create_issue")])
        .unwrap();
    let router = ToolRouter::new(catalog, BTreeMap::new());

    let file = NamedTempFile::new().unwrap();
    let index = SqliteFtsToolSearchIndex::new(file.path().to_path_buf());
    let documents = router.catalog().search_documents();
    mcplease::tool_search::rebuild_tool_search_index(&index, &documents).unwrap();

    let response = app(
        Arc::new(RwLock::new(router)),
        ClientSessions::new(),
        None,
        Some(file.path().to_path_buf()),
        ClientEventHub::new(),
        Some(Arc::new(index)),
    )
    .oneshot(rpc_at("/mcp/search", "tools/list", json!({})))
    .await
    .unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();
    let names: Vec<_> = value["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_string())
        .collect();

    assert_eq!(
        names,
        vec![
            "search_tools".to_string(),
            "describe_tools".to_string(),
            "call_tool".to_string(),
            "list_upstreams".to_string()
        ]
    );
}

#[tokio::test]
async fn search_gateway_lists_active_upstreams() {
    let catalog = ToolCatalog::default();
    let upstreams: BTreeMap<String, BoxedUpstream> = BTreeMap::from([
        (
            "github".to_string(),
            Arc::new(FakeUpstream::default()) as BoxedUpstream,
        ),
        (
            "slack".to_string(),
            Arc::new(FakeUpstream::default()) as BoxedUpstream,
        ),
    ]);
    let router = ToolRouter::new(catalog, upstreams);

    let file = NamedTempFile::new().unwrap();
    let index = SqliteFtsToolSearchIndex::new(file.path().to_path_buf());
    let response = app(
        Arc::new(RwLock::new(router)),
        ClientSessions::new(),
        None,
        Some(file.path().to_path_buf()),
        ClientEventHub::new(),
        Some(Arc::new(index)),
    )
    .oneshot(rpc_at(
        "/mcp/search",
        "tools/call",
        json!({
            "name": "list_upstreams",
            "arguments": {}
        }),
    ))
    .await
    .unwrap();

    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(value["result"]["isError"], false);
    assert_eq!(
        value["result"]["structuredContent"]["upstreams"],
        json!(["github", "slack"])
    );
}

#[tokio::test]
async fn describe_tools_leaves_out_disabled_tools() {
    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("github", vec![tool("search"), tool("create_issue")])
        .unwrap();
    let file = NamedTempFile::new().unwrap();
    let connection = open_database(file.path()).unwrap();
    set_tool_disabled(&connection, "github_search", true).unwrap();

    let response = app(
        Arc::new(RwLock::new(ToolRouter::new(catalog, BTreeMap::new()))),
        ClientSessions::new(),
        None,
        Some(file.path().to_path_buf()),
        ClientEventHub::new(),
        Some(Arc::new(SqliteFtsToolSearchIndex::new(
            file.path().to_path_buf(),
        ))),
    )
    .oneshot(rpc_at(
        "/mcp/search",
        "tools/call",
        json!({
            "name": "describe_tools",
            "arguments": {"names": ["github_search", "github_create_issue"]}
        }),
    ))
    .await
    .unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();
    let tools = value["result"]["structuredContent"]["tools"]
        .as_array()
        .unwrap();

    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], "github_create_issue");
}

#[tokio::test]
async fn search_clients_learn_the_upstreams_on_connecting() {
    let upstreams: BTreeMap<String, BoxedUpstream> = BTreeMap::from([(
        "github".to_string(),
        Arc::new(FakeUpstream::default()) as BoxedUpstream,
    )]);
    let file = NamedTempFile::new().unwrap();
    let service = app(
        Arc::new(RwLock::new(ToolRouter::new(
            ToolCatalog::default(),
            upstreams,
        ))),
        ClientSessions::new(),
        None,
        None,
        ClientEventHub::new(),
        Some(Arc::new(SqliteFtsToolSearchIndex::new(
            file.path().to_path_buf(),
        ))),
    );
    let discover = json!({"_meta": {
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {}
    }});
    for (method, params) in [("initialize", json!({})), ("server/discover", discover)] {
        for (path, named) in [("/mcp/search", true), ("/mcp", false)] {
            let mut request = rpc_at(path, method, params.clone());
            if method == "server/discover" {
                let headers = request.headers_mut();
                headers.insert("mcp-protocol-version", "2026-07-28".parse().unwrap());
                headers.insert("mcp-method", method.parse().unwrap());
            }
            let response = service.clone().oneshot(request).await.unwrap();
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let value: Value = serde_json::from_slice(&body).unwrap();
            let instructions = value["result"]["instructions"].as_str();
            assert_eq!(
                instructions.is_some_and(|text| text.contains("github")),
                named,
                "{method} {path}: {value}"
            );
            if method == "server/discover" {
                let ttl = if named { 0 } else { 3_600_000 };
                assert_eq!(value["result"]["ttlMs"], ttl, "{path}");
            }
        }
    }
}

#[tokio::test]
async fn mcp_tools_list_remains_direct_when_search_index_exists() {
    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("github", vec![tool("search")])
        .unwrap();
    let router = ToolRouter::new(catalog, BTreeMap::new());

    let file = NamedTempFile::new().unwrap();
    let index = SqliteFtsToolSearchIndex::new(file.path().to_path_buf());

    let response = app(
        Arc::new(RwLock::new(router)),
        ClientSessions::new(),
        None,
        Some(file.path().to_path_buf()),
        ClientEventHub::new(),
        Some(Arc::new(index)),
    )
    .oneshot(rpc_at("/mcp", "tools/list", json!({})))
    .await
    .unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(value["result"]["tools"][0]["name"], "github_search");
}

#[tokio::test]
async fn search_gateway_finds_describes_and_calls_real_tool() {
    let fake = Arc::new(FakeUpstream::default());
    let mut upstreams: BTreeMap<String, BoxedUpstream> = BTreeMap::new();
    upstreams.insert("github".to_string(), fake.clone());

    let mut tool = tool("search_repositories");
    tool.description = Some("Search GitHub repositories by keyword".to_string());
    tool.input_schema = json!({
        "type": "object",
        "properties": {
            "query": {"type": "string"}
        },
        "required": ["query"]
    });

    let mut catalog = ToolCatalog::default();
    catalog.add_upstream_tools("github", vec![tool]).unwrap();
    let router = ToolRouter::new(catalog, upstreams);

    let file = NamedTempFile::new().unwrap();
    let index = SqliteFtsToolSearchIndex::new(file.path().to_path_buf());
    mcplease::tool_search::rebuild_tool_search_index(&index, &router.catalog().search_documents())
        .unwrap();

    let service = app(
        Arc::new(RwLock::new(router)),
        ClientSessions::new(),
        None,
        Some(file.path().to_path_buf()),
        ClientEventHub::new(),
        Some(Arc::new(index)),
    );

    let search_response = service
        .clone()
        .oneshot(rpc_at(
            "/mcp/search",
            "tools/call",
            json!({
                "name": "search_tools",
                "arguments": {"query": "find github repositories", "limit": 5}
            }),
        ))
        .await
        .unwrap();
    let search_body = to_bytes(search_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let search_value: Value = serde_json::from_slice(&search_body).unwrap();
    assert!(search_value["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("github_search_repositories"));

    let upstream_only_response = service
        .clone()
        .oneshot(rpc_at(
            "/mcp/search",
            "tools/call",
            json!({
                "name": "search_tools",
                "arguments": {"upstream": "github", "limit": 5}
            }),
        ))
        .await
        .unwrap();
    let upstream_only_body = to_bytes(upstream_only_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let upstream_only_value: Value = serde_json::from_slice(&upstream_only_body).unwrap();
    assert_eq!(upstream_only_value["result"]["isError"], false);
    assert!(upstream_only_value["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("github_search_repositories"));

    let describe_response = service
        .clone()
        .oneshot(rpc_at(
            "/mcp/search",
            "tools/call",
            json!({
                "name": "describe_tools",
                "arguments": {"names": ["github_search_repositories"]}
            }),
        ))
        .await
        .unwrap();
    let describe_body = to_bytes(describe_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let describe_value: Value = serde_json::from_slice(&describe_body).unwrap();
    assert_eq!(describe_value["result"]["isError"], false);
    assert!(describe_value["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("github_search_repositories"));
    assert_eq!(
        describe_value["result"]["structuredContent"]["tools"][0]["name"],
        "github_search_repositories"
    );
    assert_eq!(
        describe_value["result"]["structuredContent"]["tools"][0]["inputSchema"]["properties"]
            ["query"]["type"],
        "string"
    );

    let call_response = service
        .oneshot(rpc_at(
            "/mcp/search",
            "tools/call",
            json!({
                "name": "call_tool",
                "arguments": {
                    "name": "github_search_repositories",
                    "arguments": {"query": "mcplease"}
                }
            }),
        ))
        .await
        .unwrap();
    assert_eq!(call_response.status(), StatusCode::OK);
    assert_eq!(*fake.calls.lock().await, 1);
}

#[tokio::test]
async fn search_gateway_calls_are_recorded_in_stats() {
    let fake: BoxedUpstream = Arc::new(FakeUpstream::default());
    let mut upstreams = BTreeMap::new();
    upstreams.insert("github".to_string(), fake);

    let mut tool = tool("search_repositories");
    tool.description = Some("Search GitHub repositories by keyword".to_string());

    let mut catalog = ToolCatalog::default();
    catalog.add_upstream_tools("github", vec![tool]).unwrap();
    let router = ToolRouter::new(catalog, upstreams);

    let file = NamedTempFile::new().unwrap();
    let index = SqliteFtsToolSearchIndex::new(file.path().to_path_buf());
    mcplease::tool_search::rebuild_tool_search_index(&index, &router.catalog().search_documents())
        .unwrap();
    let recorder = StatsRecorder::open(file.path()).unwrap();
    let stats = recorder.sender();

    let service = app(
        Arc::new(RwLock::new(router)),
        ClientSessions::new(),
        Some(stats),
        Some(file.path().to_path_buf()),
        ClientEventHub::new(),
        Some(Arc::new(index)),
    );

    service
        .clone()
        .oneshot(rpc_at(
            "/mcp/search",
            "tools/call",
            json!({
                "name": "search_tools",
                "arguments": {"query": "github repositories"}
            }),
        ))
        .await
        .unwrap();
    service
        .clone()
        .oneshot(rpc_at(
            "/mcp/search",
            "tools/call",
            json!({
                "name": "describe_tools",
                "arguments": {"names": ["github_search_repositories"]}
            }),
        ))
        .await
        .unwrap();
    service
        .oneshot(rpc_at(
            "/mcp/search",
            "tools/call",
            json!({
                "name": "call_tool",
                "arguments": {
                    "name": "github_search_repositories",
                    "arguments": {}
                }
            }),
        ))
        .await
        .unwrap();
    recorder.shutdown();

    let connection = rusqlite::Connection::open(file.path()).unwrap();
    let mut statement = connection
        .prepare("SELECT namespace, tool_name, success FROM tool_calls ORDER BY id")
        .unwrap();
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();

    assert_eq!(
        rows,
        vec![
            ("search".to_string(), "search_tools".to_string(), 1),
            ("describe".to_string(), "describe_tools".to_string(), 1),
            (
                "github".to_string(),
                "github_search_repositories".to_string(),
                1
            ),
            ("call".to_string(), "call_tool".to_string(), 1),
        ]
    );
}

fn rpc(method: &str, params: Value) -> Request<Body> {
    rpc_at("/mcp", method, params)
}

fn rpc_at(uri: &str, method: &str, params: Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": method,
                "params": params
            })
            .to_string(),
        ))
        .unwrap()
}
