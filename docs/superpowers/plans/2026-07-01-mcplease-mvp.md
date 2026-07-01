# mcplease MVP Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build the first local `mcplease` Rust daemon that exposes one MCP Streamable HTTP endpoint and aggregates tools from configured HTTP upstream MCP servers.

**Architecture:** The binary loads XDG YAML config, resolves secret-bearing header values from environment variables, initializes each upstream MCP HTTP server, discovers tools with `tools/list`, exposes namespaced tools to clients, and routes `tools/call` back to the original upstream tool name. The core catalog/router code is transport-agnostic enough for future stdio/SSE work, while the MVP implements only HTTP upstreams and an HTTP-facing MCP server.

**Tech Stack:** Rust 2021, `tokio`, `axum`, `reqwest`, `serde`, `serde_json`, `serde_yaml`, `clap`, `tracing`, `tracing-subscriber`, `thiserror`, `anyhow`, `async-trait`, `regex`, `url`, `tempfile`, `wiremock`.

---

## Reference Context

- Design spec: `docs/superpowers/specs/2026-07-01-mcplease-design.md`
- MCP lifecycle requires `initialize` before normal protocol operation.
- MCP Streamable HTTP uses JSON-RPC over HTTP POST to a single endpoint.
- MVP handles only these MCP methods: `initialize`, `tools/list`, `tools/call`.
- Source references used while writing this plan:
  - `https://modelcontextprotocol.io/specification/2025-06-18/basic/lifecycle`
  - `https://modelcontextprotocol.io/specification/2025-06-18/basic/transports`
  - `https://modelcontextprotocol.io/specification/2025-06-18/server/tools`

## File Structure

- Create `Cargo.toml`: crate metadata, runtime dependencies, dev dependencies.
- Create `src/main.rs`: CLI parsing, logging setup, config loading, startup discovery, HTTP server launch.
- Create `src/lib.rs`: module exports for tests and binary.
- Create `src/error.rs`: shared `McpleaseError` and `Result` alias.
- Create `src/config_path.rs`: `--config`, `MCPLEASE_CONFIG`, XDG fallback resolution.
- Create `src/secrets.rs`: `${ENV_NAME}` expansion for header values.
- Create `src/config.rs`: YAML config structs and validation.
- Create `src/mcp.rs`: minimal JSON-RPC and MCP tool protocol structs.
- Create `src/catalog.rs`: namespaced tool catalog and mapping to upstream/original tool names.
- Create `src/upstream/mod.rs`: `UpstreamTransport` trait and common upstream types.
- Create `src/upstream/http.rs`: HTTP upstream MCP client with headers, initialize, tools/list, tools/call.
- Create `src/router.rs`: route namespaced tool calls through upstream transports.
- Create `src/server.rs`: external MCP HTTP endpoint using `axum`.
- Create `tests/config_path_test.rs`: config path behavior.
- Create `tests/config_test.rs`: config validation and header env expansion.
- Create `tests/catalog_router_test.rs`: namespacing and routing behavior.
- Create `tests/http_integration_test.rs`: fake HTTP upstream and real `mcplease` request flow.

## Task 1: Rust Project Scaffold

**Files:**
- Create: `Cargo.toml`
- Create: `src/lib.rs`
- Create: `src/main.rs`
- Create: `src/error.rs`
- Create: placeholder module files under `src/`

- [ ] **Step 1: Create the crate manifest**

Write `Cargo.toml`:

```toml
[package]
name = "mcplease"
version = "0.1.0"
edition = "2021"
license = "MIT"

[dependencies]
async-trait = "0.1"
axum = "0.7"
clap = { version = "4", features = ["derive", "env"] }
regex = "1"
reqwest = { version = "0.12", features = ["json", "stream"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
serde_yaml = "0.9"
thiserror = "1"
tokio = { version = "1", features = ["macros", "rt-multi-thread", "net", "signal"] }
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter", "json"] }
url = "2"

[dev-dependencies]
tempfile = "3"
wiremock = "0.6"
```

- [ ] **Step 2: Add shared error type**

Write `src/error.rs`:

```rust
use std::path::PathBuf;

pub type Result<T> = std::result::Result<T, McpleaseError>;

#[derive(Debug, thiserror::Error)]
pub enum McpleaseError {
    #[error("config path does not exist: {0}")]
    ConfigPathMissing(PathBuf),

    #[error("failed to read config {path}: {source}")]
    ConfigRead {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("failed to parse config {path}: {source}")]
    ConfigParse {
        path: PathBuf,
        source: serde_yaml::Error,
    },

    #[error("invalid config: {0}")]
    InvalidConfig(String),

    #[error("missing environment variable {name} referenced by {context}")]
    MissingEnv { name: String, context: String },

    #[error("http error for upstream {namespace}: {source}")]
    UpstreamHttp {
        namespace: String,
        source: reqwest::Error,
    },

    #[error("upstream {namespace} returned JSON-RPC error: {message}")]
    UpstreamJsonRpc {
        namespace: String,
        message: String,
    },

    #[error("unknown namespace: {0}")]
    UnknownNamespace(String),

    #[error("unknown tool: {0}")]
    UnknownTool(String),

    #[error("invalid tool name {0}; expected <namespace>.<tool>")]
    InvalidToolName(String),
}
```

- [ ] **Step 3: Add module exports, placeholder modules, and a placeholder main**

Write `src/lib.rs`:

```rust
pub mod catalog;
pub mod config;
pub mod config_path;
pub mod error;
pub mod mcp;
pub mod router;
pub mod secrets;
pub mod server;
pub mod upstream;
```

