use std::{collections::BTreeMap, sync::Arc};

use axum::{
    body::{to_bytes, Body},
    http::Request,
};
use mcplease::{
    catalog::ToolCatalog, client_events::ClientEventHub, router::ToolRouter, server::app,
    session::ClientSessions,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::RwLock;
use tower::ServiceExt;

const SKILL_MD: &str = include_str!("../skills/tool-discovery/SKILL.md");

async fn call(method: &str, params: Value) -> Value {
    let router = ToolRouter::new(ToolCatalog::default(), BTreeMap::new());
    let app = app(
        Arc::new(RwLock::new(router)),
        ClientSessions::new(),
        None,
        None,
        ClientEventHub::new(),
        None,
    );
    let request = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string(),
        ))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn initialize_declares_resources_and_skills_extension() {
    let value = call("initialize", json!({"protocolVersion": "2025-06-18"})).await;
    let capabilities = &value["result"]["capabilities"];

    assert_eq!(capabilities["resources"], json!({}));
    assert_eq!(
        capabilities["extensions"]["io.modelcontextprotocol/skills"],
        json!({})
    );
}

#[tokio::test]
async fn skills_list_serves_tool_discovery_with_digests() {
    let value = call("skills/list", json!({})).await;
    let result = &value["result"];

    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["ttlMs"], 300_000);
    assert_eq!(result["cacheScope"], "public");
    let skill = &result["skills"][0];
    assert_eq!(skill["uri"], "skill://tool-discovery/SKILL.md");
    assert_eq!(skill["frontmatter"]["name"], "tool-discovery");
    assert!(skill["frontmatter"]["description"]
        .as_str()
        .unwrap()
        .starts_with("Use when"));
    assert_eq!(
        skill["resources"][0],
        json!({
            "uri": "skill://tool-discovery/SKILL.md",
            "digest": format!("sha256:{:x}", Sha256::digest(SKILL_MD.as_bytes())),
            "size": SKILL_MD.len(),
        })
    );
    assert_eq!(
        skill["resources"][1]["uri"],
        "skill://tool-discovery/agents/openai.yaml"
    );
}

#[tokio::test]
async fn skills_get_returns_one_skill_and_rejects_unknown_uri() {
    let value = call(
        "skills/get",
        json!({"uri": "skill://tool-discovery/SKILL.md"}),
    )
    .await;
    assert_eq!(
        value["result"]["skill"]["frontmatter"]["name"],
        "tool-discovery"
    );
    assert_eq!(value["result"]["resultType"], "complete");

    let value = call("skills/get", json!({"uri": "skill://nope/SKILL.md"})).await;
    assert_eq!(value["error"]["code"], -32602);
    assert_eq!(
        value["error"]["message"],
        "No skill is served at skill://nope/SKILL.md"
    );
}

#[tokio::test]
async fn resources_list_and_read_serve_skill_files() {
    let value = call("resources/list", json!({})).await;
    let first = &value["result"]["resources"][0];
    assert_eq!(first["uri"], "skill://tool-discovery/SKILL.md");
    assert_eq!(first["name"], "tool-discovery");
    assert_eq!(first["mimeType"], "text/markdown");

    let value = call(
        "resources/read",
        json!({"uri": "skill://tool-discovery/SKILL.md"}),
    )
    .await;
    let content = &value["result"]["contents"][0];
    assert_eq!(content["text"], SKILL_MD);
    assert_eq!(content["mimeType"], "text/markdown");

    let value = call(
        "resources/read",
        json!({"uri": "skill://tool-discovery/nope.md"}),
    )
    .await;
    assert_eq!(value["error"]["code"], -32602);
}
