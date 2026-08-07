use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicUsize, Ordering},
    sync::Arc,
    time::Duration,
};

use mcplease::{
    oauth::{DatabaseOAuthTokenProvider, OAuthToken, OAuthTokenStore},
    storage::open_database,
    upstream::{
        http::{HttpUpstream, HttpUpstreamTimeouts},
        UpstreamTransport,
    },
};
use serde_json::json;
use tempfile::NamedTempFile;
use wiremock::{
    matchers::{body_partial_json, header, method, path},
    Mock, MockServer, ResponseTemplate,
};

#[tokio::test]
async fn http_upstream_sends_headers_and_lists_tools() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(header("authorization", "Bearer secret"))
        .and(body_partial_json(json!({"method": "tools/list"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "tools": [{
                    "name": "search",
                    "description": "Search",
                    "inputSchema": {"type": "object"}
                }]
            }
        })))
        .mount(&server)
        .await;

    let mut headers = BTreeMap::new();
    headers.insert("Authorization".to_string(), "Bearer secret".to_string());
    let upstream = HttpUpstream::new(
        "github",
        format!("{}/mcp", server.uri()).parse().unwrap(),
        headers,
    );

    let tools = upstream.list_tools().await.unwrap();

    assert_eq!(tools[0].name, "search");
}

#[tokio::test]
async fn http_upstream_sends_cached_oauth_token_on_first_request() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(header("authorization", "Bearer cached-access"))
        .and(body_partial_json(json!({"method": "tools/list"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "tools": [{
                    "name": "search",
                    "description": "Search",
                    "inputSchema": {"type": "object"}
                }]
            }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let db = NamedTempFile::new().unwrap();
    let connection = open_database(db.path()).unwrap();
    let store = OAuthTokenStore::new(connection);
    let resource_uri = format!("{}/mcp", server.uri());
    store
        .save(&OAuthToken {
            namespace: "github".to_string(),
            resource_uri: resource_uri.clone(),
            authorization_server: "https://auth.example.com".to_string(),
            access_token: "cached-access".to_string(),
            refresh_token: None,
            token_type: "Bearer".to_string(),
            scope: None,
            expires_at: None,
        })
        .unwrap();

    let upstream = HttpUpstream::new_with_bearer_token_provider(
        "github",
        resource_uri.parse().unwrap(),
        BTreeMap::new(),
        DatabaseOAuthTokenProvider::new(db.path().to_path_buf()),
    );

    let tools = upstream.list_tools().await.unwrap();

    assert_eq!(tools[0].name, "search");
}

#[tokio::test]
async fn http_upstream_reports_oauth_challenge_as_auth_required() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(body_partial_json(json!({"method": "tools/list"})))
        .respond_with(ResponseTemplate::new(401).insert_header(
            "www-authenticate",
            "Bearer resource_metadata=\"https://example.com/.well-known/oauth-protected-resource\"",
        ))
        .expect(1)
        .mount(&server)
        .await;

    let upstream = HttpUpstream::new(
        "github",
        format!("{}/mcp", server.uri()).parse().unwrap(),
        BTreeMap::new(),
    );

    let err = upstream.list_tools().await.unwrap_err().to_string();

    assert!(err.contains("upstream github requires OAuth login"));
    assert!(err.contains("https://example.com/.well-known/oauth-protected-resource"));
}

#[tokio::test]
async fn http_upstream_reports_unauthorized_without_challenge_as_auth_required() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(body_partial_json(json!({"method": "initialize"})))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({
            "message": "401 Unauthorized"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let upstream = HttpUpstream::new(
        "gitlab",
        format!("{}/mcp", server.uri()).parse().unwrap(),
        BTreeMap::new(),
    );

    let err = upstream.initialize().await.unwrap_err().to_string();

    assert!(err.contains("upstream gitlab requires OAuth login"));
    assert!(!err.contains("HTTP status client error"));
}

#[tokio::test]
async fn http_upstream_calls_tool_with_original_name() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(body_partial_json(json!({
            "method": "tools/call",
            "params": {"name": "search"}
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {"content": [{"type": "text", "text": "ok"}]}
        })))
        .mount(&server)
        .await;

    let upstream = HttpUpstream::new(
        "github",
        format!("{}/mcp", server.uri()).parse().unwrap(),
        BTreeMap::new(),
    );
    let result = upstream
        .call_tool("search", json!({"query": "rust"}))
        .await
        .unwrap();

    assert_eq!(result["content"][0]["text"], "ok");
}

#[tokio::test]
async fn http_upstream_handles_sse_response_and_reuses_session_id() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(body_partial_json(json!({"method": "initialize"})))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .insert_header("mcp-session-id", "session-123")
                .set_body_string(
                    "event: message\n\
                     data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":\"2025-06-18\",\"capabilities\":{\"tools\":{}},\"serverInfo\":{\"name\":\"fake\",\"version\":\"0.1.0\"}}}\n\n",
                ),
        )
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(header("mcp-session-id", "session-123"))
        .and(body_partial_json(json!({"method": "tools/list"})))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(
                    "event: message\n\
                     data: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"search\",\"description\":\"Search\",\"inputSchema\":{\"type\":\"object\"}}]}}\n\n",
                ),
        )
        .expect(1)
        .mount(&server)
        .await;

    let upstream = HttpUpstream::new(
        "context7",
        format!("{}/mcp", server.uri()).parse().unwrap(),
        BTreeMap::new(),
    );

    upstream.initialize().await.unwrap();
    let tools = upstream.list_tools().await.unwrap();

    assert_eq!(tools[0].name, "search");
}