Create empty placeholder files so the crate compiles before each module is implemented:

```text
src/catalog.rs
src/config.rs
src/config_path.rs
src/mcp.rs
src/router.rs
src/secrets.rs
src/server.rs
src/upstream/mod.rs
```

Write `src/main.rs`:

```rust
fn main() {
    println!("mcplease scaffold");
}
```

- [ ] **Step 4: Verify the scaffold builds**

Run:

```bash
cargo test
```

Expected: PASS with zero tests compiled successfully.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml src
git commit -m "chore: scaffold rust project"
```

## Task 2: Config Path Resolution

**Files:**
- Create: `src/config_path.rs`
- Create: `tests/config_path_test.rs`

- [ ] **Step 1: Write failing config path tests**

Write `tests/config_path_test.rs`:

```rust
use std::path::PathBuf;

use mcplease::config_path::resolve_config_path;

#[test]
fn explicit_config_has_highest_priority() {
    let path = resolve_config_path(
        Some(PathBuf::from("/tmp/explicit.yaml")),
        Some("/tmp/env.yaml"),
        Some("/tmp/xdg"),
        "/home/alice",
    );

    assert_eq!(path, PathBuf::from("/tmp/explicit.yaml"));
}

#[test]
fn env_config_beats_xdg_default() {
    let path = resolve_config_path(None, Some("/tmp/env.yaml"), Some("/tmp/xdg"), "/home/alice");

    assert_eq!(path, PathBuf::from("/tmp/env.yaml"));
}

#[test]
fn xdg_config_home_is_used_when_set() {
    let path = resolve_config_path(None, None, Some("/tmp/xdg"), "/home/alice");

    assert_eq!(path, PathBuf::from("/tmp/xdg/mcplease/config.yaml"));
}

#[test]
fn home_dot_config_is_fallback() {
    let path = resolve_config_path(None, None, None, "/home/alice");

    assert_eq!(path, PathBuf::from("/home/alice/.config/mcplease/config.yaml"));
}
```

- [ ] **Step 2: Run tests and verify failure**

Run:

```bash
cargo test --test config_path_test
```

Expected: FAIL because `config_path` module/functions are not implemented.

- [ ] **Step 3: Implement config path resolution**

Write `src/config_path.rs`:

```rust
use std::path::PathBuf;

pub fn resolve_config_path(
    explicit: Option<PathBuf>,
    env_config: Option<&str>,
    xdg_config_home: Option<&str>,
    home: &str,
) -> PathBuf {
    if let Some(path) = explicit {
        return path;
    }

    if let Some(path) = env_config {
        return PathBuf::from(path);
    }

    if let Some(xdg) = xdg_config_home {
        return PathBuf::from(xdg).join("mcplease").join("config.yaml");
    }

    PathBuf::from(home)
        .join(".config")
        .join("mcplease")
        .join("config.yaml")
}

pub fn resolve_from_process(explicit: Option<PathBuf>) -> PathBuf {
    let env_config = std::env::var("MCPLEASE_CONFIG").ok();
    let xdg_config_home = std::env::var("XDG_CONFIG_HOME").ok();
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());

    resolve_config_path(
        explicit,
        env_config.as_deref(),
        xdg_config_home.as_deref(),
        &home,
    )
}
```

- [ ] **Step 4: Verify tests pass**

Run:

```bash
cargo test --test config_path_test
```

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/config_path.rs tests/config_path_test.rs
git commit -m "feat: resolve xdg config path"
```

## Task 3: Config Parsing, Validation, and Header Secrets

**Files:**
- Create: `src/secrets.rs`
- Create: `src/config.rs`
- Create: `tests/config_test.rs`

- [ ] **Step 1: Write failing config tests**

Write `tests/config_test.rs`:

```rust
use std::collections::BTreeMap;

use mcplease::config::{load_config_from_str, HttpUpstreamConfig, Transport};

#[test]
fn valid_config_loads_and_expands_header_env() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams:
  github:
    transport: http
    url: http://127.0.0.1:3101/mcp
    headers:
      Authorization: "Bearer ${TOKEN}"
"#;

    let mut env = BTreeMap::new();
    env.insert("TOKEN".to_string(), "secret-token".to_string());

    let config = load_config_from_str(yaml, |name| env.get(name).cloned()).unwrap();

    assert_eq!(config.version, 1);
    assert_eq!(config.server.listen.to_string(), "127.0.0.1:7331");
    let github = config.upstreams.get("github").unwrap();
    assert_eq!(github.transport, Transport::Http);
    assert_eq!(github.url.as_str(), "http://127.0.0.1:3101/mcp");
    assert_eq!(
        github.headers.get("Authorization").unwrap(),
        "Bearer secret-token"
    );
}

#[test]
fn invalid_namespace_is_rejected() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams:
  "Bad Name":
    transport: http
    url: http://127.0.0.1:3101/mcp
"#;

    let err = load_config_from_str(yaml, |_| None).unwrap_err().to_string();

    assert!(err.contains("invalid upstream namespace"));
}

#[test]
fn missing_header_env_is_rejected() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams:
  github:
    transport: http
    url: http://127.0.0.1:3101/mcp
    headers:
      Authorization: "Bearer ${TOKEN}"
"#;

    let err = load_config_from_str(yaml, |_| None).unwrap_err().to_string();

    assert!(err.contains("missing environment variable TOKEN"));
}

#[test]
fn unknown_transport_is_rejected() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams:
  github:
    transport: stdio
    url: http://127.0.0.1:3101/mcp
"#;

    let err = load_config_from_str(yaml, |_| None).unwrap_err().to_string();

    assert!(err.contains("unknown variant"));
}
```

