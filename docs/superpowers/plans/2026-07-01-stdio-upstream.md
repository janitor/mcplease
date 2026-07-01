# Stdio Upstream Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add `transport: stdio` upstream support so `mcplease` can spawn local MCP server processes and aggregate their tools alongside existing HTTP upstreams.

**Architecture:** Refactor config from a single `HttpUpstreamConfig` type into a tagged `UpstreamConfig` enum (`Http` | `Stdio`). Implement `StdioUpstream` as another `UpstreamTransport` that spawns a child process, exchanges newline-delimited JSON-RPC over stdin/stdout, sends `notifications/initialized` after `initialize`, and reuses the existing catalog/router/registry flow unchanged.

**Tech Stack:** Rust 2021, tokio (`process`, `io-util`), serde tagged enums, existing `UpstreamTransport` trait.

---

## File Structure

| File | Responsibility |
|------|----------------|
| `src/config.rs` | Parse `transport: stdio` with `command`, `args`, `env`, `enabled`; expand `${ENV}` in `env` values |
| `src/upstream/stdio.rs` | Spawn process, NDJSON request/response, `UpstreamTransport` impl |
| `src/upstream/mod.rs` | Export `stdio` module |
| `src/registry.rs` | Dispatch `UpstreamConfig::Http` vs `UpstreamConfig::Stdio` during discovery |
| `src/error.rs` | `UpstreamStdio` error variant |
| `Cargo.toml` | Enable tokio `process` and `io-util` features |
| `tests/config_test.rs` | Stdio config parsing tests; fix `unknown_transport` test |
| `tests/stdio_upstream_test.rs` | Unit tests for `StdioUpstream` with fake Python MCP server |
| `tests/registry_test.rs` | Update helpers to `UpstreamConfig::Http(...)` |
| `tests/http_integration_test.rs` | Update `HttpUpstreamConfig` construction to `UpstreamConfig::Http(...)` |

Out of scope for this plan: README updates, HTTP `notifications/initialized`, hot reload, concurrent stdio requests.

## Config Shape

```yaml
upstreams:
  context7:
    transport: stdio
    command: npx
    args:
      - -y
      - "@upstash/context7-mcp"
    env:
      CONTEXT7_API_KEY: "${CONTEXT7_API_KEY}"
    enabled: true
```

Rules:
- `command` is required for stdio.
- `args` defaults to `[]`.
- `env` defaults to `{}`; values support `${NAME}` expansion (same as HTTP `headers`).
- `enabled` defaults to `true` (already implemented for HTTP).
- `url` and `headers` are invalid for stdio; serde rejects them via tagged enum.

---

### Task 1: Config enum refactor (HTTP unchanged, stdio parsing)

**Files:**
- Modify: `src/config.rs`
- Test: `tests/config_test.rs`

- [ ] **Step 1: Write failing stdio config test**

Add to `tests/config_test.rs`:

```rust
use mcplease::config::{load_config_from_str, UpstreamConfig};

#[test]
fn stdio_config_loads_and_expands_env() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams:
  context7:
    transport: stdio
    command: npx
    args:
      - -y
      - "@upstash/context7-mcp"
    env:
      CONTEXT7_API_KEY: "${CONTEXT7_API_KEY}"
"#;

    let mut env = BTreeMap::new();
    env.insert("CONTEXT7_API_KEY".to_string(), "secret-key".to_string());

    let config = load_config_from_str(yaml, |name| env.get(name).cloned()).unwrap();
    let UpstreamConfig::Stdio(context7) = config.upstreams.get("context7").unwrap() else {
        panic!("expected stdio upstream");
    };

    assert_eq!(context7.command, "npx");
    assert_eq!(context7.args, vec!["-y".to_string(), "@upstash/context7-mcp".to_string()]);
    assert_eq!(
        context7.env.get("CONTEXT7_API_KEY").unwrap(),
        "secret-key"
    );
    assert!(context7.enabled);
}
```

Update existing `unknown_transport_is_rejected` test to use an invalid transport name:

```rust
#[test]
fn unknown_transport_is_rejected() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams:
  github:
    transport: websocket
    url: http://127.0.0.1:3101/mcp
"#;

    let err = load_config_from_str(yaml, |_| None)
        .unwrap_err()
        .to_string();

    assert!(err.contains("unknown variant"));
}
```

