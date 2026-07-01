use std::{collections::BTreeMap, time::Duration};

use mcplease::upstream::{http::HttpUpstream, UpstreamTransport};
use serde_json::json;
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
                     data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"tools\":[{\"name\":\"search\",\"description\":\"Search\",\"inputSchema\":{\"type\":\"object\"}}]}}\n\n",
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

    let upstream = HttpUpstream::new(
        "github",
        format!("{}/mcp", server.uri()).parse().unwrap(),
        BTreeMap::new(),
    );

    upstream.initialize().await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), upstream.shutdown())
        .await
        .expect("shutdown should have its own timeout")
        .unwrap();
}