- [ ] **Step 2: Run tests and verify failure**

Run:

```bash
cargo test --test config_test
```

Expected: FAIL because config parsing does not exist.

- [ ] **Step 3: Implement secret expansion**

Write `src/secrets.rs`:

```rust
use regex::Regex;

use crate::error::{McpleaseError, Result};

pub fn expand_env_refs<F>(value: &str, context: &str, lookup: F) -> Result<String>
where
    F: Fn(&str) -> Option<String>,
{
    let pattern = Regex::new(r"\$\{([A-Z0-9_]+)\}").expect("valid env regex");
    let mut output = String::with_capacity(value.len());
    let mut last = 0;

    for captures in pattern.captures_iter(value) {
        let whole = captures.get(0).expect("whole match exists");
        let name = captures.get(1).expect("env name exists").as_str();
        output.push_str(&value[last..whole.start()]);
        let replacement = lookup(name).ok_or_else(|| McpleaseError::MissingEnv {
            name: name.to_string(),
            context: context.to_string(),
        })?;
        output.push_str(&replacement);
        last = whole.end();
    }

    output.push_str(&value[last..]);
    Ok(output)
}
```

- [ ] **Step 4: Implement config structs and validation**

Write `src/config.rs`:

```rust
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    path::Path,
};

use regex::Regex;
use serde::Deserialize;
use url::Url;

use crate::{
    error::{McpleaseError, Result},
    secrets::expand_env_refs,
};

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub version: u32,
    pub server: ServerConfig,
    pub upstreams: BTreeMap<String, HttpUpstreamConfig>,
}

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub listen: SocketAddr,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    Http,
}

#[derive(Debug, Clone)]
pub struct HttpUpstreamConfig {
    pub transport: Transport,
    pub url: Url,
    pub headers: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct RawAppConfig {
    version: u32,
    server: RawServerConfig,
    upstreams: BTreeMap<String, RawHttpUpstreamConfig>,
}

#[derive(Debug, Deserialize)]
struct RawServerConfig {
    listen: SocketAddr,
}

#[derive(Debug, Deserialize)]
struct RawHttpUpstreamConfig {
    transport: Transport,
    url: Url,
    #[serde(default)]
    headers: BTreeMap<String, String>,
}

pub fn load_config(path: &Path) -> Result<AppConfig> {
    let raw = std::fs::read_to_string(path).map_err(|source| McpleaseError::ConfigRead {
        path: path.to_path_buf(),
        source,
    })?;

    load_config_from_str(&raw, |name| std::env::var(name).ok()).map_err(|error| match error {
        McpleaseError::ConfigParse { source, .. } => McpleaseError::ConfigParse {
            path: path.to_path_buf(),
            source,
        },
        other => other,
    })
}

pub fn load_config_from_str<F>(yaml: &str, env_lookup: F) -> Result<AppConfig>
where
    F: Fn(&str) -> Option<String> + Copy,
{
    let raw: RawAppConfig = serde_yaml::from_str(yaml).map_err(|source| McpleaseError::ConfigParse {
        path: "<inline>".into(),
        source,
    })?;

    if raw.version != 1 {
        return Err(McpleaseError::InvalidConfig(format!(
            "unsupported config version {}; expected 1",
            raw.version
        )));
    }

    let namespace_pattern = Regex::new(r"^[a-z][a-z0-9_-]*$").expect("valid namespace regex");
    let mut upstreams = BTreeMap::new();

    for (namespace, upstream) in raw.upstreams {
        if !namespace_pattern.is_match(&namespace) {
            return Err(McpleaseError::InvalidConfig(format!(
                "invalid upstream namespace {namespace}; expected ^[a-z][a-z0-9_-]*$"
            )));
        }

        let mut headers = BTreeMap::new();
        for (name, value) in upstream.headers {
            let context = format!("upstreams.{namespace}.headers.{name}");
            let expanded = expand_env_refs(&value, &context, env_lookup)?;
            headers.insert(name, expanded);
        }

        upstreams.insert(
            namespace,
            HttpUpstreamConfig {
                transport: upstream.transport,
                url: upstream.url,
                headers,
            },
        );
    }

    Ok(AppConfig {
        version: raw.version,
        server: ServerConfig {
            listen: raw.server.listen,
        },
        upstreams,
    })
}
```

- [ ] **Step 5: Verify tests pass**

Run:

```bash
cargo test --test config_test
```

Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add src/secrets.rs src/config.rs tests/config_test.rs
git commit -m "feat: load and validate config"
```

## Task 4: Minimal MCP Protocol Types

**Files:**
- Create: `src/mcp.rs`

- [ ] **Step 1: Add MCP JSON-RPC and tool structs**

Write `src/mcp.rs`:

```rust
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PROTOCOL_VERSION: &str = "2025-06-18";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum JsonRpcId {
    String(String),
    Number(i64),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<JsonRpcId>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: JsonRpcId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Tool {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolsListResult {
    pub tools: Vec<Tool>,
}

pub fn success(id: JsonRpcId, result: Value) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id,
        result: Some(result),
        error: None,
    }
}

