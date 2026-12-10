//! MCP revision 2026-07-28 (per-request metadata, no sessions), served next to
//! 2025-06-18 on the same endpoints.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use async_trait::async_trait;
use axum::{
    body::{to_bytes, Body, BodyDataStream},
    http::{Request, StatusCode},
    response::Response,
    Router,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use futures_util::StreamExt;
use mcplease::{
    catalog::ToolCatalog,
    client_events::ClientEventHub,
    error::Result,
    mcp::Tool,
    router::ToolRouter,
    server::app,
    session::ClientSessions,
    stats::StatsRecorder,
    storage::open_database,
    tool_policy::set_tool_disabled,
    upstream::{BoxedUpstream, UpstreamTransport},
};
use serde_json::{json, Value};
use tempfile::NamedTempFile;
use tokio::sync::RwLock;
use tower::ServiceExt;

const MODERN: &str = "2026-07-28";
const LEGACY: &str = "2025-06-18";
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";
const SERVER_INFO_KEY: &str = "io.modelcontextprotocol/serverInfo";
const SUBSCRIPTION_KEY: &str = "io.modelcontextprotocol/subscriptionId";

struct EchoUpstream;

#[async_trait]
impl UpstreamTransport for EchoUpstream {
    async fn initialize(&self) -> Result<()> {
        Ok(())
    }

    async fn list_tools(&self) -> Result<Vec<Tool>> {
        Ok(vec![Tool::new("search")])
    }

    async fn call_tool(&self, original_name: &str, arguments: Value) -> Result<Value> {
        match original_name {
            "wrong_shape" => return Ok(json!([])),
            "structured" => return Ok(json!({"structuredContent": {"n": 1}})),
            _ => {}
        }
        Ok(json!({
            "content": [{"type": "text", "text": arguments.to_string()}],
            "_meta": {"upstream": "kept"}
        }))
    }
}

fn router() -> ToolRouter {
    let mut search = Tool::new("search");
    search.input_schema = json!({
        "type": "object",
        "dependentRequired": {"x-mcp-header": ["region"]},
        "dependencies": {"x-mcp-header": ["region"]},
        "properties": {
            "region": {"type": "string", "x-mcp-header": "Region"},
            "x-mcp-header": {"type": "string"},
            "nested": {
                "const": {"x-mcp-header": "literal"},
                "properties": {"zone": {"type": "string", "x-mcp-header": "Zone"}}
            },
            "list": {"items": {"anyOf": [{"type": "string", "x-mcp-header": "Item"}]}}
        }
    });
    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools(
            "github",
            vec![search, Tool::new("structured"), Tool::new("wrong_shape")],
        )
        .unwrap();
    let mut upstreams: BTreeMap<String, BoxedUpstream> = BTreeMap::new();
    upstreams.insert("github".to_string(), Arc::new(EchoUpstream));
    ToolRouter::new(catalog, upstreams)
}

fn service(events: ClientEventHub) -> Router {
    app(
        Arc::new(RwLock::new(router())),
        ClientSessions::new(),
        None,
        None,
        events,
        None,
    )
}

/// A conforming modern request, to be bent by each test.
struct Modern {
    headers: BTreeMap<&'static str, String>,
    /// Sent after `headers`, so a name in both arrives twice.
    repeated: Vec<(&'static str, &'static str)>,
    body: Value,
}

impl Modern {
    fn new(method: &str, params: Value) -> Self {
        let mut headers = BTreeMap::from([
            ("mcp-protocol-version", MODERN.to_string()),
            ("mcp-method", method.to_string()),
        ]);
        let name = match method {
            "tools/call" => params["name"].as_str(),
            "resources/read" => params["uri"].as_str(),
            _ => None,
        };
        if let Some(name) = name {
            headers.insert("mcp-name", name.to_string());
        }
        let mut body = json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params});
        body["params"]["_meta"] = json!({
            VERSION_KEY: MODERN,
            "io.modelcontextprotocol/clientInfo": {"name": "modern-client", "version": "1"},
            CAPABILITIES_KEY: {}
        });
        Self {
            headers,
            repeated: Vec::new(),
            body,
        }
    }

    fn header(mut self, name: &'static str, value: &str) -> Self {
        self.headers.insert(name, value.to_string());
        self
    }

    fn repeated_header(mut self, name: &'static str, value: &'static str) -> Self {
        self.repeated.push((name, value));
        self
    }

    fn without_header(mut self, name: &str) -> Self {
        self.headers.remove(name);
        self
    }

    fn meta(mut self, key: &str, value: Value) -> Self {
        self.body["params"]["_meta"][key] = value;
        self
    }

    fn without_meta(mut self, key: &str) -> Self {
        self.body["params"]["_meta"]
            .as_object_mut()
            .unwrap()
            .remove(key);
        self
    }

    async fn send_to(self, service: Router) -> Response {
        let mut request = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json");
        for (name, value) in self.headers {
            request = request.header(name, value);
        }
        for (name, value) in self.repeated {
            request = request.header(name, value);
        }
        service
            .oneshot(request.body(Body::from(self.body.to_string())).unwrap())
            .await
            .unwrap()
    }

    async fn send(self) -> (StatusCode, Value) {
        json_body(self.send_to(service(ClientEventHub::new())).await).await
    }

    async fn expect_error(self, status: StatusCode, code: i64) -> Value {
        let (actual, value) = self.send().await;
        assert_eq!(
            (actual, &value["error"]["code"]),
            (status, &json!(code)),
            "{value}"
        );
        assert_eq!(value["id"], 7);
        value
    }
}