#[tokio::test]
async fn http_upstream_shutdown_deletes_session_when_present() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(body_partial_json(json!({"method": "initialize"})))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .insert_header("mcp-session-id", "session-123")
                .set_body_json(json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "result": {
                        "protocolVersion": "2025-06-18",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "fake", "version": "0.1.0"}
                    }
                })),
        )
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("DELETE"))
        .and(path("/mcp"))
        .and(header("mcp-session-id", "session-123"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;

    let upstream = HttpUpstream::new(
        "github",
        format!("{}/mcp", server.uri()).parse().unwrap(),
        BTreeMap::new(),
    );

    upstream.initialize().await.unwrap();
    upstream.shutdown().await.unwrap();
}

#[tokio::test]
async fn http_upstream_shutdown_without_session_is_noop() {
    let upstream = HttpUpstream::new(
        "github",
        "http://127.0.0.1:1/mcp".parse().unwrap(),
        BTreeMap::new(),
    );

    upstream.shutdown().await.unwrap();
}

#[tokio::test]
async fn http_upstream_request_times_out_slow_response() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_secs(35))
                .set_body_json(json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "result": {}
                })),
        )
        .mount(&server)
        .await;

    let upstream = HttpUpstream::new_with_timeouts(
        "slow",
        format!("{}/mcp", server.uri()).parse().unwrap(),
        BTreeMap::new(),
        HttpUpstreamTimeouts {
            request: Duration::from_millis(50),
            shutdown: Duration::from_secs(1),
        },
    );

    let started = std::time::Instant::now();
    let error = upstream.initialize().await.unwrap_err();

    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(
        error.to_string().contains("timed out")
            || error.to_string().contains("operation timed out")
    );
}

#[tokio::test]
async fn http_upstream_shutdown_times_out_delayed_delete() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(body_partial_json(json!({"method": "initialize"})))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .insert_header("mcp-session-id", "session-123")
                .set_body_json(json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "result": {
                        "protocolVersion": "2025-06-18",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "fake", "version": "0.1.0"}
                    }
                })),
        )
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("DELETE"))
        .and(path("/mcp"))
        .and(header("mcp-session-id", "session-123"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(60)))
        .expect(1)
        .mount(&server)
        .await;

    let upstream = HttpUpstream::new_with_timeouts(
        "github",
        format!("{}/mcp", server.uri()).parse().unwrap(),
        BTreeMap::new(),
        HttpUpstreamTimeouts {
            request: Duration::from_secs(30),
            shutdown: Duration::from_millis(50),
        },
    );

    upstream.initialize().await.unwrap();
    tokio::time::timeout(Duration::from_secs(1), upstream.shutdown())
        .await
        .expect("shutdown should have its own timeout")
        .unwrap();
}