pub fn error(id: JsonRpcId, code: i64, message: impl Into<String>) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id,
        result: None,
        error: Some(JsonRpcError {
            code,
            message: message.into(),
        }),
    }
}
```

- [ ] **Step 2: Verify the crate still builds**

Run:

```bash
cargo test
```

Expected: PASS.

- [ ] **Step 3: Commit**

```bash
git add src/mcp.rs
git commit -m "feat: add minimal mcp protocol types"
```

## Task 5: Tool Catalog and Namespacing

**Files:**
- Create: `src/catalog.rs`
- Create: `tests/catalog_router_test.rs`

- [ ] **Step 1: Write failing catalog tests**

Write the first part of `tests/catalog_router_test.rs`:

```rust
use serde_json::json;

use mcplease::{catalog::ToolCatalog, mcp::Tool};

fn tool(name: &str) -> Tool {
    Tool {
        name: name.to_string(),
        description: Some(format!("{name} description")),
        input_schema: json!({"type": "object"}),
    }
}

#[test]
fn catalog_namespaces_tools_and_preserves_original_name() {
    let mut catalog = ToolCatalog::default();
    catalog.add_upstream_tools("github", vec![tool("search")]).unwrap();

    let tools = catalog.list_tools();
    assert_eq!(tools[0].name, "github.search");
    assert_eq!(tools[0].description.as_deref(), Some("search description"));

    let mapping = catalog.resolve("github.search").unwrap();
    assert_eq!(mapping.namespace, "github");
    assert_eq!(mapping.original_name, "search");
}

#[test]
fn resolving_unknown_tool_fails() {
    let catalog = ToolCatalog::default();

    let err = catalog.resolve("github.search").unwrap_err().to_string();

    assert!(err.contains("unknown tool"));
}
```

- [ ] **Step 2: Run tests and verify failure**

Run:

```bash
cargo test --test catalog_router_test
```

Expected: FAIL because `ToolCatalog` is not implemented.

- [ ] **Step 3: Implement catalog**

Write `src/catalog.rs`:

```rust
use std::collections::BTreeMap;

