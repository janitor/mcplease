use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt, path::PathBuf};

use mcplease::upstream::{
    stdio::{StdioUpstream, StdioUpstreamTimeouts},
    UpstreamTransport,
};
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

const INIT_THEN_EXIT_ON_STDIN_CLOSE: &str = r#"#!/usr/bin/env python3
import json
import sys

for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("method") == "initialize" and msg.get("id") is not None:
        print(json.dumps({
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "serverInfo": {"name": "fake", "version": "0.1.0"},
            },
        }), flush=True)
"#;

const INIT_THEN_HANG_ON_STDIN_CLOSE: &str = r#"#!/usr/bin/env python3
import json
import sys
import time

for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("method") == "initialize" and msg.get("id") is not None:
        print(json.dumps({
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "serverInfo": {"name": "fake", "version": "0.1.0"},
            },
        }), flush=True)

time.sleep(3600)
"#;

const DELAYED_SESSION_READY: &str = r#"#!/usr/bin/env python3
import json
import sys

initialized_notifications = 0

for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")
    req_id = msg.get("id")

    if method == "initialize" and req_id is not None:
        print(json.dumps({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "serverInfo": {"name": "fake", "version": "0.1.0"},
            },
        }), flush=True)
    elif method == "notifications/initialized":
        initialized_notifications += 1
    elif method == "tools/list" and req_id is not None:
        if initialized_notifications < 2:
            print(json.dumps({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {
                    "code": -32600,
                    "message": "Invalid request: Session not initialized",
                },
            }), flush=True)
        else:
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
"#;

const EXPIRES_SESSION_ON_FIRST_TOOL_CALL: &str = r#"#!/usr/bin/env python3
import json
import os
import sys

marker = os.environ["SESSION_NOT_FOUND_MARKER"]

for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")
    req_id = msg.get("id")

    if method == "initialize" and req_id is not None:
        print(json.dumps({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "serverInfo": {"name": "fake", "version": "0.1.0"},
            },
        }), flush=True)
    elif method == "tools/call" and req_id is not None:
        if not os.path.exists(marker):
            open(marker, "w").close()
            print(json.dumps({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {
                    "code": -32000,
                    "message": "Session not found",
                },
            }), flush=True)
            sys.exit(0)

        print(json.dumps({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {"content": [{"type": "text", "text": "ok-after-restart"}]},
        }), flush=True)
"#;

fn write_fake_server(script: &str) -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fake_mcp.py");
    fs::write(&path, script).unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).unwrap();
    (dir, path)
}

#[tokio::test]
async fn stdio_upstream_lists_and_calls_tools() {
    let (_dir, script) = write_fake_server(FAKE_MCP_SERVER);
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

#[tokio::test]
async fn stdio_upstream_shutdown_waits_for_process_exit() {
    let (_dir, script) = write_fake_server(INIT_THEN_EXIT_ON_STDIN_CLOSE);
    let upstream = StdioUpstream::new(
        "fake",
        script.to_string_lossy().to_string(),
        vec![],
        BTreeMap::new(),
    );

    upstream.initialize().await.unwrap();
    upstream.shutdown().await.unwrap();
    upstream.shutdown().await.unwrap();
}

#[tokio::test]
async fn stdio_upstream_shutdown_kills_on_timeout() {
    let (_dir, script) = write_fake_server(INIT_THEN_HANG_ON_STDIN_CLOSE);
    let upstream = StdioUpstream::new(
        "fake",
        script.to_string_lossy().to_string(),
        vec![],
        BTreeMap::new(),
    );

    upstream.initialize().await.unwrap();
    upstream.shutdown().await.unwrap();
}

#[tokio::test]
async fn stdio_upstream_retries_tools_list_when_session_not_ready_yet() {
    let (_dir, script) = write_fake_server(DELAYED_SESSION_READY);
    let upstream = StdioUpstream::new(
        "fake",
        script.to_string_lossy().to_string(),
        vec![],
        BTreeMap::new(),
    );

    upstream.initialize().await.unwrap();
    let tools = upstream.list_tools().await.unwrap();
    assert_eq!(tools[0].name, "search");
}

#[tokio::test]
async fn stdio_upstream_restarts_and_retries_when_session_disappears() {
    let (_dir, script) = write_fake_server(EXPIRES_SESSION_ON_FIRST_TOOL_CALL);
    let marker_dir = tempfile::tempdir().unwrap();
    let marker_path = marker_dir.path().join("session-expired");

    let upstream = StdioUpstream::new(
        "fake",
        script.to_string_lossy().to_string(),
        vec![],
        BTreeMap::from([(
            "SESSION_NOT_FOUND_MARKER".to_string(),
            marker_path.to_string_lossy().to_string(),
        )]),
    );

    upstream.initialize().await.unwrap();
    let result = upstream
        .call_tool("search", json!({"query": "rust"}))
        .await
        .unwrap();

    assert_eq!(result["content"][0]["text"], "ok-after-restart");
}

#[tokio::test]
async fn stdio_upstream_read_times_out_when_process_never_replies() {
    let upstream = StdioUpstream::new_with_timeouts(
        "hang",
        "sh".to_string(),
        vec!["-c".to_string(), "while read line; do :; done".to_string()],
        BTreeMap::new(),
        StdioUpstreamTimeouts {
            request: std::time::Duration::from_millis(50),
            shutdown: std::time::Duration::from_secs(5),
            init_retry_delay: std::time::Duration::from_millis(1),
        },
    );

    let started = std::time::Instant::now();
    let error = upstream.initialize().await.unwrap_err();

    assert!(started.elapsed() < std::time::Duration::from_secs(1));
    assert!(error.to_string().contains("timed out"));
}
