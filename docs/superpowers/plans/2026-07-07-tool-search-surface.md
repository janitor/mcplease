# Tool Search Surface Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add an optional MCP tool-search surface that exposes a small gateway toolset instead of every upstream tool, while keeping the search backend internal and non-configurable.

**Architecture:** Add a config-level `tool_surface.mode` switch with `static` as the default and `search` as the opt-in mode. Implement a `ToolSearchIndex` abstraction backed first by SQLite FTS5/BM25 over the discovered live catalog, then expose three gateway tools: `mcplease_search_tools`, `mcplease_describe_tools`, and `mcplease_call_tool`. Static mode preserves today's behavior exactly; search mode routes all real tool calls through the gateway and rebuilds the FTS index on startup and hot reload.

**Tech Stack:** Rust 2021, Axum, `rusqlite` SQLite FTS5, `serde_json`, existing `ToolCatalog`, `ToolRouter`, reload manager, and MCP protocol types.

---

## File Structure

- Modify `src/config.rs`: parse `tool_surface.mode` as `static` or `search`, defaulting to `static`.
- Modify `src/lib.rs`: export new `tool_search` and `tool_surface` modules.
- Create `src/tool_search.rs`: define `ToolSearchIndex`, search document/result structs, SQLite FTS5 implementation, and catalog rebuild helpers.
- Create `src/tool_surface.rs`: define `ToolSurface`, gateway tool definitions, argument parsing, and gateway call helpers.
- Modify `src/catalog.rs`: expose catalog search/describe documents without making internal maps mutable.
- Modify `src/storage.rs`: add the `tool_search_fts` FTS5 virtual table migration.
- Modify `src/server.rs`: accept a `ToolSurface`, filter `tools/list` through it, and intercept gateway `tools/call`.
- Modify `src/main.rs`: construct the search surface from config, rebuild the search index after initial discovery, and pass it into `server::app` and `UpstreamManager`.
- Modify `src/reload/manager.rs`: rebuild the search index after catalog-changing reloads before sending `notifications/tools/list_changed`.
- Modify `README.md`: document `tool_surface.mode: search` and the three gateway tools.
- Add or modify tests:
  - `tests/config_test.rs`
  - `tests/storage_test.rs`
  - `tests/tool_search_test.rs`
  - `tests/tool_surface_test.rs`
  - `tests/server_test.rs`
  - `tests/reload_manager_test.rs`

---

### Task 1: Config Surface Mode

**Files:**
- Modify: `src/config.rs`
- Modify: `tests/config_test.rs`

- [ ] **Step 1: Write failing config tests**

Append these tests to `tests/config_test.rs`:

```rust
#[test]
fn tool_surface_defaults_to_static() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams: {}
"#;

    let config = load_config_from_str(yaml, |_| None).unwrap();

    assert_eq!(
        config.tool_surface.mode,
        mcplease::config::ToolSurfaceMode::Static
    );
}

#[test]
fn tool_surface_search_mode_can_be_configured() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
tool_surface:
  mode: search
upstreams: {}
"#;

    let config = load_config_from_str(yaml, |_| None).unwrap();

    assert_eq!(
        config.tool_surface.mode,
        mcplease::config::ToolSurfaceMode::Search
    );
}

#[test]
fn unknown_tool_surface_mode_is_rejected() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
tool_surface:
  mode: hybrid
upstreams: {}
"#;

    let err = load_config_from_str(yaml, |_| None)
        .unwrap_err()
        .to_string();

    assert!(err.contains("unknown variant"));
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run:

```bash
cargo test --test config_test tool_surface -q
```

Expected: FAIL because `AppConfig::tool_surface` and `ToolSurfaceMode` do not exist.

- [ ] **Step 3: Implement config types**

In `src/config.rs`, add the public config types near `StatsConfig`:

```rust
#[derive(Debug, Clone, PartialEq)]
pub struct ToolSurfaceConfig {
    pub mode: ToolSurfaceMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolSurfaceMode {
    Static,
    Search,
}
```

Add the field to `AppConfig`:

```rust
pub tool_surface: ToolSurfaceConfig,
```

Add raw parsing structs:

```rust
#[derive(Debug, Default, Deserialize)]
struct RawToolSurfaceConfig {
    #[serde(default)]
    mode: RawToolSurfaceMode,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum RawToolSurfaceMode {
    #[default]
    Static,
    Search,
}
```

Add this field to `RawAppConfig`:

```rust
#[serde(default)]
tool_surface: RawToolSurfaceConfig,
```

Map raw mode in `load_config_from_str` before returning `AppConfig`:

```rust
let tool_surface_mode = match raw.tool_surface.mode {
    RawToolSurfaceMode::Static => ToolSurfaceMode::Static,
    RawToolSurfaceMode::Search => ToolSurfaceMode::Search,
};
```

Add this field to the returned `AppConfig`:

```rust
tool_surface: ToolSurfaceConfig {
    mode: tool_surface_mode,
},
```

- [ ] **Step 4: Run config tests**

Run:

```bash
cargo test --test config_test tool_surface -q
```

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/config.rs tests/config_test.rs
git commit -m "feat: parse tool surface mode"
```

---

### Task 2: SQLite FTS Search Index Abstraction

**Files:**
- Modify: `src/storage.rs`
- Create: `src/tool_search.rs`
- Modify: `src/lib.rs`
- Modify: `src/catalog.rs`
- Create: `tests/tool_search_test.rs`
- Modify: `tests/storage_test.rs`

- [ ] **Step 1: Write failing storage migration test**

Add this assertion to the existing storage migration test in `tests/storage_test.rs`:

```rust
let tool_search_fts_count: i64 = connection
    .query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'tool_search_fts'",
        [],
        |row| row.get(0),
    )
    .unwrap();
assert_eq!(tool_search_fts_count, 1);
```

- [ ] **Step 2: Write failing search index tests**

Create `tests/tool_search_test.rs`:

```rust
use mcplease::{
    mcp::Tool,
    storage::open_database,
    tool_search::{
        rebuild_tool_search_index, SqliteFtsToolSearchIndex, ToolSearchDocument, ToolSearchIndex,
    },
};
use serde_json::json;
use tempfile::NamedTempFile;

fn doc(name: &str, description: &str) -> ToolSearchDocument {
    ToolSearchDocument {
        exposed_name: name.to_string(),
        namespace: name.split_once('_').unwrap().0.to_string(),
        original_name: name.split_once('_').unwrap().1.to_string(),
        title: None,
        description: Some(description.to_string()),
        input_schema: json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Search query text"
                }
            }
        }),
    }
}

#[test]
fn sqlite_fts_index_returns_bm25_ranked_tools() {
    let file = NamedTempFile::new().unwrap();
    let connection = open_database(file.path()).unwrap();
    drop(connection);

    let index = SqliteFtsToolSearchIndex::new(file.path().to_path_buf());
    index
        .rebuild(&[
            doc("github_search_repositories", "Search GitHub repositories by query"),
            doc("slack_send_message", "Send a message to a Slack channel"),
        ])
        .unwrap();

    let hits = index.search("github repository search", 5).unwrap();

    assert_eq!(hits[0].exposed_name, "github_search_repositories");
    assert_eq!(hits[0].namespace, "github");
    assert!(hits[0].score.is_finite());
}

#[test]
fn rebuild_tool_search_index_replaces_old_documents() {
    let file = NamedTempFile::new().unwrap();
    let connection = open_database(file.path()).unwrap();
    drop(connection);

    let index = SqliteFtsToolSearchIndex::new(file.path().to_path_buf());
    rebuild_tool_search_index(
        &index,
        &[doc("github_search_repositories", "Search GitHub repositories")],
    )
    .unwrap();
    rebuild_tool_search_index(&index, &[doc("slack_send_message", "Send Slack messages")])
        .unwrap();

    assert!(index.search("github", 5).unwrap().is_empty());
    assert_eq!(
        index.search("slack", 5).unwrap()[0].exposed_name,
        "slack_send_message"
    );
}
```

- [ ] **Step 3: Run tests to verify they fail**

Run:

```bash
cargo test --test storage_test tool_search_fts -q
cargo test --test tool_search_test -q
```

Expected: FAIL because the FTS table and `tool_search` module do not exist.

- [ ] **Step 4: Add FTS migration**

In `src/storage.rs`, append this statement inside the existing migration `execute_batch` SQL:

```sql

        CREATE VIRTUAL TABLE IF NOT EXISTS tool_search_fts USING fts5(
            exposed_name UNINDEXED,
            namespace,
            original_name,
            title,
            description,
            schema_text,
            tokenize = 'unicode61'
        );
```

- [ ] **Step 5: Implement `src/tool_search.rs`**

Create `src/tool_search.rs`:

```rust
use std::path::PathBuf;

use rusqlite::{params, Connection};
use serde_json::Value;

use crate::{
    error::{McpleaseError, Result},
    storage::open_database,
};

#[derive(Debug, Clone, PartialEq)]
pub struct ToolSearchDocument {
    pub exposed_name: String,
    pub namespace: String,
    pub original_name: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub input_schema: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolSearchHit {
    pub exposed_name: String,
    pub namespace: String,
    pub original_name: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub score: f64,
}

pub trait ToolSearchIndex: Send + Sync {
    fn rebuild(&self, documents: &[ToolSearchDocument]) -> Result<()>;
    fn search(&self, query: &str, limit: usize) -> Result<Vec<ToolSearchHit>>;
}

#[derive(Debug, Clone)]
pub struct SqliteFtsToolSearchIndex {
    path: PathBuf,
}

impl SqliteFtsToolSearchIndex {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn connection(&self) -> Result<Connection> {
        open_database(&self.path)
    }
}

impl ToolSearchIndex for SqliteFtsToolSearchIndex {
    fn rebuild(&self, documents: &[ToolSearchDocument]) -> Result<()> {
        let mut connection = self.connection()?;
        let transaction = connection.transaction().map_err(storage_query_error)?;
        transaction
            .execute("DELETE FROM tool_search_fts", [])
            .map_err(storage_query_error)?;
        for document in documents {
            let schema_text = schema_search_text(&document.input_schema);
            transaction
                .execute(
                    "INSERT INTO tool_search_fts (
                        exposed_name, namespace, original_name, title, description, schema_text
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        document.exposed_name,
                        document.namespace,
                        document.original_name,
                        document.title,
                        document.description,
                        schema_text
                    ],
                )
                .map_err(storage_query_error)?;
        }
        transaction.commit().map_err(storage_query_error)
    }

    fn search(&self, query: &str, limit: usize) -> Result<Vec<ToolSearchHit>> {
        let query = normalize_fts_query(query);
        if query.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }

        let connection = self.connection()?;
        let mut statement = connection
            .prepare(
                "SELECT
                    exposed_name,
                    namespace,
                    original_name,
                    title,
                    description,
                    bm25(tool_search_fts) AS score
                FROM tool_search_fts
                WHERE tool_search_fts MATCH ?1
                ORDER BY score
                LIMIT ?2",
            )
            .map_err(storage_query_error)?;
        let rows = statement
            .query_map(params![query, limit as i64], |row| {
                Ok(ToolSearchHit {
                    exposed_name: row.get(0)?,
                    namespace: row.get(1)?,
                    original_name: row.get(2)?,
                    title: row.get(3)?,
                    description: row.get(4)?,
                    score: row.get(5)?,
                })
            })
            .map_err(storage_query_error)?;

        let mut hits = Vec::new();
        for row in rows {
            hits.push(row.map_err(storage_query_error)?);
        }
        Ok(hits)
    }
}

pub fn rebuild_tool_search_index(
    index: &dyn ToolSearchIndex,
    documents: &[ToolSearchDocument],
) -> Result<()> {
    index.rebuild(documents)
}

fn normalize_fts_query(query: &str) -> String {
    query
        .split(|character: char| !character.is_alphanumeric() && character != '_' && character != '-')
        .filter(|term| !term.is_empty())
        .map(|term| format!("\"{}\"", term.replace('"', "")))
        .collect::<Vec<_>>()
        .join(" OR ")
}

fn schema_search_text(value: &Value) -> String {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => String::new(),
        Value::String(value) => value.clone(),
        Value::Array(values) => values
            .iter()
            .map(schema_search_text)
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
        Value::Object(map) => map
            .iter()
            .flat_map(|(key, value)| [key.clone(), schema_search_text(value)])
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn storage_query_error(source: rusqlite::Error) -> McpleaseError {
    McpleaseError::StorageQuery {
        message: source.to_string(),
    }
}
```

- [ ] **Step 6: Export module**

Add this to `src/lib.rs`:

```rust
pub mod tool_search;
```

- [ ] **Step 7: Add catalog document export**

In `src/catalog.rs`, import `ToolSearchDocument`:

```rust
use crate::tool_search::ToolSearchDocument;
```

Add this method to `impl ToolCatalog`:

```rust
pub fn search_documents(&self) -> Vec<ToolSearchDocument> {
    self.exposed
        .iter()
        .filter_map(|(exposed_name, tool)| {
            let mapping = self.mappings.get(exposed_name)?;
            Some(ToolSearchDocument {
                exposed_name: exposed_name.clone(),
                namespace: mapping.namespace.clone(),
                original_name: mapping.original_name.clone(),
                title: tool.title.clone(),
                description: tool.description.clone(),
                input_schema: tool.input_schema.clone(),
            })
        })
        .collect()
}
```

- [ ] **Step 8: Run tests**

Run:

```bash
cargo test --test storage_test tool_search_fts -q
cargo test --test tool_search_test -q
```

Expected: PASS.

- [ ] **Step 9: Commit**

```bash
git add src/storage.rs src/tool_search.rs src/lib.rs src/catalog.rs tests/storage_test.rs tests/tool_search_test.rs
git commit -m "feat: add SQLite FTS tool search index"
```

---

### Task 3: Gateway Tool Surface Module

**Files:**
- Create: `src/tool_surface.rs`
- Modify: `src/lib.rs`
- Create: `tests/tool_surface_test.rs`

- [ ] **Step 1: Write failing gateway surface tests**

Create `tests/tool_surface_test.rs`:

```rust
use std::sync::Arc;

use mcplease::{
    mcp::Tool,
    tool_search::{ToolSearchDocument, ToolSearchHit, ToolSearchIndex},
    tool_surface::{
        gateway_tools, parse_call_tool_arguments, parse_describe_tools_arguments,
        parse_search_tools_arguments, ToolSurface,
    },
};
use serde_json::json;

#[derive(Default)]
struct EmptyIndex;

impl ToolSearchIndex for EmptyIndex {
    fn rebuild(&self, _documents: &[ToolSearchDocument]) -> mcplease::error::Result<()> {
        Ok(())
    }

    fn search(
        &self,
        _query: &str,
        _limit: usize,
    ) -> mcplease::error::Result<Vec<ToolSearchHit>> {
        Ok(Vec::new())
    }
}

#[test]
fn gateway_tools_are_small_and_stable() {
    let tools = gateway_tools();
    let names: Vec<_> = tools.iter().map(|tool| tool.name.as_str()).collect();

    assert_eq!(
        names,
        vec![
            "mcplease_search_tools",
            "mcplease_describe_tools",
            "mcplease_call_tool"
        ]
    );
    assert!(tools
        .iter()
        .all(|tool| tool.input_schema.get("type").and_then(|value| value.as_str()) == Some("object")));
}

#[test]
fn static_surface_passes_real_tools_through() {
    let tools = vec![Tool::new("github_search")];

    assert_eq!(
        ToolSurface::Static.visible_tools(tools.clone()),
        tools
    );
}

#[test]
fn search_surface_replaces_real_tools_with_gateway_tools() {
    let surface = ToolSurface::Search {
        index: Arc::new(EmptyIndex),
    };

    let visible = surface.visible_tools(vec![Tool::new("github_search")]);

    assert_eq!(visible.len(), 3);
    assert_eq!(visible[0].name, "mcplease_search_tools");
}

#[test]
fn gateway_argument_parsers_accept_valid_arguments() {
    let search = parse_search_tools_arguments(&json!({
        "query": "find github repositories",
        "limit": 3
    }))
    .unwrap();
    assert_eq!(search.query, "find github repositories");
    assert_eq!(search.limit, 3);

    let describe = parse_describe_tools_arguments(&json!({
        "names": ["github_search"]
    }))
    .unwrap();
    assert_eq!(describe.names, vec!["github_search".to_string()]);

    let call = parse_call_tool_arguments(&json!({
        "name": "github_search",
        "arguments": {"query": "mcplease"}
    }))
    .unwrap();
    assert_eq!(call.name, "github_search");
    assert_eq!(call.arguments, json!({"query": "mcplease"}));
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run:

```bash
cargo test --test tool_surface_test -q
```

Expected: FAIL because `tool_surface` does not exist.

- [ ] **Step 3: Implement `src/tool_surface.rs`**

Create `src/tool_surface.rs`:

```rust
use std::sync::Arc;

use serde_json::{json, Value};

use crate::{
    error::{McpleaseError, Result},
    mcp::Tool,
    tool_search::ToolSearchIndex,
};

pub const SEARCH_TOOLS_NAME: &str = "mcplease_search_tools";
pub const DESCRIBE_TOOLS_NAME: &str = "mcplease_describe_tools";
pub const CALL_TOOL_NAME: &str = "mcplease_call_tool";

#[derive(Clone)]
pub enum ToolSurface {
    Static,
    Search {
        index: Arc<dyn ToolSearchIndex>,
    },
}

impl ToolSurface {
    pub fn visible_tools(&self, tools: Vec<Tool>) -> Vec<Tool> {
        match self {
            Self::Static => tools,
            Self::Search { .. } => gateway_tools(),
        }
    }