use crate::{
    error::{McpleaseError, Result},
    mcp::Tool,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolMapping {
    pub namespace: String,
    pub original_name: String,
}

#[derive(Debug, Default, Clone)]
pub struct ToolCatalog {
    exposed: BTreeMap<String, Tool>,
    mappings: BTreeMap<String, ToolMapping>,
}

impl ToolCatalog {
    pub fn add_upstream_tools(&mut self, namespace: &str, tools: Vec<Tool>) -> Result<()> {
        for mut tool in tools {
            let original_name = tool.name.clone();
            let exposed_name = format!("{namespace}.{original_name}");
            tool.name = exposed_name.clone();

            self.exposed.insert(exposed_name.clone(), tool);
            self.mappings.insert(
                exposed_name,
                ToolMapping {
                    namespace: namespace.to_string(),
                    original_name,
                },
            );
        }

        Ok(())
    }

    pub fn list_tools(&self) -> Vec<Tool> {
        self.exposed.values().cloned().collect()
    }

    pub fn resolve(&self, exposed_name: &str) -> Result<ToolMapping> {
        self.mappings
            .get(exposed_name)
            .cloned()
            .ok_or_else(|| McpleaseError::UnknownTool(exposed_name.to_string()))
    }
}
```

- [ ] **Step 4: Verify catalog tests pass**

Run:

```bash
cargo test --test catalog_router_test
```

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/catalog.rs tests/catalog_router_test.rs
git commit -m "feat: add namespaced tool catalog"
```

## Task 6: Upstream Trait and Router

**Files:**
- Create: `src/upstream/mod.rs`
- Create: `src/router.rs`
- Modify: `tests/catalog_router_test.rs`

- [ ] **Step 1: Extend tests with routing behavior**

Append to `tests/catalog_router_test.rs`:

```rust
use std::{collections::BTreeMap, sync::Arc};

use async_trait::async_trait;
use mcplease::{
    error::Result,
    router::ToolRouter,
    upstream::{BoxedUpstream, UpstreamTransport},
};
use serde_json::Value;
use tokio::sync::Mutex;

#[derive(Default)]
struct FakeUpstream {
    calls: Mutex<Vec<(String, Value)>>,
}

#[async_trait]
impl UpstreamTransport for FakeUpstream {
    async fn initialize(&self) -> Result<()> {
        Ok(())
    }

    async fn list_tools(&self) -> Result<Vec<Tool>> {
        Ok(vec![tool("search")])
    }

    async fn call_tool(&self, original_name: &str, arguments: Value) -> Result<Value> {
        self.calls
            .lock()
            .await
            .push((original_name.to_string(), arguments));
        Ok(json!({"content": [{"type": "text", "text": "ok"}]}))
    }
}

#[tokio::test]
async fn router_calls_original_tool_name_on_matching_upstream() {
    let fake = Arc::new(FakeUpstream::default());
    let mut upstreams: BTreeMap<String, BoxedUpstream> = BTreeMap::new();
    upstreams.insert("github".to_string(), fake.clone());

    let mut catalog = ToolCatalog::default();
    catalog.add_upstream_tools("github", vec![tool("search")]).unwrap();

    let router = ToolRouter::new(catalog, upstreams);
    let result = router
        .call("github.search", json!({"query": "rust"}))
        .await
        .unwrap();

    assert_eq!(result["content"][0]["text"], "ok");
    let calls = fake.calls.lock().await;
    assert_eq!(calls[0].0, "search");
    assert_eq!(calls[0].1, json!({"query": "rust"}));
}

#[tokio::test]
async fn router_rejects_tool_without_namespace_separator() {
    let router = ToolRouter::new(ToolCatalog::default(), BTreeMap::new());

    let err = router.call("search", json!({})).await.unwrap_err().to_string();

    assert!(err.contains("invalid tool name"));
}

#[tokio::test]
async fn router_rejects_unknown_namespace() {
    let mut catalog = ToolCatalog::default();
    catalog.add_upstream_tools("github", vec![tool("search")]).unwrap();
    let router = ToolRouter::new(catalog, BTreeMap::new());

    let err = router
        .call("github.search", json!({}))
        .await
        .unwrap_err()
        .to_string();

    assert!(err.contains("unknown namespace"));
}
```

- [ ] **Step 2: Run tests and verify failure**

Run:

```bash
cargo test --test catalog_router_test
```

Expected: FAIL because `upstream` and `router` are not implemented.

- [ ] **Step 3: Implement upstream trait**

Write `src/upstream/mod.rs`:

```rust
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;

use crate::{
    error::Result,
    mcp::Tool,
};

pub type BoxedUpstream = Arc<dyn UpstreamTransport>;

#[async_trait]
pub trait UpstreamTransport: Send + Sync {
    async fn initialize(&self) -> Result<()>;
    async fn list_tools(&self) -> Result<Vec<Tool>>;
    async fn call_tool(&self, original_name: &str, arguments: Value) -> Result<Value>;
}
```

- [ ] **Step 4: Implement router**

Write `src/router.rs`:

```rust
use std::collections::BTreeMap;

use serde_json::Value;

use crate::{
    catalog::ToolCatalog,
    error::{McpleaseError, Result},
    upstream::BoxedUpstream,
};

#[derive(Clone)]
pub struct ToolRouter {
    catalog: ToolCatalog,
    upstreams: BTreeMap<String, BoxedUpstream>,
}

impl ToolRouter {
    pub fn new(catalog: ToolCatalog, upstreams: BTreeMap<String, BoxedUpstream>) -> Self {
        Self { catalog, upstreams }
    }

    pub fn catalog(&self) -> &ToolCatalog {
        &self.catalog
    }

    pub async fn call(&self, exposed_name: &str, arguments: Value) -> Result<Value> {
        let (namespace, _) = exposed_name
            .split_once('.')
            .ok_or_else(|| McpleaseError::InvalidToolName(exposed_name.to_string()))?;

        let mapping = self.catalog.resolve(exposed_name)?;
        let upstream = self
            .upstreams
            .get(namespace)
            .ok_or_else(|| McpleaseError::UnknownNamespace(namespace.to_string()))?;

        upstream.call_tool(&mapping.original_name, arguments).await
    }
}
```

- [ ] **Step 5: Verify router tests pass**

Run:

```bash
cargo test --test catalog_router_test
```

Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add src/upstream/mod.rs src/router.rs tests/catalog_router_test.rs
git commit -m "feat: route namespaced tool calls"
```

## Task 7: HTTP Upstream MCP Client

**Files:**
- Create: `src/upstream/http.rs`
- Modify: `src/upstream/mod.rs`
- Create: `tests/http_upstream_test.rs`

- [ ] **Step 1: Write failing HTTP upstream tests**

Write `tests/http_upstream_test.rs`:

```rust
use std::collections::BTreeMap;

use mcplease::upstream::{http::HttpUpstream, UpstreamTransport};
use serde_json::json;
use wiremock::{
    matchers::{header, method, path},
    Mock, MockServer, ResponseTemplate,
};

#[tokio::test]
async fn http_upstream_sends_headers_and_lists_tools() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(header("authorization", "Bearer secret"))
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
    let upstream = HttpUpstream::new("github", format!("{}/mcp", server.uri()).parse().unwrap(), headers);

    let tools = upstream.list_tools().await.unwrap();

    assert_eq!(tools[0].name, "search");
}

#[tokio::test]
async fn http_upstream_calls_tool_with_original_name() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {"content": [{"type": "text", "text": "ok"}]}
        })))
        .mount(&server)
        .await;

    let upstream = HttpUpstream::new("github", format!("{}/mcp", server.uri()).parse().unwrap(), BTreeMap::new());
    let result = upstream.call_tool("search", json!({"query": "rust"})).await.unwrap();

    assert_eq!(result["content"][0]["text"], "ok");
}
```

- [ ] **Step 2: Run tests and verify failure**

Run:

```bash
cargo test --test http_upstream_test
```

Expected: FAIL because `HttpUpstream` is not implemented.

- [ ] **Step 3: Implement HTTP upstream client**

Modify `src/upstream/mod.rs` to expose the HTTP transport:

```rust
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;

use crate::{
    error::Result,
    mcp::Tool,
};

pub mod http;

pub type BoxedUpstream = Arc<dyn UpstreamTransport>;

#[async_trait]
pub trait UpstreamTransport: Send + Sync {
    async fn initialize(&self) -> Result<()>;
    async fn list_tools(&self) -> Result<Vec<Tool>>;
    async fn call_tool(&self, original_name: &str, arguments: Value) -> Result<Value>;
}
```

Write `src/upstream/http.rs`:

```rust
use std::collections::BTreeMap;

use async_trait::async_trait;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, CONTENT_TYPE};
use serde_json::{json, Value};
use url::Url;

use crate::{
    error::{McpleaseError, Result},
    mcp::{JsonRpcResponse, ToolsListResult, PROTOCOL_VERSION},
    upstream::UpstreamTransport,
};

pub struct HttpUpstream {
    namespace: String,
    url: Url,
    headers: HeaderMap,
    client: reqwest::Client,
}

