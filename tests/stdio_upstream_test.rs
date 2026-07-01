use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt, path::PathBuf};

use mcplease::upstream::{stdio::StdioUpstream, UpstreamTransport};
use serde_json::json;
use tempfile::TempDir;

const FAKE_MCP_SERVER: &str = r#"#!/usr/bin/env python3
import json
import sys

for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")
    req_id = msg.get("id")

    if method == "initialize":
        print(json.dumps({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": "2025-06-18",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "fake", "version": "0.1.0"},
            },
        }), flush=True)
    elif method == "tools/list":
        print(json.dumps({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "tools": [{
                    "name": "search",
                    "description": "Search",
                    "inputSchema": {"type": "object"},
                }],
            },
        }), flush=True)
    elif method == "tools/call":
        print(json.dumps({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {"content": [{"type": "text", "text": "ok"}]},
        }), flush=True)
"#;

fn write_fake_server() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fake_mcp.py");
    fs::write(&path, FAKE_MCP_SERVER).unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).unwrap();
    (dir, path)
}

#[tokio::test]
async fn stdio_upstream_lists_and_calls_tools() {
    let (_dir, script) = write_fake_server();
    let upstream = StdioUpstream::new(
        "fake",
        script.to_string_lossy().to_string(),
        vec![],
        BTreeMap::new(),
    );

    upstream.initialize().await.unwrap();
    let tools = upstream.list_tools().await.unwrap();
    assert_eq!(tools[0].name, "search");

    let result = upstream
        .call_tool("search", json!({"query": "rust"}))
        .await
        .unwrap();
    assert_eq!(result["content"][0]["text"], "ok");
}
