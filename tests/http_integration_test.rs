use std::collections::BTreeMap;

use axum::{
    body::{to_bytes, Body},
    http::Request,
};
use mcplease::{
    config::{AppConfig, HttpUpstreamConfig, ServerConfig, StatsConfig, UpstreamConfig},
    config_path::resolve_stats_path,
    registry::discover,
    router::ToolRouter,
    server::app,
    session::ClientSessions,
};
use serde_json::{json, Value};
use tower::ServiceExt;
use url::Url;
use wiremock::{
    matchers::{body_partial_json, method},
    Mock, MockServer, ResponseTemplate,
};

#[tokio::test]
async fn mcplease_discovers_and_calls_fake_http_upstream() {
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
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
        .expect(1)
        .mount(&upstream)
        .await;

    Mock::given(method("POST"))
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
        .mount(&upstream)
        .await;

    let config = AppConfig {
        version: 1,
        server: ServerConfig {
            listen: "127.0.0.1:7331".parse().unwrap(),
        },
        stats: StatsConfig {
            enabled: true,
            path: resolve_stats_path(
                "~/.config/mcplease/usage.db",
                &std::env::var("HOME").unwrap_or_else(|_| ".".to_string()),
            ),
        },
        upstreams: BTreeMap::from([(
            "github".to_string(),
            UpstreamConfig::Http(HttpUpstreamConfig {
                url: Url::parse(&upstream.uri()).unwrap(),
                headers: BTreeMap::new(),
                enabled: true,
            }),
        )]),
    };

    let discovery = discover(&config).await;
    let router = ToolRouter::new(discovery.catalog, discovery.upstreams);
    let response = app(router, ClientSessions::new(), None)
        .oneshot(rpc("tools/list", json!({})))
        .await
        .unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(value["result"]["tools"][0]["name"], "github_search");
}

fn rpc(method: &str, params: Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/mcp")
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