impl HttpUpstream {
    pub fn new(namespace: impl Into<String>, url: Url, headers: BTreeMap<String, String>) -> Self {
        let mut header_map = HeaderMap::new();
        for (name, value) in headers {
            if let (Ok(name), Ok(value)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(&value),
            ) {
                header_map.insert(name, value);
            }
        }

        Self {
            namespace: namespace.into(),
            url,
            headers: header_map,
            client: reqwest::Client::new(),
        }
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value> {
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params
        });

        let response = self
            .client
            .post(self.url.clone())
            .headers(self.headers.clone())
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json, text/event-stream")
            .header("MCP-Protocol-Version", PROTOCOL_VERSION)
            .json(&body)
            .send()
            .await
            .map_err(|source| McpleaseError::UpstreamHttp {
                namespace: self.namespace.clone(),
                source,
            })?
            .error_for_status()
            .map_err(|source| McpleaseError::UpstreamHttp {
                namespace: self.namespace.clone(),
                source,
            })?;

        let rpc: JsonRpcResponse =
            response
                .json()
                .await
                .map_err(|source| McpleaseError::UpstreamHttp {
                    namespace: self.namespace.clone(),
                    source,
                })?;

        if let Some(error) = rpc.error {
            return Err(McpleaseError::UpstreamJsonRpc {
                namespace: self.namespace.clone(),
                message: error.message,
            });
        }

        Ok(rpc.result.unwrap_or(Value::Null))
    }
}