async fn json_body(response: Response) -> (StatusCode, Value) {
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

#[tokio::test]
async fn discover_reports_versions_capabilities_and_identity() {
    let response = Modern::new("server/discover", json!({}))
        .send_to(service(ClientEventHub::new()))
        .await;
    assert!(response.headers().get("mcp-session-id").is_none());
    let (status, value) = json_body(response).await;
    let result = &value["result"];

    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["supportedVersions"], json!([MODERN, LEGACY]));
    assert_eq!(
        result["capabilities"],
        json!({
            "tools": {"listChanged": true},
            "resources": {},
            "extensions": {"io.modelcontextprotocol/skills": {}}
        })
    );
    assert_eq!(result["_meta"][SERVER_INFO_KEY]["name"], "mcplease");
    assert!(result["ttlMs"].is_u64());
    assert_eq!(result["cacheScope"], "public");
}

#[tokio::test]
async fn every_cacheable_result_carries_type_hints_and_identity() {
    let skill = json!({"uri": "skill://tool-discovery/SKILL.md"});
    for (method, params) in [
        ("tools/list", json!({})),
        ("resources/list", json!({})),
        ("resources/read", skill.clone()),
        ("skills/list", json!({})),
        ("skills/get", skill),
    ] {
        let (status, value) = Modern::new(method, params).send().await;
        let result = &value["result"];
        assert_eq!(status, StatusCode::OK, "{method}");
        assert_eq!(result["resultType"], "complete", "{method}");
        assert!(result["ttlMs"].is_u64(), "{method}");
        assert!(result["cacheScope"].is_string(), "{method}");
        assert_eq!(
            result["_meta"][SERVER_INFO_KEY]["name"], "mcplease",
            "{method}"
        );
    }
}

#[tokio::test]
async fn tools_list_is_never_fresh_and_keeps_its_own_meta() {
    let (_, value) = Modern::new("tools/list", json!({})).send().await;
    let result = &value["result"];

    assert_eq!(result["tools"][0]["name"], "github_search");
    assert_eq!(result["ttlMs"], 0);
    assert_eq!(result["cacheScope"], "private");
    assert!(result["_meta"]["catalogGeneration"].is_number());
}

#[tokio::test]
async fn tools_call_completes_and_keeps_upstream_meta() {
    let (status, value) = Modern::new(
        "tools/call",
        json!({"name": "github_search", "arguments": {"q": "x"}}),
    )
    .send()
    .await;
    let result = &value["result"];

    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["content"][0]["text"], r#"{"q":"x"}"#);
    assert_eq!(result["_meta"]["upstream"], "kept");
    assert_eq!(result["_meta"][SERVER_INFO_KEY]["name"], "mcplease");
    assert!(result.get("ttlMs").is_none());
}