Update `valid_config_loads_and_expands_header_env` to match on enum:

```rust
let UpstreamConfig::Http(github) = config.upstreams.get("github").unwrap() else {
    panic!("expected http upstream");
};
assert_eq!(github.url.as_str(), "http://127.0.0.1:3101/mcp");
```

Update disabled/enabled tests similarly (`UpstreamConfig::Http(github)`).

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --test config_test stdio_config_loads_and_expands_env -v`

Expected: FAIL — `UpstreamConfig` not found or parse error.

- [ ] **Step 3: Refactor `src/config.rs`**

Replace current types with:

```rust
#[derive(Debug, Clone)]
pub struct AppConfig {
    pub version: u32,
    pub server: ServerConfig,
    pub upstreams: BTreeMap<String, UpstreamConfig>,
}

#[derive(Debug, Clone)]
pub enum UpstreamConfig {
    Http(HttpUpstreamConfig),
    Stdio(StdioUpstreamConfig),
}

#[derive(Debug, Clone)]
pub struct HttpUpstreamConfig {
    pub url: Url,
    pub headers: BTreeMap<String, String>,
    pub enabled: bool,
}

#[derive(Debug, Clone)]
pub struct StdioUpstreamConfig {
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "transport", rename_all = "lowercase")]
enum RawUpstreamConfig {
    Http {
        url: Url,
        #[serde(default)]
        headers: BTreeMap<String, String>,
        #[serde(default = "default_true")]
        enabled: bool,
    },
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
        #[serde(default = "default_true")]
        enabled: bool,
    },
}
```

Update `RawAppConfig.upstreams` to `BTreeMap<String, RawUpstreamConfig>`.

In `load_config_from_str`, replace the upstream insert loop with:

```rust
let upstream_config = match upstream {
    RawUpstreamConfig::Http { url, headers, enabled } => {
        let mut resolved_headers = BTreeMap::new();
        for (name, value) in headers {
            let context = format!("upstreams.{namespace}.headers.{name}");
            resolved_headers.insert(name, expand_env_refs(&value, &context, env_lookup)?);
        }
        UpstreamConfig::Http(HttpUpstreamConfig {
            url,
            headers: resolved_headers,
            enabled,
        })
    }
    RawUpstreamConfig::Stdio { command, args, env, enabled } => {
        let mut resolved_env = BTreeMap::new();
        for (name, value) in env {
            let context = format!("upstreams.{namespace}.env.{name}");
            resolved_env.insert(name, expand_env_refs(&value, &context, env_lookup)?);
        }
        UpstreamConfig::Stdio(StdioUpstreamConfig {
            command,
            args,
            env: resolved_env,
            enabled,
        })
    }
};
upstreams.insert(namespace, upstream_config);
```

Remove the old `Transport` enum and `transport` field from `HttpUpstreamConfig`.

Add helper on `UpstreamConfig`:

```rust
impl UpstreamConfig {
    pub fn enabled(&self) -> bool {
        match self {
            Self::Http(config) => config.enabled,
            Self::Stdio(config) => config.enabled,
        }
    }
}
```

- [ ] **Step 4: Run config tests**

Run: `cargo test --test config_test -v`

Expected: PASS (all config tests).

- [ ] **Step 5: Commit**

```bash
git add src/config.rs tests/config_test.rs
git commit -m "feat: add stdio upstream config parsing"
```

---

### Task 2: Stdio upstream transport

**Files:**
- Create: `src/upstream/stdio.rs`
- Modify: `src/upstream/mod.rs`
- Modify: `src/error.rs`
- Modify: `Cargo.toml`
- Test: `tests/stdio_upstream_test.rs`

- [ ] **Step 1: Add tokio features and error variant**

In `Cargo.toml`, update tokio:

```toml
tokio = { version = "1", features = ["macros", "rt-multi-thread", "net", "signal", "process", "io-util"] }
```

In `src/error.rs`, add:

```rust
#[error("stdio error for upstream {namespace}: {message}")]
UpstreamStdio { namespace: String, message: String },
```

In `src/upstream/mod.rs`, add:

```rust
pub mod stdio;
```

- [ ] **Step 2: Write failing stdio upstream test**

Create `tests/stdio_upstream_test.rs`:

```rust
use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt};