#[async_trait]
impl UpstreamTransport for HttpUpstream {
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
        Ok(())
    }

    async fn list_tools(&self) -> Result<Vec<crate::mcp::Tool>> {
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

- [ ] **Step 4: Verify tests pass**

Run:

```bash
cargo test --test http_upstream_test
```

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/upstream/http.rs tests/http_upstream_test.rs
git commit -m "feat: add http upstream mcp client"
```

## Task 8: Startup Discovery

**Files:**
- Create: `src/registry.rs`
- Modify: `src/lib.rs`
- Create: `tests/registry_test.rs`

- [ ] **Step 1: Write failing registry partial-failure test**

Write `tests/registry_test.rs`:

```rust
use std::{collections::BTreeMap, sync::Arc};

use async_trait::async_trait;
use mcplease::{
    config::{AppConfig, HttpUpstreamConfig, ServerConfig, Transport},
    error::{McpleaseError, Result},
    mcp::Tool,
    registry::{discover_with_factory, Discovery},
    upstream::{BoxedUpstream, UpstreamTransport},
};
use serde_json::{json, Value};
use url::Url;

struct FakeUpstream {
    fail_initialize: bool,
    fail_list: bool,
}

#[async_trait]
impl UpstreamTransport for FakeUpstream {
    async fn initialize(&self) -> Result<()> {
        if self.fail_initialize {
            return Err(McpleaseError::InvalidConfig("init failed".to_string()));
        }
        Ok(())
    }

    async fn list_tools(&self) -> Result<Vec<Tool>> {
        if self.fail_list {
            return Err(McpleaseError::InvalidConfig("list failed".to_string()));
        }
        Ok(vec![Tool {
            name: "search".to_string(),
            description: None,
            input_schema: json!({"type": "object"}),
        }])
    }

    async fn call_tool(&self, _original_name: &str, _arguments: Value) -> Result<Value> {
        Ok(json!({}))
    }
}

#[tokio::test]
async fn discovery_omits_failed_upstreams_but_keeps_healthy_ones() {
    let config = AppConfig {
        version: 1,
        server: ServerConfig {
            listen: "127.0.0.1:7331".parse().unwrap(),
        },
        upstreams: BTreeMap::from([
            ("github".to_string(), upstream_config("http://127.0.0.1:1/mcp")),
            ("linear".to_string(), upstream_config("http://127.0.0.1:2/mcp")),
        ]),
    };

    let discovery = discover_with_factory(&config, |namespace, _config| {
        let upstream: BoxedUpstream = Arc::new(FakeUpstream {
            fail_initialize: namespace == "linear",
            fail_list: false,
        });
        upstream
    })
    .await;

    assert_eq!(discovery.catalog.list_tools()[0].name, "github.search");
    assert!(discovery.upstreams.contains_key("github"));
    assert!(!discovery.upstreams.contains_key("linear"));
    assert_eq!(discovery.unhealthy, vec!["linear".to_string()]);
}

fn upstream_config(url: &str) -> HttpUpstreamConfig {
    HttpUpstreamConfig {
        transport: Transport::Http,
        url: Url::parse(url).unwrap(),
        headers: BTreeMap::new(),
    }
}
```

- [ ] **Step 2: Run tests and verify failure**

Run:

```bash
cargo test --test registry_test
```

Expected: FAIL because `registry` does not exist.

- [ ] **Step 3: Implement registry discovery**

Write `src/registry.rs`:

```rust
use std::{collections::BTreeMap, sync::Arc};

use tracing::{info, warn};

use crate::{
    catalog::ToolCatalog,
    config::{AppConfig, HttpUpstreamConfig},
    upstream::{http::HttpUpstream, BoxedUpstream},
};

pub struct Discovery {
    pub catalog: ToolCatalog,
    pub upstreams: BTreeMap<String, BoxedUpstream>,
    pub unhealthy: Vec<String>,
}

pub async fn discover(config: &AppConfig) -> Discovery {
    discover_with_factory(config, |namespace, upstream| {
        Arc::new(HttpUpstream::new(
            namespace.to_string(),
            upstream.url.clone(),
            upstream.headers.clone(),
        ))
    })
    .await
}

pub async fn discover_with_factory<F>(config: &AppConfig, factory: F) -> Discovery
where
    F: Fn(&str, &HttpUpstreamConfig) -> BoxedUpstream,
{
    let mut catalog = ToolCatalog::default();
    let mut upstreams = BTreeMap::new();
    let mut unhealthy = Vec::new();

    for (namespace, upstream_config) in &config.upstreams {
        let upstream = factory(namespace, upstream_config);

        if let Err(error) = upstream.initialize().await {
            warn!(%namespace, error = %error, "upstream initialize failed");
            unhealthy.push(namespace.clone());
            continue;
        }

        match upstream.list_tools().await {
            Ok(tools) => {
                let tool_count = tools.len();
                if let Err(error) = catalog.add_upstream_tools(namespace, tools) {
                    warn!(%namespace, error = %error, "failed to add upstream tools");
                    unhealthy.push(namespace.clone());
                    continue;
                }
                info!(%namespace, tool_count, "upstream tools discovered");
                upstreams.insert(namespace.clone(), upstream);
            }
            Err(error) => {
                warn!(%namespace, error = %error, "upstream tools/list failed");
                unhealthy.push(namespace.clone());
            }
        }
    }

    Discovery {
        catalog,
        upstreams,
        unhealthy,
    }
}
```

Modify `src/lib.rs`:

```rust
pub mod catalog;
pub mod config;
pub mod config_path;
pub mod error;
pub mod mcp;
pub mod registry;
pub mod router;
pub mod secrets;
pub mod server;
pub mod upstream;
```

- [ ] **Step 4: Verify registry tests pass**

Run:

```bash
cargo test --test registry_test
```

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/registry.rs src/lib.rs tests/registry_test.rs
git commit -m "feat: discover healthy upstream tools"
```

## Task 9: External MCP HTTP Server

**Files:**
- Create: `src/server.rs`
- Create: `tests/server_test.rs`

- [ ] **Step 1: Write failing server handler tests**

Write `tests/server_test.rs`:

```rust
use std::collections::BTreeMap;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use mcplease::{
    catalog::ToolCatalog,
    mcp::Tool,
    router::ToolRouter,
    server::app,
};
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
    catalog.add_upstream_tools("github", vec![tool("search")]).unwrap();
    let router = ToolRouter::new(catalog, BTreeMap::new());

    let response = app(router)
        .oneshot(rpc("tools/list", json!({})))
        .await
        .unwrap();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(value["result"]["tools"][0]["name"], "github.search");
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
```

Add dev dependency to `Cargo.toml`:

```toml
tower = { version = "0.5", features = ["util"] }
```

- [ ] **Step 2: Run tests and verify failure**

Run:

```bash
cargo test --test server_test
```

Expected: FAIL because `server::app` is not implemented.

- [ ] **Step 3: Implement MCP HTTP handlers**

Write `src/server.rs`:

```rust
use axum::{extract::State, routing::post, Json, Router};
use serde_json::{json, Value};

use crate::{
    mcp::{error, success, JsonRpcId, JsonRpcRequest, PROTOCOL_VERSION},
    router::ToolRouter,
};

#[derive(Clone)]
struct AppState {
    router: ToolRouter,
}

pub fn app(router: ToolRouter) -> Router {
    Router::new()
        .route("/mcp", post(handle_mcp))
        .with_state(AppState { router })
}

async fn handle_mcp(
    State(state): State<AppState>,
    Json(request): Json<JsonRpcRequest>,
) -> Json<crate::mcp::JsonRpcResponse> {
    let id = request.id.unwrap_or(JsonRpcId::Number(0));

    match request.method.as_str() {
        "initialize" => Json(success(
            id,
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {
                    "tools": {}
                },
                "serverInfo": {
                    "name": "mcplease",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }),
        )),
        "tools/list" => Json(success(
            id,
            json!({
                "tools": state.router.catalog().list_tools()
            }),
        )),
        "tools/call" => {
            let name = request.params.get("name").and_then(Value::as_str);
            let arguments = request
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));

            let Some(name) = name else {
                return Json(error(id, -32602, "tools/call requires params.name"));
            };

            match state.router.call(name, arguments).await {
                Ok(result) => Json(success(id, result)),
                Err(err) => Json(error(id, -32000, err.to_string())),
            }
        }
        other => Json(error(id, -32601, format!("method not found: {other}"))),
    }
}
```

- [ ] **Step 4: Verify server tests pass**

Run:

```bash
cargo test --test server_test
```

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml src/server.rs tests/server_test.rs
git commit -m "feat: expose mcp http endpoint"
```

## Task 10: Binary Startup Wiring

**Files:**
- Modify: `src/main.rs`

- [ ] **Step 1: Implement CLI, logging, config load, discovery, and bind**

Replace `src/main.rs`:

```rust
use std::path::PathBuf;

use axum::serve;
use clap::Parser;
use mcplease::{
    config::load_config,
    config_path::resolve_from_process,
    registry::discover,
    router::ToolRouter,
    server::app,
};
use tokio::net::TcpListener;
use tracing::info;
use tracing_subscriber::{fmt, EnvFilter};

#[derive(Debug, Parser)]
#[command(name = "mcplease", version, about = "Local MCP aggregator daemon")]
struct Args {
    #[arg(long)]
    config: Option<PathBuf>,

    #[arg(long, default_value_t = false)]
    json_logs: bool,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    init_logging(args.json_logs);

    let config_path = resolve_from_process(args.config);
    info!(path = %config_path.display(), "loading config");
    let config = load_config(&config_path)?;

    let discovery = discover(&config).await;
    let router = ToolRouter::new(discovery.catalog, discovery.upstreams);
    let listener = TcpListener::bind(config.server.listen).await?;
    info!(listen = %config.server.listen, "mcplease listening");

    serve(listener, app(router)).await?;
    Ok(())
}

fn init_logging(json_logs: bool) {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    if json_logs {
        fmt().json().with_env_filter(filter).init();
    } else {
        fmt().with_env_filter(filter).init();
    }
}
```

Add `anyhow` to `Cargo.toml` dependencies:

```toml
anyhow = "1"
```

- [ ] **Step 2: Verify binary help works**

Run:

```bash
cargo run -- --help
```

Expected: output includes `Local MCP aggregator daemon` and `--config`.

- [ ] **Step 3: Verify all tests pass**

Run:

```bash
cargo test
```

Expected: PASS.

- [ ] **Step 4: Commit**

```bash
git add Cargo.toml src/main.rs
git commit -m "feat: wire daemon startup"
```

## Task 11: End-to-End HTTP Integration Test

**Files:**
- Create: `tests/http_integration_test.rs`

- [ ] **Step 1: Write integration test for fake upstream through mcplease app**

Write `tests/http_integration_test.rs`:

```rust
use std::collections::BTreeMap;

use axum::{
    body::Body,
    http::Request,
};
use mcplease::{
    config::{AppConfig, HttpUpstreamConfig, ServerConfig, Transport},
    registry::discover,
    router::ToolRouter,
    server::app,
};
use serde_json::{json, Value};
use tower::ServiceExt;
use url::Url;
use wiremock::{matchers::{body_partial_json, method}, Mock, MockServer, ResponseTemplate};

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
        upstreams: BTreeMap::from([(
            "github".to_string(),
            HttpUpstreamConfig {
                transport: Transport::Http,
                url: Url::parse(&upstream.uri()).unwrap(),
                headers: BTreeMap::new(),
            },
        )]),
    };

    let discovery = discover(&config).await;
    let router = ToolRouter::new(discovery.catalog, discovery.upstreams);
    let response = app(router)
        .oneshot(rpc("tools/list", json!({})))
        .await
        .unwrap();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(value["result"]["tools"][0]["name"], "github.search");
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
```

- [ ] **Step 2: Run integration test**

Run:

```bash
cargo test --test http_integration_test
```

Expected: PASS.

- [ ] **Step 3: Run full verification**

Run:

```bash
cargo fmt -- --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Expected: all commands PASS.