#[tokio::test]
async fn http_upstream_serializes_concurrent_tool_calls() {
    let server = MockServer::start().await;
    let in_flight = Arc::new(AtomicUsize::new(0));
    let max_in_flight = Arc::new(AtomicUsize::new(0));

    let in_flight_for_mock = in_flight.clone();
    let max_in_flight_for_mock = max_in_flight.clone();
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(body_partial_json(json!({"method": "tools/call"})))
        .respond_with(move |request: &wiremock::Request| {
            let current = in_flight_for_mock.fetch_add(1, Ordering::SeqCst) + 1;
            max_in_flight_for_mock.fetch_max(current, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(50));
            in_flight_for_mock.fetch_sub(1, Ordering::SeqCst);
            let request_id = serde_json::from_slice::<serde_json::Value>(request.body.as_slice())
                .ok()
                .and_then(|body| body.get("id").and_then(serde_json::Value::as_u64))
                .unwrap_or(1);
            ResponseTemplate::new(200).set_body_json(json!({
                "jsonrpc": "2.0",
                "id": request_id,
                "result": {"content": [{"type": "text", "text": "ok"}]}
            }))
        })
        .mount(&server)
        .await;

    let upstream = Arc::new(HttpUpstream::new(
        "microsoft-dev",
        format!("{}/mcp", server.uri()).parse().unwrap(),
        BTreeMap::new(),
    ));

    let upstream_a = upstream.clone();
    let upstream_b = upstream.clone();
    let upstream_c = upstream.clone();
    let (first, second, third) = tokio::join!(
        upstream_a.call_tool("teams_list_joined_teams", json!({})),
        upstream_b.call_tool("teams_list_chats", json!({})),
        upstream_c.call_tool("teams_list_chats", json!({"limit": 5})),
    );

    first.unwrap();
    second.unwrap();
    third.unwrap();
    assert_eq!(
        max_in_flight.load(Ordering::SeqCst),
        1,
        "upstream session should serve one MCP request at a time"
    );
}

#[tokio::test]
async fn http_upstream_sse_response_selects_matching_json_rpc_id() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(body_partial_json(json!({"method": "tools/call"})))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(
                    "event: message\n\
                     data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\n\
                     event: message\n\
                     data: {\"jsonrpc\":\"2.0\",\"id\":99,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"wrong\"}]}}\n\n\
                     event: message\n\
                     data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"ok\"}]}}\n\n",
                ),
        )
        .mount(&server)
        .await;

    let upstream = HttpUpstream::new(
        "microsoft-dev",
        format!("{}/mcp", server.uri()).parse().unwrap(),
        BTreeMap::new(),
    );
    let result = upstream
        .call_tool("teams_list_joined_teams", json!({}))
        .await
        .unwrap();

    assert_eq!(result["content"][0]["text"], "ok");
}

#[tokio::test]
async fn http_upstream_sse_joins_multiline_data_within_event() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(body_partial_json(json!({"method": "tools/call"})))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(
                    "event: message\n\
                     data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"content\":[\n\
                     data: {\"type\":\"text\",\"text\":\"ok\"}]}}\n\n",
                ),
        )
        .mount(&server)
        .await;

    let upstream = HttpUpstream::new(
        "microsoft-dev",
        format!("{}/mcp", server.uri()).parse().unwrap(),
        BTreeMap::new(),
    );
    let result = upstream.call_tool("search", json!({})).await.unwrap();

    assert_eq!(result["content"][0]["text"], "ok");
}

#[tokio::test]
async fn http_upstream_rejects_mismatched_json_rpc_id() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(body_partial_json(json!({"method": "tools/call"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "jsonrpc": "2.0",
            "id": 99,
            "result": {"content": [{"type": "text", "text": "wrong"}]}
        })))
        .mount(&server)
        .await;

    let upstream = HttpUpstream::new(
        "microsoft-dev",
        format!("{}/mcp", server.uri()).parse().unwrap(),
        BTreeMap::new(),
    );
    let error = upstream
        .call_tool("teams_list_joined_teams", json!({}))
        .await
        .unwrap_err()
        .to_string();

    assert!(error.contains("did not match request id"));
}