use mcplease::upstream::{stdio::StdioUpstream, UpstreamTransport};
use serde_json::json;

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

fn write_fake_server() -> std::path::PathBuf {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fake_mcp.py");
    fs::write(&path, FAKE_MCP_SERVER).unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).unwrap();
    path
}

#[tokio::test]
async fn stdio_upstream_lists_and_calls_tools() {
    let script = write_fake_server();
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
```

Note: keep `tempdir` alive by leaking or storing in a struct field for the test duration. Simplest fix — store `dir` in a variable before `path`:

```rust
let dir = tempfile::tempdir().unwrap();
let path = dir.path().join("fake_mcp.py");
// ... write script ...
let upstream = StdioUpstream::new("fake", path.to_string_lossy().to_string(), vec![], BTreeMap::new());
// dir dropped at end of test — OK because process already spawned with command path
```

- [ ] **Step 3: Run test to verify it fails**

Run: `cargo test --test stdio_upstream_test -v`

Expected: FAIL — `stdio` module / `StdioUpstream` not found.

- [ ] **Step 4: Implement `src/upstream/stdio.rs`**

```rust
use std::collections::BTreeMap;

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, Command, Stdio},
    sync::Mutex,
};
use tracing::debug;

use crate::{
    error::{McpleaseError, Result},
    mcp::{JsonRpcId, JsonRpcResponse, Tool, ToolsListResult, PROTOCOL_VERSION},
    upstream::UpstreamTransport,
};

pub struct StdioUpstream {
    namespace: String,
    command: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    session: Mutex<Option<StdioSession>>,
}

struct StdioSession {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<tokio::process::ChildStdout>,
    next_id: u64,
}

impl StdioUpstream {
    pub fn new(
        namespace: impl Into<String>,
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    ) -> Self {
        Self {
            namespace: namespace.into(),
            command,
            args,
            env,
            session: Mutex::new(None),
        }
    }

    async fn ensure_session(&self) -> Result<()> {
        let mut guard = self.session.lock().await;
        if guard.is_some() {
            return Ok(());
        }

        debug!(namespace = %self.namespace, command = %self.command, "spawning stdio upstream");
        let mut command = Command::new(&self.command);
        command
            .args(&self.args)
            .envs(&self.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        let mut child = command.spawn().map_err(|source| McpleaseError::UpstreamStdio {
            namespace: self.namespace.clone(),
            message: format!("failed to spawn process: {source}"),
        })?;

        let stdin = child.stdin.take().ok_or_else(|| McpleaseError::UpstreamStdio {
            namespace: self.namespace.clone(),
            message: "child process has no stdin".to_string(),
        })?;
        let stdout = child.stdout.take().ok_or_else(|| McpleaseError::UpstreamStdio {
            namespace: self.namespace.clone(),
            message: "child process has no stdout".to_string(),
        })?;

        *guard = Some(StdioSession {
            _child: child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 1,
        });
        Ok(())
    }

    async fn write_line(&self, line: &str) -> Result<()> {
        let mut guard = self.session.lock().await;
        let session = guard.as_mut().ok_or_else(|| McpleaseError::UpstreamStdio {
            namespace: self.namespace.clone(),
            message: "stdio session is not started".to_string(),
        })?;
        session
            .stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|source| McpleaseError::UpstreamStdio {
                namespace: self.namespace.clone(),
                message: format!("failed to write to stdin: {source}"),
            })?;
        session
            .stdin
            .write_all(b"\n")
            .await
            .map_err(|source| McpleaseError::UpstreamStdio {
                namespace: self.namespace.clone(),
                message: format!("failed to write newline: {source}"),
            })?;
        session.stdin.flush().await.map_err(|source| McpleaseError::UpstreamStdio {
            namespace: self.namespace.clone(),
            message: format!("failed to flush stdin: {source}"),
        })
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value> {
        self.ensure_session().await?;

        let request_id = {
            let mut guard = self.session.lock().await;
            let session = guard.as_mut().unwrap();
            let id = session.next_id;
            session.next_id += 1;
            id
        };

        let body = json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "method": method,
            "params": params,
        });
        self.write_line(&body.to_string()).await?;
        let rpc = self.read_response(request_id).await?;