- [ ] **Step 4: Commit**

```bash
git add tests/http_integration_test.rs
git commit -m "test: cover http mcp aggregation flow"
```

## Task 12: README Smoke Usage

**Files:**
- Create: `README.md`

- [ ] **Step 1: Add minimal user-facing README**

Write `README.md`:

```markdown
# mcplease

`mcplease` is a local MCP aggregator daemon. Configure your MCP clients once to talk to `mcplease`, then configure downstream MCP servers in one XDG config file.

## MVP Status

The MVP supports:

- local MCP HTTP endpoint;
- HTTP upstream MCP servers;
- `initialize`, `tools/list`, and `tools/call`;
- namespaced tools such as `github.search_repositories`;
- per-upstream headers with `${ENV_VAR}` expansion.

## Config Path

Config path priority:

1. `--config`
2. `MCPLEASE_CONFIG`
3. `$XDG_CONFIG_HOME/mcplease/config.yaml`
4. `~/.config/mcplease/config.yaml`

## Example Config

```yaml
version: 1

server:
  listen: 127.0.0.1:7331

upstreams:
  github:
    transport: http
    url: http://127.0.0.1:3101/mcp
    headers:
      Authorization: "Bearer ${GITHUB_MCP_TOKEN}"
```

## Run

```bash
cargo run -- --config ./config.yaml
```
```

- [ ] **Step 2: Verify README and code**

Run:

```bash
cargo fmt -- --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Expected: all commands PASS.

- [ ] **Step 3: Commit**

```bash
git add README.md
git commit -m "docs: add mvp usage"
```

## Final Verification

- [ ] **Step 1: Confirm working tree state**

Run:

```bash
git status --short
```

Expected: no uncommitted implementation changes.

- [ ] **Step 2: Run final verification**

Run:

```bash
cargo fmt -- --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Expected: all commands PASS.

- [ ] **Step 3: Manual smoke test**

Create `/tmp/mcplease-config.yaml`:

```yaml
version: 1
server:
  listen: 127.0.0.1:7331
upstreams: {}
```

Run:

```bash
cargo run -- --config /tmp/mcplease-config.yaml
```

Expected: process starts and logs that it is listening on `127.0.0.1:7331`.

Stop the process with `Ctrl-C`.

## Self-Review Notes

- Spec coverage: project scaffold, XDG config path, YAML config v1, header env expansion, secret-safe logging requirement, MCP initialize, startup `tools/list`, namespaced catalog, `tools/call` routing, partial upstream failure, and integration testing are each covered by tasks.
- MVP boundaries: CLI config management, web UI, imports, stdio/SSE transports, resources/prompts, hot reload, auth, and Homebrew formula are not implemented.
- Type consistency: `ToolCatalog`, `ToolRouter`, `UpstreamTransport`, `HttpUpstream`, `AppConfig`, and MCP structs are introduced before use in later tasks.
