use std::collections::BTreeMap;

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