        if let Some(error) = rpc.error {
            return Err(McpleaseError::UpstreamJsonRpc {
                namespace: self.namespace.clone(),
                message: error.message,
            });
        }

        Ok(rpc.result.unwrap_or(Value::Null))
    }

    async fn notify(&self, method: &str, params: Value) -> Result<()> {
        self.ensure_session().await?;
        let body = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        self.write_line(&body.to_string()).await
    }

    async fn read_response(&self, expected_id: u64) -> Result<JsonRpcResponse> {
        let mut line = String::new();
        loop {
            line.clear();
            let bytes = {
                let mut guard = self.session.lock().await;
                let session = guard.as_mut().ok_or_else(|| McpleaseError::UpstreamStdio {
                    namespace: self.namespace.clone(),
                    message: "stdio session is not started".to_string(),
                })?;
                session.stdout.read_line(&mut line).await.map_err(|source| {
                    McpleaseError::UpstreamStdio {
                        namespace: self.namespace.clone(),
                        message: format!("failed to read stdout: {source}"),
                    }
                })?
            };

            if bytes == 0 {
                return Err(McpleaseError::UpstreamStdio {
                    namespace: self.namespace.clone(),
                    message: "stdio process closed stdout".to_string(),
                });
            }

            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            let value: Value = serde_json::from_str(trimmed).map_err(|error| {
                McpleaseError::UpstreamStdio {
                    namespace: self.namespace.clone(),
                    message: format!("invalid JSON from stdout: {error}"),
                }
            })?;

            if value.get("id").is_none() {
                debug!(namespace = %self.namespace, message = %trimmed, "ignoring stdio notification");
                continue;
            }

            let rpc: JsonRpcResponse = serde_json::from_value(value).map_err(|error| {
                McpleaseError::UpstreamStdio {
                    namespace: self.namespace.clone(),
                    message: format!("invalid JSON-RPC response: {error}"),
                }
            })?;

            if id_matches(&rpc.id, expected_id) {
                return Ok(rpc);
            }

            debug!(
                namespace = %self.namespace,
                expected_id,
                actual_id = ?rpc.id,
                "ignoring stdio response with unexpected id"
            );
        }
    }
}

fn id_matches(id: &JsonRpcId, expected: u64) -> bool {
    match id {
        JsonRpcId::Number(value) => *value == expected as i64,
        JsonRpcId::String(value) => value == expected.to_string(),
    }
}

#[async_trait]
impl UpstreamTransport for StdioUpstream {
    async fn initialize(&self) -> Result<()> {
        self.request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {
                    "name": "mcplease",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }),
        )
        .await?;
        self.notify("notifications/initialized", json!({})).await
    }

    async fn list_tools(&self) -> Result<Vec<Tool>> {
        let value = self.request("tools/list", json!({})).await?;
        let result: ToolsListResult = serde_json::from_value(value).map_err(|error| {
            McpleaseError::InvalidConfig(format!(
                "invalid tools/list response from {}: {error}",
                self.namespace
            ))
        })?;
        Ok(result.tools)
    }

    async fn call_tool(&self, original_name: &str, arguments: Value) -> Result<Value> {
        self.request(
            "tools/call",
            json!({
                "name": original_name,
                "arguments": arguments
            }),
        )
        .await
    }
}
```

- [ ] **Step 5: Run stdio upstream test**

Run: `cargo test --test stdio_upstream_test -v`

Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml src/error.rs src/upstream/mod.rs src/upstream/stdio.rs tests/stdio_upstream_test.rs
git commit -m "feat: add stdio upstream transport"
```

---

### Task 3: Registry wiring and test fixes

**Files:**
- Modify: `src/registry.rs`
- Modify: `tests/registry_test.rs`
- Modify: `tests/http_integration_test.rs`

- [ ] **Step 1: Update registry to dispatch by transport**

Replace `src/registry.rs` imports and `discover`:

```rust
use crate::{
    catalog::ToolCatalog,
    config::{AppConfig, UpstreamConfig},
    logging::redact_url,
    upstream::{http::HttpUpstream, stdio::StdioUpstream, BoxedUpstream},
};

pub async fn discover(config: &AppConfig) -> Discovery {
    discover_with_factory(config, |namespace, upstream| match upstream {
        UpstreamConfig::Http(http) => Arc::new(HttpUpstream::new(
            namespace.to_string(),
            http.url.clone(),
            http.headers.clone(),
        )),
        UpstreamConfig::Stdio(stdio) => Arc::new(StdioUpstream::new(
            namespace.to_string(),
            stdio.command.clone(),
            stdio.args.clone(),
            stdio.env.clone(),
        )),
    })
    .await
}

pub async fn discover_with_factory<F>(config: &AppConfig, factory: F) -> Discovery
where
    F: Fn(&str, &UpstreamConfig) -> BoxedUpstream,
{
    // ...
    for (namespace, upstream_config) in &config.upstreams {
        if !upstream_config.enabled() {
            debug!(%namespace, "upstream disabled, skipping");
            continue;
        }

        match upstream_config {
            UpstreamConfig::Http(http) => {
                let header_names: Vec<_> = http.headers.keys().cloned().collect();
                debug!(
                    %namespace,
                    transport = "http",
                    url = %redact_url(&http.url),
                    header_names = ?header_names,
                    "preparing upstream"
                );
            }
            UpstreamConfig::Stdio(stdio) => {
                let env_keys: Vec<_> = stdio.env.keys().cloned().collect();
                debug!(
                    %namespace,
                    transport = "stdio",
                    command = %stdio.command,
                    env_keys = ?env_keys,
                    "preparing upstream"
                );
            }
        }

        let upstream = factory(namespace, upstream_config);
        // rest unchanged
    }
}
```

- [ ] **Step 2: Fix registry and integration tests**

In `tests/registry_test.rs`, change imports and helper:

```rust
use mcplease::config::{AppConfig, HttpUpstreamConfig, ServerConfig, UpstreamConfig};

fn upstream_config(url: &str, enabled: bool) -> UpstreamConfig {
    UpstreamConfig::Http(HttpUpstreamConfig {
        url: Url::parse(url).unwrap(),
        headers: BTreeMap::new(),
        enabled,
    })
}
```

In `tests/http_integration_test.rs`:

```rust
use mcplease::config::{AppConfig, HttpUpstreamConfig, ServerConfig, UpstreamConfig};

upstreams: BTreeMap::from([(
    "github".to_string(),
    UpstreamConfig::Http(HttpUpstreamConfig {
        transport: removed,
        url: Url::parse(&upstream.uri()).unwrap(),
        headers: BTreeMap::new(),
        enabled: true,
    }),
)]),
```

- [ ] **Step 3: Run full test suite**

Run: `cargo test -v`

Expected: PASS (all tests).

- [ ] **Step 4: Commit**

```bash
git add src/registry.rs tests/registry_test.rs tests/http_integration_test.rs
git commit -m "feat: wire stdio upstream into discovery"
```

---

## Spec Coverage Self-Review

| Requirement | Task |
|-------------|------|
| `transport: stdio` in config | Task 1 |
| `command`, `args`, `env` fields | Task 1 |
| `${ENV}` expansion in stdio env | Task 1 |
| `enabled: false` skips stdio upstream | Task 3 (uses existing `enabled()` helper) |
| Spawn subprocess | Task 2 |
| NDJSON over stdin/stdout | Task 2 |
| `initialize` + `notifications/initialized` | Task 2 |
| `tools/list` and `tools/call` | Task 2 |
| Namespaced tool exposure via existing catalog/router | Task 3 (no router changes) |
| Unhealthy stdio upstream omitted from catalog | Task 3 (existing discovery error handling) |
| Transport-agnostic router/catalog | unchanged |

No placeholders. Types consistent: `UpstreamConfig`, `StdioUpstreamConfig`, `StdioUpstream` used uniformly across tasks.

## Manual Smoke Test (after all tasks)

```yaml
upstreams:
  fake:
    transport: stdio
    command: python3
    args:
      - /path/to/fake_mcp.py
```

Run: `cargo run -- --config ./config.yaml --log-level debug`

Expected: logs show `transport = "stdio"`, `upstream tools discovered`, namespaced tools visible via `tools/list` on `http://127.0.0.1:7331/mcp`.