    pub fn is_search_mode(&self) -> bool {
        matches!(self, Self::Search { .. })
    }

    pub fn search_index(&self) -> Option<Arc<dyn ToolSearchIndex>> {
        match self {
            Self::Static => None,
            Self::Search { index } => Some(index.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchToolsArgs {
    pub query: String,
    pub limit: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DescribeToolsArgs {
    pub names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CallToolArgs {
    pub name: String,
    pub arguments: Value,
}

pub fn gateway_tools() -> Vec<Tool> {
    vec![search_tools_definition(), describe_tools_definition(), call_tool_definition()]
}

pub fn parse_search_tools_arguments(value: &Value) -> Result<SearchToolsArgs> {
    let query = value
        .get("query")
        .and_then(Value::as_str)
        .ok_or_else(|| McpleaseError::InvalidConfig("mcplease_search_tools requires query".into()))?
        .trim()
        .to_string();
    if query.is_empty() {
        return Err(McpleaseError::InvalidConfig(
            "mcplease_search_tools query cannot be empty".into(),
        ));
    }
    let limit = value
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(8)
        .clamp(1, 25) as usize;
    Ok(SearchToolsArgs { query, limit })
}

pub fn parse_describe_tools_arguments(value: &Value) -> Result<DescribeToolsArgs> {
    let names = value
        .get("names")
        .and_then(Value::as_array)
        .ok_or_else(|| McpleaseError::InvalidConfig("mcplease_describe_tools requires names".into()))?
        .iter()
        .map(|value| {
            value.as_str().map(str::to_string).ok_or_else(|| {
                McpleaseError::InvalidConfig("mcplease_describe_tools names must be strings".into())
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(DescribeToolsArgs { names })
}

pub fn parse_call_tool_arguments(value: &Value) -> Result<CallToolArgs> {
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| McpleaseError::InvalidConfig("mcplease_call_tool requires name".into()))?
        .to_string();
    let arguments = value
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    Ok(CallToolArgs { name, arguments })
}

fn search_tools_definition() -> Tool {
    Tool {
        name: SEARCH_TOOLS_NAME.to_string(),
        title: Some("Search MCP tools".to_string()),
        description: Some("Search the hidden mcplease tool catalog and return compact candidate tools. Use this before describing or calling a real upstream tool when the needed tool is not already known.".to_string()),
        input_schema: json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Natural language description of the task or capability needed."
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 25,
                    "description": "Maximum number of tool candidates to return. Defaults to 8."
                }
            },
            "required": ["query"],
            "additionalProperties": false
        }),
        output_schema: None,
        annotations: None,
        extra: Default::default(),
    }
}

fn describe_tools_definition() -> Tool {
    Tool {
        name: DESCRIBE_TOOLS_NAME.to_string(),
        title: Some("Describe MCP tools".to_string()),
        description: Some("Return full tool definitions, including input schemas, for specific tool names found with mcplease_search_tools.".to_string()),
        input_schema: json!({
            "type": "object",
            "properties": {
                "names": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Exact exposed tool names to describe."
                }
            },
            "required": ["names"],
            "additionalProperties": false
        }),
        output_schema: None,
        annotations: None,
        extra: Default::default(),
    }
}

fn call_tool_definition() -> Tool {
    Tool {
        name: CALL_TOOL_NAME.to_string(),
        title: Some("Call MCP tool".to_string()),
        description: Some("Call a real upstream tool by exact exposed name after finding and, when needed, describing it.".to_string()),
        input_schema: json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "Exact exposed tool name to call."
                },
                "arguments": {
                    "type": "object",
                    "description": "Arguments for the target tool."
                }
            },
            "required": ["name"],
            "additionalProperties": false
        }),
        output_schema: None,
        annotations: None,
        extra: Default::default(),
    }
}
```

- [ ] **Step 4: Export module**

Add this to `src/lib.rs`:

```rust
pub mod tool_surface;
```

- [ ] **Step 5: Run tests**

Run:

```bash
cargo test --test tool_surface_test -q
```

Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add src/tool_surface.rs src/lib.rs tests/tool_surface_test.rs
git commit -m "feat: add gateway tool surface"
```

---

### Task 4: Server Search Mode Wiring

**Files:**
- Modify: `src/server.rs`
- Modify: `tests/server_test.rs`

- [ ] **Step 1: Update test helpers for static mode**

In `tests/server_test.rs`, update imports:

```rust
use mcplease::tool_surface::ToolSurface;
```

Update `test_app` so existing tests stay static:

```rust
fn test_app(router: ToolRouter) -> axum::Router {
    app(
        Arc::new(RwLock::new(router)),
        ClientSessions::new(),
        None,
        None,
        ClientEventHub::new(),
        ToolSurface::Static,
    )
}
```

Update every direct `app(...)` call in `tests/server_test.rs` to pass `ToolSurface::Static` as the final argument unless the test intentionally uses search mode.

- [ ] **Step 2: Add failing server tests for search mode**

Append these tests to `tests/server_test.rs`:

```rust
use mcplease::{
    tool_search::SqliteFtsToolSearchIndex,
    tool_surface::ToolSurface,
};

#[tokio::test]
async fn search_mode_tools_list_returns_only_gateway_tools() {
    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("github", vec![tool("search"), tool("create_issue")])
        .unwrap();
    let router = ToolRouter::new(catalog, BTreeMap::new());

    let file = NamedTempFile::new().unwrap();
    let index = SqliteFtsToolSearchIndex::new(file.path().to_path_buf());
    {
        let documents = router.catalog().search_documents();
        mcplease::tool_search::rebuild_tool_search_index(&index, &documents).unwrap();
    }

    let response = app(
        Arc::new(RwLock::new(router)),
        ClientSessions::new(),
        None,
        Some(file.path().to_path_buf()),
        ClientEventHub::new(),
        ToolSurface::Search {
            index: Arc::new(index),
        },
    )
    .oneshot(rpc("tools/list", json!({})))
    .await
    .unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();
    let names: Vec<_> = value["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_string())
        .collect();

    assert_eq!(
        names,
        vec![
            "mcplease_search_tools".to_string(),
            "mcplease_describe_tools".to_string(),
            "mcplease_call_tool".to_string()
        ]
    );
}

#[tokio::test]
async fn search_gateway_finds_describes_and_calls_real_tool() {
    let fake: BoxedUpstream = Arc::new(FakeUpstream::default());
    let mut upstreams = BTreeMap::new();
    upstreams.insert("github".to_string(), fake.clone());

    let mut tool = tool("search_repositories");
    tool.description = Some("Search GitHub repositories by keyword".to_string());
    tool.input_schema = json!({
        "type": "object",
        "properties": {
            "query": {"type": "string"}
        },
        "required": ["query"]
    });

    let mut catalog = ToolCatalog::default();
    catalog.add_upstream_tools("github", vec![tool]).unwrap();
    let router = ToolRouter::new(catalog, upstreams);

    let file = NamedTempFile::new().unwrap();
    let index = SqliteFtsToolSearchIndex::new(file.path().to_path_buf());
    mcplease::tool_search::rebuild_tool_search_index(
        &index,
        &router.catalog().search_documents(),
    )
    .unwrap();

    let service = app(
        Arc::new(RwLock::new(router)),
        ClientSessions::new(),
        None,
        Some(file.path().to_path_buf()),
        ClientEventHub::new(),
        ToolSurface::Search {
            index: Arc::new(index),
        },
    );

    let search_response = service
        .clone()
        .oneshot(rpc(
            "tools/call",
            json!({
                "name": "mcplease_search_tools",
                "arguments": {"query": "find github repositories", "limit": 5}
            }),
        ))
        .await
        .unwrap();
    let search_body = to_bytes(search_response.into_body(), usize::MAX).await.unwrap();
    let search_value: Value = serde_json::from_slice(&search_body).unwrap();
    assert_eq!(
        search_value["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("github_search_repositories"),
        true
    );

    let describe_response = service
        .clone()
        .oneshot(rpc(
            "tools/call",
            json!({
                "name": "mcplease_describe_tools",
                "arguments": {"names": ["github_search_repositories"]}
            }),
        ))
        .await
        .unwrap();
    let describe_body = to_bytes(describe_response.into_body(), usize::MAX).await.unwrap();
    let describe_value: Value = serde_json::from_slice(&describe_body).unwrap();
    assert_eq!(
        describe_value["result"]["tools"][0]["name"],
        "github_search_repositories"
    );
    assert_eq!(
        describe_value["result"]["tools"][0]["inputSchema"]["properties"]["query"]["type"],
        "string"
    );

    let call_response = service
        .oneshot(rpc(
            "tools/call",
            json!({
                "name": "mcplease_call_tool",
                "arguments": {
                    "name": "github_search_repositories",
                    "arguments": {"query": "mcplease"}
                }
            }),
        ))
        .await
        .unwrap();
    assert_eq!(call_response.status(), StatusCode::OK);
    assert_eq!(*fake.calls.lock().await, 1);
}
```

- [ ] **Step 3: Run tests to verify they fail**

Run:

```bash
cargo test --test server_test search_mode_tools_list_returns_only_gateway_tools -q
cargo test --test server_test search_gateway_finds_describes_and_calls_real_tool -q
```

Expected: FAIL because `app` does not accept `ToolSurface` and server does not intercept gateway calls.

- [ ] **Step 4: Update server state and `app` signature**

In `src/server.rs`, import:

```rust
use crate::tool_surface::{
    parse_call_tool_arguments, parse_describe_tools_arguments, parse_search_tools_arguments,
    ToolSurface, CALL_TOOL_NAME, DESCRIBE_TOOLS_NAME, SEARCH_TOOLS_NAME,
};
```

Add to `AppState`:

```rust
surface: ToolSurface,
```

Update `app` signature:

```rust
pub fn app(
    router: Arc<RwLock<ToolRouter>>,
    sessions: ClientSessions,
    stats: Option<mpsc::SyncSender<ToolCallEvent>>,
    storage_path: Option<PathBuf>,
    events: ClientEventHub,
    surface: ToolSurface,
) -> Router {
```

Add `surface` to the `AppState` constructor.

- [ ] **Step 5: Filter `tools/list` through the surface**

In the `"tools/list"` branch, replace the final `tools` value before response construction:

```rust
let tools = state.surface.visible_tools(tools);
```

Keep disabled-tool filtering before this call so static mode still hides disabled real tools.

- [ ] **Step 6: Intercept gateway tool calls**

At the start of the `"tools/call"` branch after `name` and `arguments` are parsed, add:

```rust
if state.surface.is_search_mode() {
    if let Some(response) = handle_gateway_tool_call(
        id.clone(),
        name,
        arguments.clone(),
        &state,
    )
    .await
    {
        return response;
    }
}
```

Add this helper to `src/server.rs`:

```rust
async fn handle_gateway_tool_call(
    id: crate::mcp::JsonRpcId,
    name: &str,
    arguments: Value,
    state: &AppState,
) -> Option<Response> {
    match name {
        SEARCH_TOOLS_NAME => {
            let args = match parse_search_tools_arguments(&arguments) {
                Ok(args) => args,
                Err(error) => return Some(json_response(crate::mcp::error(id, -32602, error.to_string()))),
            };
            let Some(index) = state.surface.search_index() else {
                return Some(json_response(crate::mcp::error(id, -32000, "tool search is not enabled")));
            };
            let result = match tokio::task::spawn_blocking(move || index.search(&args.query, args.limit)).await {
                Ok(Ok(hits)) => json!({
                    "content": [{
                        "type": "text",
                        "text": serde_json::to_string_pretty(&hits).unwrap_or_else(|_| "[]".to_string())
                    }],
                    "structuredContent": {"tools": hits},
                    "isError": false
                }),
                Ok(Err(error)) => tool_error_result(error.to_string()),
                Err(error) => tool_error_result(format!("tool search task failed: {error}")),
            };
            Some(json_response(success(id, result)))
        }
        DESCRIBE_TOOLS_NAME => {
            let args = match parse_describe_tools_arguments(&arguments) {
                Ok(args) => args,
                Err(error) => return Some(json_response(crate::mcp::error(id, -32602, error.to_string()))),
            };
            let tools = {
                let router = state.router.read().await;
                router
                    .catalog()
                    .list_tools()
                    .into_iter()
                    .filter(|tool| args.names.contains(&tool.name))
                    .collect::<Vec<_>>()
            };
            Some(json_response(success(id, json!({ "tools": tools }))))
        }
        CALL_TOOL_NAME => {
            let args = match parse_call_tool_arguments(&arguments) {
                Ok(args) => args,
                Err(error) => return Some(json_response(crate::mcp::error(id, -32602, error.to_string()))),
            };
            Some(call_real_tool(id, args.name, args.arguments, state).await)
        }
        _ => None,
    }
}
```

Extract the existing real-tool call branch into:

```rust
async fn call_real_tool(
    id: crate::mcp::JsonRpcId,
    name: String,
    arguments: Value,
    state: &AppState,
) -> Response {
    if tool_disabled_in_storage(state.storage_path.clone(), name.clone()).await {
        warn!(tool = %name, "disabled tool call rejected");
        return json_response(error(id, -32000, format!("tool disabled: {name}")));
    }

    let client_name = UNKNOWN_CLIENT.to_string();
    let namespace = tool_namespace(&name);
    let started = Instant::now();
    let call_result = async {
        let target = {
            let router = state.router.read().await;
            router.call_target(&name)?
        };
        target.upstream.call_tool(&target.original_name, arguments).await
    }
    .await;

    match call_result {
        Ok(result) => {
            record_tool_call(&state.stats, &client_name, &name, &namespace, started.elapsed(), true, None);
            json_response(success(id, result))
        }
        Err(err) => {
            warn!(tool = %name, error = %err, "tools/call failed");
            record_tool_call(&state.stats, &client_name, &name, &namespace, started.elapsed(), false, Some(err.to_string()));
            json_response(success(id, tool_error_result(err.to_string())))
        }
    }
}
```

Keep the existing branch's client-name resolution for direct real-tool calls. In search mode gateway calls, `mcplease_call_tool` may record `unknown` for the first implementation because `handle_gateway_tool_call` does not receive headers; preserving client-name attribution can be done by passing `headers` into the helper during implementation.

- [ ] **Step 7: Run server tests**

Run:

```bash
cargo test --test server_test -q
```

Expected: PASS.

- [ ] **Step 8: Commit**

```bash
git add src/server.rs tests/server_test.rs
git commit -m "feat: expose searchable gateway tool surface"
```

---

### Task 5: Main Startup and Reload Index Rebuild

**Files:**
- Modify: `src/main.rs`
- Modify: `src/reload/manager.rs`
- Modify: `tests/reload_manager_test.rs`

- [ ] **Step 1: Write failing reload index test**

In `tests/reload_manager_test.rs`, add a test that:

```rust
use mcplease::tool_search::{SqliteFtsToolSearchIndex, ToolSearchIndex};
```

Then add:

```rust
#[tokio::test]
async fn reload_rebuilds_tool_search_index_after_catalog_change() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.yaml");
    let storage_path = temp.path().join("mcplease.db");
    std::fs::write(
        &config_path,
        format!(
            r#"
version: 1
server:
  listen: 127.0.0.1:7331
storage:
  path: {}
tool_surface:
  mode: search
upstreams:
  github:
    transport: http
    url: http://127.0.0.1:1/mcp
"#,
            storage_path.display()
        ),
    )
    .unwrap();

    let mut catalog = ToolCatalog::default();
    catalog.add_upstream_tools("old", vec![Tool::new("search")]).unwrap();
    let router = Arc::new(RwLock::new(ToolRouter::new(catalog, BTreeMap::new())));
    let index = SqliteFtsToolSearchIndex::new(storage_path.clone());
    index
        .rebuild(&router.read().await.catalog().search_documents())
        .unwrap();

    std::fs::write(
        &config_path,
        format!(
            r#"
version: 1
server:
  listen: 127.0.0.1:7331
storage:
  path: {}
tool_surface:
  mode: search
upstreams: {{}}
"#,
            storage_path.display()
        ),
    )
    .unwrap();

    let config = mcplease::config::load_config(&config_path).unwrap();
    let mut manager = UpstreamManager::new(
        router,
        config_path,
        config,
        ClientEventHub::new(),
        Some(Arc::new(index.clone())),
    );

    manager.apply_reload().await.unwrap();

    assert!(index.search("old search", 5).unwrap().is_empty());
}
```

Adapt imports to match the existing test file. This test assumes `UpstreamManager::new` accepts an optional search index.

- [ ] **Step 2: Run reload test to verify it fails**

Run:

```bash
cargo test --test reload_manager_test reload_rebuilds_tool_search_index_after_catalog_change -q
```

Expected: FAIL because `UpstreamManager::new` does not accept a search index and reload does not rebuild it.

- [ ] **Step 3: Add search surface construction in `main.rs`**

Import:

```rust
use mcplease::{
    config::ToolSurfaceMode,
    tool_search::{rebuild_tool_search_index, SqliteFtsToolSearchIndex, ToolSearchIndex},
    tool_surface::ToolSurface,
};
```

After the router is constructed, add:

```rust
let tool_search_index: Option<Arc<dyn ToolSearchIndex>> =
    if config.tool_surface.mode == ToolSurfaceMode::Search {
        let index = Arc::new(SqliteFtsToolSearchIndex::new(config.storage.path.clone()));
        {
            let router = router.read().await;
            rebuild_tool_search_index(index.as_ref(), &router.catalog().search_documents())?;
        }
        Some(index)
    } else {
        None
    };

let tool_surface = match tool_search_index.clone() {
    Some(index) => ToolSurface::Search { index },
    None => ToolSurface::Static,
};
```

Pass `tool_search_index.clone()` to `UpstreamManager::new` and `tool_surface` to `app`.

- [ ] **Step 4: Update reload manager**

In `src/reload/manager.rs`, import:

```rust
use crate::tool_search::{rebuild_tool_search_index, ToolSearchIndex};
```

Add field:

```rust
tool_search_index: Option<Arc<dyn ToolSearchIndex>>,
```

Update `UpstreamManager::new` signature:

```rust
pub fn new(
    router: Arc<RwLock<ToolRouter>>,
    config_path: PathBuf,
    applied_config: AppConfig,
    events: ClientEventHub,
    tool_search_index: Option<Arc<dyn ToolSearchIndex>>,
) -> Self {
```

Assign the field in `Self`.

After `catalog_changed` is computed and before broadcasting, add:

```rust
if catalog_changed {
    if let Some(index) = &self.tool_search_index {
        let documents = {
            let router = self.router.read().await;
            router.catalog().search_documents()
        };
        if let Err(error) = rebuild_tool_search_index(index.as_ref(), &documents) {
            warn!(error = %error, "failed to rebuild tool search index after reload");
        }
    }
    self.events.broadcast_tools_list_changed().await;
}
```

Update every existing `UpstreamManager::new(...)` call in tests and production to pass `None` unless the test is specifically about search indexing.

- [ ] **Step 5: Run reload and main compile tests**

Run:

```bash
cargo test --test reload_manager_test -q
cargo test --test cli_test -q
cargo test --test server_test -q
```

Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add src/main.rs src/reload/manager.rs tests/reload_manager_test.rs
git commit -m "feat: rebuild tool search index on startup and reload"
```

---

### Task 6: Documentation and Full Verification

**Files:**
- Modify: `README.md`
- Modify: `docs/superpowers/plans/2026-07-07-tool-search-surface.md`

- [ ] **Step 1: Update README**

Add this section after the TUI section in `README.md`:

```markdown
## Tool Search Surface

By default, `mcplease` exposes every discovered upstream tool through `tools/list`.
For large tool catalogs, enable search mode to expose a small gateway surface instead:

```yaml
tool_surface:
  mode: search
```

Search mode exposes:

- `mcplease_search_tools`: search the hidden tool catalog and return compact candidates.
- `mcplease_describe_tools`: return full definitions and input schemas for exact tool names.
- `mcplease_call_tool`: call a real upstream tool by exact exposed name.

The search backend is internal. The first implementation uses the local SQLite storage database with FTS5/BM25 and rebuilds the index after startup discovery and hot reload.
```

- [ ] **Step 2: Run focused tests**

Run:

```bash
cargo test --test config_test tool_surface -q
cargo test --test tool_search_test -q
cargo test --test tool_surface_test -q
cargo test --test server_test search -q
cargo test --test reload_manager_test reload_rebuilds_tool_search_index_after_catalog_change -q
```

Expected: PASS.

- [ ] **Step 3: Run full test suite**

Run:

```bash
cargo test
```

Expected: PASS.

- [ ] **Step 4: Commit**

```bash
git add README.md docs/superpowers/plans/2026-07-07-tool-search-surface.md
git commit -m "docs: document searchable tool surface"
```

---

## Self-Review Notes

- Spec coverage: the plan includes a config opt-in for search mode, a non-configurable internal search backend abstraction, gateway tools, server wiring, startup indexing, reload indexing, and documentation.
- Backend scope: the plan implements SQLite FTS5/BM25 only. Embeddings are supported by the `ToolSearchIndex` abstraction shape but are not exposed in config and are not implemented in this plan.
- Compatibility: `static` is the default and all existing server tests should pass after updating helper signatures.
- Risk to watch during implementation: FTS5 availability depends on the bundled SQLite build used by `rusqlite`. The migration test will catch this immediately on the project toolchain.
