use std::{collections::BTreeMap, sync::Arc};

use axum::{
    body::{to_bytes, Body},
    http::Request,
};
use mcplease::{
    client_events::ClientEventHub,
    config::{
        AppConfig, HttpUpstreamConfig, ServerConfig, StatsConfig, StorageConfig, ToolSurfaceConfig,
        ToolSurfaceMode, UpstreamConfig,
    },
    config_path::resolve_data_path,
    oauth::{OAuthToken, OAuthTokenStore},
    registry::discover,
    router::ToolRouter,
    server::app,
    session::ClientSessions,
    storage::open_database,
    tool_surface::ToolSurface,
};
use serde_json::{json, Value};
use tempfile::NamedTempFile;
use tokio::sync::RwLock;
use tower::ServiceExt;
use url::Url;
use wiremock::{
    matchers::{body_partial_json, header, method},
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
        storage: StorageConfig {
            path: resolve_data_path(
                "~/.config/mcplease/mcplease.db",
                &std::env::var("HOME").unwrap_or_else(|_| ".".to_string()),
            ),
        },
        stats: StatsConfig {
            enabled: true,
            path: resolve_data_path(
                "~/.config/mcplease/usage.db",
                &std::env::var("HOME").unwrap_or_else(|_| ".".to_string()),
            ),
        },
        tool_surface: ToolSurfaceConfig {
            mode: ToolSurfaceMode::Static,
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
    let response = app(
        Arc::new(RwLock::new(router)),
        ClientSessions::new(),
        None,
        None,
        ClientEventHub::new(),
        ToolSurface::Static,
    )
    .oneshot(rpc("tools/list", json!({})))
    .await
    .unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(value["result"]["tools"][0]["name"], "github_search");
}

#[tokio::test]
async fn discovery_sends_cached_oauth_token_from_storage() {
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(header("authorization", "Bearer cached-access"))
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
        .mount(&upstream)
        .await;

    let db = NamedTempFile::new().unwrap();
    let resource_url = Url::parse(&upstream.uri()).unwrap();
    let resource_uri = resource_url.as_str().to_string();
    OAuthTokenStore::new(open_database(db.path()).unwrap())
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

    let config = AppConfig {
        version: 1,
        server: ServerConfig {
            listen: "127.0.0.1:7331".parse().unwrap(),
        },
        storage: StorageConfig {
            path: db.path().to_path_buf(),
        },
        stats: StatsConfig {
            enabled: true,
            path: resolve_data_path(
                "~/.config/mcplease/usage.db",
                &std::env::var("HOME").unwrap_or_else(|_| ".".to_string()),
            ),
        },
        tool_surface: ToolSurfaceConfig {
            mode: ToolSurfaceMode::Static,
        },
        upstreams: BTreeMap::from([(
            "github".to_string(),
            UpstreamConfig::Http(HttpUpstreamConfig {
                url: resource_url,
                headers: BTreeMap::new(),
                enabled: true,
            }),
        )]),
    };

    let discovery = discover(&config).await;

    assert_eq!(discovery.catalog.list_tools()[0].name, "github_search");
    assert!(discovery.auth_required.is_empty());
    assert!(discovery.unhealthy.is_empty());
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