#[tokio::test]
async fn http_upstream_reinitializes_after_stale_session_404() {
    let server = MockServer::start().await;
    let init_count = Arc::new(AtomicUsize::new(0));

    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(body_partial_json(json!({"method": "initialize"})))
        .respond_with({
            let init_count = Arc::clone(&init_count);
            move |_request: &wiremock::Request| {
                let attempt = init_count.fetch_add(1, Ordering::SeqCst);
                let (request_id, session_id) = if attempt == 0 {
                    (1, "session-old")
                } else {
                    (3, "session-new")
                };
                ResponseTemplate::new(200)
                    .insert_header("content-type", "application/json")
                    .insert_header("mcp-session-id", session_id)
                    .set_body_json(json!({
                        "jsonrpc": "2.0",
                        "id": request_id,
                        "result": {
                            "protocolVersion": "2025-06-18",
                            "capabilities": {"tools": {}},
                            "serverInfo": {"name": "fake", "version": "0.1.0"}
                        }
                    }))
            }
        })
        .expect(2)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(header("mcp-session-id", "session-old"))
        .and(body_partial_json(json!({"method": "tools/call"})))
        .respond_with(
            ResponseTemplate::new(404).set_body_json(json!({"message": "Session not found"})),
        )
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(header("mcp-session-id", "session-new"))
        .and(body_partial_json(json!({"method": "tools/call"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "jsonrpc": "2.0",
            "id": 4,
            "result": {"content": [{"type": "text", "text": "recovered"}]}
        })))
        .expect(1)
        .mount(&server)
        .await;

    let upstream = HttpUpstream::new(
        "creative-platform-local",
        format!("{}/mcp", server.uri()).parse().unwrap(),
        BTreeMap::new(),
    );

    upstream.initialize().await.unwrap();
    let result = upstream.call_tool("list_tools", json!({})).await.unwrap();

    assert_eq!(result["content"][0]["text"], "recovered");
    assert_eq!(init_count.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn http_upstream_404_without_session_does_not_reinitialize() {
    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(body_partial_json(json!({"method": "initialize"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "protocolVersion": "2025-06-18",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "fake", "version": "0.1.0"}
            }
        })))
        .expect(0)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(body_partial_json(json!({"method": "tools/list"})))
        .respond_with(
            ResponseTemplate::new(404).set_body_json(json!({"message": "Session not found"})),
        )
        .expect(1)
        .mount(&server)
        .await;

    let upstream = HttpUpstream::new(
        "creative-platform-local",
        format!("{}/mcp", server.uri()).parse().unwrap(),
        BTreeMap::new(),
    );

    let error = upstream.list_tools().await.unwrap_err().to_string();
    assert!(error.contains("404"));
}

#[tokio::test]
async fn http_upstream_stale_session_recovery_retries_only_once() {
    let server = MockServer::start().await;
    let init_count = Arc::new(AtomicUsize::new(0));

    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(body_partial_json(json!({"method": "initialize"})))
        .respond_with({
            let init_count = Arc::clone(&init_count);
            move |_request: &wiremock::Request| {
                let attempt = init_count.fetch_add(1, Ordering::SeqCst);
                let (request_id, session_id) = if attempt == 0 {
                    (1, "session-old")
                } else {
                    (3, "session-new")
                };
                ResponseTemplate::new(200)
                    .insert_header("content-type", "application/json")
                    .insert_header("mcp-session-id", session_id)
                    .set_body_json(json!({
                        "jsonrpc": "2.0",
                        "id": request_id,
                        "result": {
                            "protocolVersion": "2025-06-18",
                            "capabilities": {"tools": {}},
                            "serverInfo": {"name": "fake", "version": "0.1.0"}
                        }
                    }))
            }
        })
        .expect(2)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(header("mcp-session-id", "session-old"))
        .and(body_partial_json(json!({"method": "tools/call"})))
        .respond_with(
            ResponseTemplate::new(404).set_body_json(json!({"message": "Session not found"})),
        )
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(header("mcp-session-id", "session-new"))
        .and(body_partial_json(json!({"method": "tools/call"})))
        .respond_with(
            ResponseTemplate::new(404).set_body_json(json!({"message": "Session not found"})),
        )
        .expect(1)
        .mount(&server)
        .await;

    let upstream = HttpUpstream::new(
        "creative-platform-local",
        format!("{}/mcp", server.uri()).parse().unwrap(),
        BTreeMap::new(),
    );

    upstream.initialize().await.unwrap();
    let error = upstream
        .call_tool("list_tools", json!({}))
        .await
        .unwrap_err()
        .to_string();

    assert!(error.contains("404"));
    assert_eq!(init_count.load(Ordering::SeqCst), 2);
}