#[tokio::test]
async fn tools_call_stats_name_the_client_and_the_outcome() {
    let file = NamedTempFile::new().unwrap();
    let recorder = StatsRecorder::open(file.path()).unwrap();
    let service = app(
        Arc::new(RwLock::new(router())),
        ClientSessions::new(),
        Some(recorder.sender()),
        None,
        ClientEventHub::new(),
        None,
    );
    for name in ["github_search", "github_absent", "github_wrong_shape"] {
        Modern::new("tools/call", json!({"name": name}))
            .send_to(service.clone())
            .await;
    }
    drop(service);
    recorder.shutdown();

    let connection = open_database(file.path()).unwrap();
    let mut statement = connection
        .prepare("SELECT client_name, tool_name, success FROM tool_calls ORDER BY rowid")
        .unwrap();
    let calls: Vec<(String, String, bool)> = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    let call = |name: &str, success| ("modern-client".to_string(), name.to_string(), success);
    assert_eq!(
        calls,
        [
            call("github_search", true),
            call("github_absent", false),
            call("github_wrong_shape", false),
        ]
    );
}

#[tokio::test]
async fn unsupported_version_lists_the_supported_ones() {
    let value = Modern::new("tools/list", json!({}))
        .meta(VERSION_KEY, json!("2027-01-01"))
        .header("mcp-protocol-version", "2027-01-01")
        .expect_error(StatusCode::BAD_REQUEST, -32022)
        .await;
    assert_eq!(
        value["error"]["data"],
        json!({"supported": [MODERN, LEGACY], "requested": "2027-01-01"})
    );
}

#[tokio::test]
async fn missing_required_meta_is_invalid_params() {
    Modern::new("tools/list", json!({}))
        .without_meta(CAPABILITIES_KEY)
        .expect_error(StatusCode::BAD_REQUEST, -32602)
        .await;
    Modern::new("tools/list", json!({}))
        .meta(VERSION_KEY, json!(20260728))
        .expect_error(StatusCode::BAD_REQUEST, -32602)
        .await;
}

#[tokio::test]
async fn headers_must_be_present_and_match_the_body() {
    let call = || Modern::new("tools/call", json!({"name": "github_search"}));
    for header in ["mcp-protocol-version", "mcp-method", "mcp-name"] {
        call()
            .without_header(header)
            .expect_error(StatusCode::BAD_REQUEST, -32020)
            .await;
    }
    for (header, value) in [
        ("mcp-protocol-version", LEGACY),
        ("mcp-method", "tools/list"),
        ("mcp-name", "github_delete"),
        ("mcp-name", "=?base64?not base64?="),
    ] {
        call()
            .header(header, value)
            .expect_error(StatusCode::BAD_REQUEST, -32020)
            .await;
    }
}

#[tokio::test]
async fn a_header_must_come_exactly_once() {
    // Absent from both the headers and the body is still absent.
    Modern::new("tools/call", json!({}))
        .expect_error(StatusCode::BAD_REQUEST, -32020)
        .await;
    for (header, value) in [
        ("mcp-protocol-version", LEGACY),
        ("mcp-method", "tools/list"),
        ("mcp-name", "github_delete"),
    ] {
        Modern::new("tools/call", json!({"name": "github_search"}))
            .repeated_header(header, value)
            .expect_error(StatusCode::BAD_REQUEST, -32020)
            .await;
    }
}

#[tokio::test]
async fn bad_tool_calls_are_protocol_errors() {
    for params in [
        json!({"name": "github_absent"}),
        json!({"name": "search_tools"}), // not on this surface
        json!({"name": "github_search", "arguments": []}),
    ] {
        Modern::new("tools/call", params)
            .expect_error(StatusCode::OK, -32602)
            .await;
    }
}

#[tokio::test]
async fn a_removed_tool_is_unknown_even_if_it_was_disabled() {
    let file = NamedTempFile::new().unwrap();
    let connection = open_database(file.path()).unwrap();
    for name in ["github_search", "github_absent"] {
        set_tool_disabled(&connection, name, true).unwrap();
    }
    let service = app(
        Arc::new(RwLock::new(router())),
        ClientSessions::new(),
        None,
        Some(file.path().to_path_buf()),
        ClientEventHub::new(),
        None,
    );
    for (name, code) in [("github_search", -32000), ("github_absent", -32602)] {
        let call = Modern::new("tools/call", json!({"name": name}));
        let (_, value) = json_body(call.send_to(service.clone()).await).await;
        assert_eq!(value["error"]["code"], code, "{name}");
    }
}

