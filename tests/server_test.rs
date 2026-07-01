use std::collections::BTreeMap;

use axum::{
    body::{to_bytes, Body},
    http::{header, Method, Request, StatusCode},
};
use mcplease::{catalog::ToolCatalog, mcp::Tool, router::ToolRouter, server::app};
use serde_json::{json, Value};
use tower::ServiceExt;

fn tool(name: &str) -> Tool {
    Tool {
        name: name.to_string(),
        description: None,
        input_schema: json!({"type": "object"}),
    }
}

#[tokio::test]
async fn server_returns_initialize_result() {
    let router = ToolRouter::new(ToolCatalog::default(), BTreeMap::new());
    let response = app(router)
        .oneshot(rpc("initialize", json!({"protocolVersion": "2025-06-18"})))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn server_lists_namespaced_tools() {
    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("github", vec![tool("search")])
        .unwrap();
    let router = ToolRouter::new(catalog, BTreeMap::new());

    let response = app(router)
        .oneshot(rpc("tools/list", json!({})))
        .await
        .unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(value["result"]["tools"][0]["name"], "github_search");
}

#[tokio::test]
async fn server_answers_cors_preflight_for_root_endpoint() {
    let router = ToolRouter::new(ToolCatalog::default(), BTreeMap::new());

    let response = app(router)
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
    let response = app(router)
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

#[tokio::test]
async fn root_endpoint_accepts_mcp_post_requests() {
    let router = ToolRouter::new(ToolCatalog::default(), BTreeMap::new());

    let response = app(router)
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