#[tokio::test]
async fn tool_results_always_have_content() {
    let call = |name: &str| Modern::new("tools/call", json!({"name": name})).send();

    let (_, value) = call("github_structured").await;
    assert_eq!(value["result"]["content"], json!([]));
    assert_eq!(value["result"]["structuredContent"], json!({"n": 1}));

    let (_, value) = call("github_wrong_shape").await;
    assert_eq!(value["result"]["isError"], true);
    assert_eq!(value["result"]["resultType"], "complete");
}

#[tokio::test]
async fn listed_schemas_ask_for_no_parameter_headers() {
    let (_, value) = Modern::new("tools/list", json!({})).send().await;
    assert_eq!(
        value["result"]["tools"][0]["inputSchema"]["properties"],
        json!({
            "region": {"type": "string"},
            "x-mcp-header": {"type": "string"},
            "nested": {
                "const": {"x-mcp-header": "literal"},
                "properties": {"zone": {"type": "string"}}
            },
            "list": {"items": {"anyOf": [{"type": "string"}]}}
        })
    );
    for keyword in ["dependentRequired", "dependencies"] {
        assert_eq!(
            value["result"]["tools"][0]["inputSchema"][keyword],
            json!({"x-mcp-header": ["region"]})
        );
    }
}

#[tokio::test]
async fn only_the_body_selects_the_revision() {
    // The header alone, or the older version in the body, is an older client.
    for request in [
        Modern::new("tools/list", json!({})).without_meta(VERSION_KEY),
        Modern::new("tools/list", json!({}))
            .meta(VERSION_KEY, json!(LEGACY))
            .header("mcp-protocol-version", LEGACY),
    ] {
        let (status, value) = request.send().await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["result"]["tools"][0]["name"], "github_search");
        assert!(value["result"].get("resultType").is_none());
    }
}

#[tokio::test]
async fn web_pages_of_other_sites_are_refused() {
    for (origin, status) in [
        ("https://example.com", StatusCode::FORBIDDEN),
        ("http://localhost.example.com", StatusCode::FORBIDDEN),
        ("HTTPS://example.com", StatusCode::FORBIDDEN),
        ("null", StatusCode::FORBIDDEN),
        ("http://localhost:6274", StatusCode::OK),
        ("http://127.0.0.1:6274", StatusCode::OK),
        ("http://[::1]:6274", StatusCode::OK),
        ("vscode-file://vscode-app", StatusCode::OK),
    ] {
        let response = Modern::new("tools/list", json!({}))
            .header("origin", origin)
            .send_to(service(ClientEventHub::new()))
            .await;
        assert_eq!(response.status(), status, "{origin}");
        assert_eq!(
            response
                .headers()
                .contains_key("access-control-allow-origin"),
            status == StatusCode::OK,
            "{origin}"
        );

        let preflight = Request::builder()
            .method("OPTIONS")
            .uri("/mcp")
            .header("origin", origin)
            .header("access-control-request-method", "POST")
            .body(Body::empty())
            .unwrap();
        let response = service(ClientEventHub::new())
            .oneshot(preflight)
            .await
            .unwrap();
        assert_eq!(response.status(), status, "{origin}");
    }
}

#[tokio::test]
async fn encoded_name_header_is_decoded_before_comparing() {
    let encoded = format!("=?base64?{}?=", STANDARD.encode("github_search"));
    let (status, _) = Modern::new("tools/call", json!({"name": "github_search"}))
        .header("mcp-name", &encoded)
        .send()
        .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn unknown_and_removed_methods_are_not_found() {
    for method in ["nope", "initialize"] {
        Modern::new(method, json!({}))
            .expect_error(StatusCode::NOT_FOUND, -32601)
            .await;
    }
}

async fn next_event(stream: &mut BodyDataStream) -> Value {
    let chunk = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .expect("an event in time")
        .expect("an open stream")
        .unwrap();
    let text = String::from_utf8(chunk.to_vec()).unwrap();
    serde_json::from_str(text.trim().strip_prefix("data:").unwrap().trim()).unwrap()
}

#[tokio::test]
async fn listen_acknowledges_then_delivers_tool_changes() {
    let events = ClientEventHub::new();
    let response = Modern::new(
        "subscriptions/listen",
        json!({"notifications": {"toolsListChanged": true, "promptsListChanged": true}}),
    )
    .send_to(service(events.clone()))
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    assert_eq!(response.headers()["x-accel-buffering"], "no");

    // A change before the client reads anything still comes after the acknowledgment.
    events.broadcast_tools_list_changed().await;
    let mut stream = response.into_body().into_data_stream();

    assert_eq!(
        next_event(&mut stream).await,
        json!({
            "jsonrpc": "2.0",
            "method": "notifications/subscriptions/acknowledged",
            "params": {
                "_meta": {SUBSCRIPTION_KEY: 7},
                "notifications": {"toolsListChanged": true}
            }
        })
    );
    assert_eq!(
        next_event(&mut stream).await,
        json!({
            "jsonrpc": "2.0",
            "method": "notifications/tools/list_changed",
            "params": {"_meta": {SUBSCRIPTION_KEY: 7}}
        })
    );
}

#[tokio::test]
async fn listen_sends_nothing_the_client_did_not_ask_for() {
    let events = ClientEventHub::new();
    let response = Modern::new("subscriptions/listen", json!({"notifications": {}}))
        .send_to(service(events.clone()))
        .await;
    events.broadcast_tools_list_changed().await;
    let mut stream = response.into_body().into_data_stream();

    assert_eq!(
        next_event(&mut stream).await["params"]["notifications"],
        json!({})
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(200), stream.next())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn listen_requires_a_filter() {
    for params in [
        json!({}),
        json!({"notifications": {"toolsListChanged": "true"}}),
        json!({"notifications": {"promptsListChanged": 1}}),
        json!({"notifications": {"resourceSubscriptions": "skill://x"}}),
        json!({"notifications": {"resourceSubscriptions": [1]}}),
    ] {
        Modern::new("subscriptions/listen", params)
            .expect_error(StatusCode::OK, -32602)
            .await;
    }
}

#[tokio::test]
async fn open_streams_end_when_the_daemon_stops() {
    let events = ClientEventHub::new();
    let sessions = ClientSessions::new();
    let session = sessions.register("legacy-client".to_string());
    let service = app(
        Arc::new(RwLock::new(router())),
        sessions,
        None,
        None,
        events.clone(),
        None,
    );
    let mut streams = Vec::new();
    for filter in [json!({"toolsListChanged": true}), json!({})] {
        let response = Modern::new("subscriptions/listen", json!({"notifications": filter}))
            .send_to(service.clone())
            .await;
        let mut stream = response.into_body().into_data_stream();
        next_event(&mut stream).await;
        streams.push(stream);
    }
    let legacy = Request::builder()
        .uri("/mcp")
        .header("accept", "text/event-stream")
        .header("mcp-session-id", session)
        .body(Body::empty())
        .unwrap();
    let legacy = service.oneshot(legacy).await.unwrap();
    assert_eq!(legacy.status(), StatusCode::OK);

    events.close();

    for stream in &mut streams {
        assert_eq!(
            next_event(stream).await,
            json!({
                "jsonrpc": "2.0",
                "id": 7,
                "result": {"resultType": "complete", "_meta": {SUBSCRIPTION_KEY: 7}}
            })
        );
    }
    streams.push(legacy.into_body().into_data_stream());
    for stream in &mut streams {
        let end = tokio::time::timeout(Duration::from_secs(2), stream.next()).await;
        assert!(end.expect("the stream to end").is_none());
    }
}

#[tokio::test]
async fn legacy_requests_need_no_metadata_and_keep_their_shape() {
    // With a progress token in _meta, as legacy clients send, and with the version header.
    let request = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("content-type", "application/json")
        .header("mcp-protocol-version", LEGACY)
        .body(Body::from(
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": "github_search", "_meta": {"progressToken": 1}}
            })
            .to_string(),
        ))
        .unwrap();
    let response = service(ClientEventHub::new())
        .oneshot(request)
        .await
        .unwrap();
    let (status, value) = json_body(response).await;

    assert_eq!(status, StatusCode::OK);
    assert!(value["result"].get("resultType").is_none());
    assert_eq!(value["result"]["_meta"], json!({"upstream": "kept"}));
}

#[tokio::test]
async fn legacy_initialize_still_opens_a_session() {
    let request = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {"protocolVersion": "2025-11-25", "capabilities": {}}
            })
            .to_string(),
        ))
        .unwrap();
    let response = service(ClientEventHub::new())
        .oneshot(request)
        .await
        .unwrap();
    assert!(response.headers().get("mcp-session-id").is_some());
    let (_, value) = json_body(response).await;
    assert_eq!(value["result"]["protocolVersion"], LEGACY);
}
