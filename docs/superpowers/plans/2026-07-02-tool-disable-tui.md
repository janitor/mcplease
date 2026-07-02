# Tool Disable TUI Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add per-tool disabling controlled from the TUI, with immediate effect on `tools/list` and `tools/call` without daemon reload.

**Architecture:** Keep `ToolCatalog` as the live discovered catalog and add SQLite-backed tool policy state for `known_tools` and `disabled_tools`. Discovery records last-seen exposed tools in SQLite; MCP request handling dynamically reads disabled policy and filters/rejects tools. The TUI gains a second `Tools` screen that reads and toggles SQLite policy rows.

**Tech Stack:** Rust 2021, `rusqlite`, `serde_json`, `tokio::task::spawn_blocking`, Axum, Ratatui, existing MCP/router/storage modules.

---

## File Structure

- Modify `src/storage.rs`: add migrations for `known_tools` and `disabled_tools`.
- Create `src/tool_policy.rs`: own SQL for recording known tools, listing/toggling disabled tools, and runtime policy checks.
- Modify `src/lib.rs`: export `tool_policy`.
- Modify `src/catalog.rs`: extract exposed-tool construction so catalog and policy recording share one rewrite path.
- Modify `src/registry.rs`: record known tools after successful `tools/list`, warning only on storage failure.
- No direct production change is expected in `src/reload/manager.rs`: it already calls `discover_upstream`, so Task 4's recording path applies to hot reload too.
- Modify `src/server.rs`: accept an optional storage path and dynamically filter/reject disabled tools.
- Modify `src/main.rs`: pass `config.storage.path` into `server::app`.
- Modify `src/tui.rs`: add `Upstreams`/`Tools` screens and tool-policy toggling.
- Modify tests:
  - `tests/storage_test.rs`
  - create `tests/tool_policy_test.rs`
  - `tests/catalog_router_test.rs`
  - `tests/registry_test.rs`
  - `tests/reload_manager_test.rs`
  - `tests/server_test.rs`
  - create `tests/tui_state_test.rs` if TUI state helpers are made public enough to test from integration tests.

---

### Task 1: Storage Migration

**Files:**
- Modify: `src/storage.rs`
- Modify: `tests/storage_test.rs`

- [ ] **Step 1: Write the failing migration test**

Add assertions to `tests/storage_test.rs`:

```rust
let known_tools_count: i64 = connection
    .query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'known_tools'",
        [],
        |row| row.get(0),
    )
    .unwrap();
let disabled_tools_count: i64 = connection
    .query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'disabled_tools'",
        [],
        |row| row.get(0),
    )
    .unwrap();

assert_eq!(known_tools_count, 1);
assert_eq!(disabled_tools_count, 1);
```

- [ ] **Step 2: Run test to verify it fails**

Run:

```bash
cargo test --test storage_test open_database_runs_shared_migrations
```

Expected: FAIL because `known_tools_count` and `disabled_tools_count` are `0`.

- [ ] **Step 3: Add migrations**

In `src/storage.rs`, append this SQL inside the existing `execute_batch` string, after `oauth_tokens`:

```sql

        CREATE TABLE IF NOT EXISTS known_tools (
            namespace TEXT NOT NULL,
            original_name TEXT NOT NULL,
            exposed_name TEXT NOT NULL UNIQUE,
            description TEXT,
            input_schema TEXT NOT NULL,
            last_seen_at TEXT NOT NULL,
            PRIMARY KEY(namespace, original_name)
        );
        CREATE INDEX IF NOT EXISTS idx_known_tools_exposed_name ON known_tools(exposed_name);
        CREATE INDEX IF NOT EXISTS idx_known_tools_namespace ON known_tools(namespace);

        CREATE TABLE IF NOT EXISTS disabled_tools (
            exposed_name TEXT PRIMARY KEY,
            disabled_at TEXT NOT NULL
        );
```

Make sure the preceding `oauth_tokens` table still ends with `);` before the new statements.

- [ ] **Step 4: Run test to verify it passes**

Run:

```bash
cargo test --test storage_test open_database_runs_shared_migrations
```

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/storage.rs tests/storage_test.rs
git commit -m "feat: add tool policy storage tables"
```

---

### Task 2: Tool Policy Module

**Files:**
- Create: `src/tool_policy.rs`
- Modify: `src/lib.rs`
- Create: `tests/tool_policy_test.rs`

- [ ] **Step 1: Write failing policy tests**

Create `tests/tool_policy_test.rs`:

```rust
use mcplease::{
    mcp::Tool,
    storage::open_database,
    tool_policy::{
        disabled_tool_names, is_tool_disabled, list_tool_rows, record_known_tools,
        set_tool_disabled,
    },
};
use serde_json::json;
use tempfile::NamedTempFile;

fn tool(name: &str) -> Tool {
    Tool {
        name: name.to_string(),
        description: Some(format!("{name} description")),
        input_schema: json!({"type": "object"}),
    }
}

#[test]
fn record_known_tools_upserts_rows_for_tui() {
    let file = NamedTempFile::new().unwrap();
    let connection = open_database(file.path()).unwrap();

    record_known_tools(
        &connection,
        "github",
        vec![("search".to_string(), tool("github_search"))],
    )
    .unwrap();
    record_known_tools(
        &connection,
        "github",
        vec![("search".to_string(), Tool {
            name: "github_search".to_string(),
            description: Some("new description".to_string()),
            input_schema: json!({"type": "object", "properties": {"q": {"type": "string"}}}),
        })],
    )
    .unwrap();

    let rows = list_tool_rows(&connection).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].namespace, "github");
    assert_eq!(rows[0].original_name, "search");
    assert_eq!(rows[0].exposed_name, "github_search");
    assert_eq!(rows[0].description.as_deref(), Some("new description"));
    assert!(!rows[0].disabled);
}

#[test]
fn disabled_tools_can_be_toggled_and_listed() {
    let file = NamedTempFile::new().unwrap();
    let connection = open_database(file.path()).unwrap();

    record_known_tools(
        &connection,
        "github",
        vec![("search".to_string(), tool("github_search"))],
    )
    .unwrap();

    assert!(!is_tool_disabled(&connection, "github_search").unwrap());
    set_tool_disabled(&connection, "github_search", true).unwrap();
    assert!(is_tool_disabled(&connection, "github_search").unwrap());
    assert!(disabled_tool_names(&connection)
        .unwrap()
        .contains("github_search"));

    let rows = list_tool_rows(&connection).unwrap();
    assert!(rows[0].disabled);

    set_tool_disabled(&connection, "github_search", false).unwrap();
    assert!(!is_tool_disabled(&connection, "github_search").unwrap());
    assert!(disabled_tool_names(&connection).unwrap().is_empty());
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run:

```bash
cargo test --test tool_policy_test
```

Expected: FAIL because `mcplease::tool_policy` does not exist.

- [ ] **Step 3: Implement `src/tool_policy.rs`**

Create `src/tool_policy.rs`:

```rust
use std::collections::BTreeSet;

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use time::OffsetDateTime;

use crate::{
    error::{McpleaseError, Result},
    mcp::Tool,
    stats::format_called_at,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolRow {
    pub namespace: String,
    pub original_name: String,
    pub exposed_name: String,
    pub description: Option<String>,
    pub disabled: bool,
}

pub fn record_known_tools<I>(connection: &Connection, namespace: &str, tools: I) -> Result<()>
where
    I: IntoIterator<Item = (String, Tool)>,
{
    let now = format_called_at(OffsetDateTime::now_utc());
    for (original_name, tool) in tools {
        let input_schema = serde_json::to_string(&tool.input_schema)
            .map_err(|source| McpleaseError::InvalidConfig(source.to_string()))?;
        connection
            .execute(
                "INSERT INTO known_tools (
                    namespace, original_name, exposed_name, description, input_schema, last_seen_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                ON CONFLICT(namespace, original_name) DO UPDATE SET
                    exposed_name = excluded.exposed_name,
                    description = excluded.description,
                    input_schema = excluded.input_schema,
                    last_seen_at = excluded.last_seen_at",
                params![
                    namespace,
                    original_name,
                    tool.name,
                    tool.description,
                    input_schema,
                    now
                ],
            )
            .map_err(storage_query_error)?;
    }
    Ok(())
}

pub fn disabled_tool_names(connection: &Connection) -> Result<BTreeSet<String>> {
    let mut statement = connection
        .prepare("SELECT exposed_name FROM disabled_tools ORDER BY exposed_name")
        .map_err(storage_query_error)?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(storage_query_error)?;

    let mut names = BTreeSet::new();
    for row in rows {
        names.insert(row.map_err(storage_query_error)?);
    }
    Ok(names)
}

pub fn is_tool_disabled(connection: &Connection, exposed_name: &str) -> Result<bool> {
    let value: Option<i64> = connection
        .query_row(
            "SELECT 1 FROM disabled_tools WHERE exposed_name = ?1",
            [exposed_name],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_query_error)?;
    Ok(value.is_some())
}

pub fn set_tool_disabled(
    connection: &Connection,
    exposed_name: &str,
    disabled: bool,
) -> Result<()> {
    if disabled {
        let now = format_called_at(OffsetDateTime::now_utc());
        connection
            .execute(
                "INSERT OR REPLACE INTO disabled_tools (exposed_name, disabled_at)
                VALUES (?1, ?2)",
                params![exposed_name, now],
            )
            .map_err(storage_query_error)?;
    } else {
        connection
            .execute(
                "DELETE FROM disabled_tools WHERE exposed_name = ?1",
                [exposed_name],
            )
            .map_err(storage_query_error)?;
    }
    Ok(())
}

pub fn list_tool_rows(connection: &Connection) -> Result<Vec<ToolRow>> {
    let mut statement = connection
        .prepare(
            "SELECT
                known_tools.namespace,
                known_tools.original_name,
                known_tools.exposed_name,
                known_tools.description,
                disabled_tools.exposed_name IS NOT NULL AS disabled
            FROM known_tools
            LEFT JOIN disabled_tools
                ON disabled_tools.exposed_name = known_tools.exposed_name
            ORDER BY known_tools.namespace, known_tools.exposed_name",
        )
        .map_err(storage_query_error)?;

    let rows = statement
        .query_map([], |row| {
            Ok(ToolRow {
                namespace: row.get(0)?,
                original_name: row.get(1)?,
                exposed_name: row.get(2)?,
                description: row.get(3)?,
                disabled: row.get::<_, i64>(4)? != 0,
            })
        })
        .map_err(storage_query_error)?;

    let mut output = Vec::new();
    for row in rows {
        output.push(row.map_err(storage_query_error)?);
    }
    Ok(output)
}

fn storage_query_error(source: rusqlite::Error) -> McpleaseError {
    McpleaseError::StorageQuery {
        message: source.to_string(),
    }
}
```

- [ ] **Step 4: Export module**

Add to `src/lib.rs`:

```rust
pub mod tool_policy;
```

- [ ] **Step 5: Run tests**

Run:

```bash
cargo test --test tool_policy_test
```

Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add src/tool_policy.rs src/lib.rs tests/tool_policy_test.rs
git commit -m "feat: add tool policy storage helpers"
```

---

### Task 3: Share Exposed Tool Construction

**Files:**
- Modify: `src/catalog.rs`
- Modify: `tests/catalog_router_test.rs`

- [ ] **Step 1: Write failing catalog test**

Add to `tests/catalog_router_test.rs`:

```rust
#[test]
fn expose_upstream_tools_returns_original_and_rewritten_exposed_tools() {
    let exposed = mcplease::catalog::expose_upstream_tools(
        "tablepro",
        vec![
            Tool {
                name: "list_connections".to_string(),
                description: Some("Use query after list_connections.".to_string()),
                input_schema: json!({"type": "object"}),
            },
            Tool {
                name: "query".to_string(),
                description: Some("Run query.".to_string()),
                input_schema: json!({"type": "object"}),
            },
        ],
    );

    assert_eq!(exposed[0].0, "list_connections");
    assert_eq!(exposed[0].1.name, "tablepro_list_connections");
    assert_eq!(
        exposed[0].1.description.as_deref(),
        Some("Use tablepro_query after tablepro_list_connections.")
    );
    assert_eq!(exposed[1].0, "query");
    assert_eq!(exposed[1].1.name, "tablepro_query");
}
```

- [ ] **Step 2: Run test to verify it fails**

Run:

```bash
cargo test --test catalog_router_test expose_upstream_tools_returns_original_and_rewritten_exposed_tools
```

Expected: FAIL because `expose_upstream_tools` does not exist.

- [ ] **Step 3: Implement helper and use it in catalog**

In `src/catalog.rs`, add above `impl ToolCatalog`:

```rust
pub fn expose_upstream_tools(namespace: &str, tools: Vec<Tool>) -> Vec<(String, Tool)> {
    let original_names: Vec<String> = tools.iter().map(|tool| tool.name.clone()).collect();

    tools
        .into_iter()
        .map(|mut tool| {
            let original_name = tool.name.clone();
            tool.name = format!("{namespace}_{original_name}");

            if let Some(description) = tool.description.take() {
                tool.description = Some(rewrite_tool_references(
                    &description,
                    namespace,
                    &original_names,
                ));
            }

            (original_name, tool)
        })
        .collect()
}
```

Then replace the body of `ToolCatalog::add_upstream_tools` with:

```rust
pub fn add_upstream_tools(&mut self, namespace: &str, tools: Vec<Tool>) -> Result<()> {
    for (original_name, tool) in expose_upstream_tools(namespace, tools) {
        let exposed_name = tool.name.clone();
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
```

- [ ] **Step 4: Run catalog tests**

Run:

```bash
cargo test --test catalog_router_test
```

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/catalog.rs tests/catalog_router_test.rs
git commit -m "refactor: share exposed tool construction"
```

---

### Task 4: Record Known Tools During Discovery

**Files:**
- Modify: `src/registry.rs`
- Modify: `tests/registry_test.rs`

- [ ] **Step 1: Write failing discovery test**

Add imports to `tests/registry_test.rs`:

```rust
use tempfile::NamedTempFile;
use mcplease::{storage::open_database, tool_policy::list_tool_rows};
```

Add test:

```rust
#[tokio::test]
async fn discovery_records_known_tools_for_tui() {
    let file = NamedTempFile::new().unwrap();
    let config = AppConfig {
        version: 1,
        server: ServerConfig {
            listen: "127.0.0.1:7331".parse().unwrap(),
        },
        storage: StorageConfig {
            path: file.path().to_path_buf(),
        },
        stats: test_stats_config(),
        upstreams: BTreeMap::from([(
            "github".to_string(),
            upstream_config("http://127.0.0.1:1/mcp", true),
        )]),
    };

    let discovery = discover_with_factory(&config, |_, _| {
        Arc::new(FakeUpstream {
            fail_initialize: false,
            fail_list: false,
            auth_required: false,
            shutdown_calls: None,
        })
    })
    .await;

    assert_eq!(discovery.catalog.list_tools()[0].name, "github_search");

    let connection = open_database(file.path()).unwrap();
    let rows = list_tool_rows(&connection).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].namespace, "github");
    assert_eq!(rows[0].original_name, "search");
    assert_eq!(rows[0].exposed_name, "github_search");
}
```

- [ ] **Step 2: Run test to verify it fails**

Run:

```bash
cargo test --test registry_test discovery_records_known_tools_for_tui
```

Expected: FAIL because discovery does not record `known_tools`.

- [ ] **Step 3: Implement recording helper in registry**

Modify `src/registry.rs` imports:

```rust
use crate::{
    catalog::{expose_upstream_tools, ToolCatalog},
    config::{AppConfig, UpstreamConfig},
    error::McpleaseError,
    logging::redact_url,
    mcp::Tool,
    oauth::DatabaseOAuthTokenProvider,
    storage::open_database,
    tool_policy::record_known_tools,
    upstream::{http::HttpUpstream, stdio::StdioUpstream, BoxedUpstream},
};
```

Add helper near `merge_single_discovery`:

```rust
fn record_known_tools_for_namespace(config: &AppConfig, namespace: &str, tools: Vec<Tool>) {
    match open_database(&config.storage.path) {
        Ok(connection) => {
            let exposed = expose_upstream_tools(namespace, tools);
            if let Err(error) = record_known_tools(&connection, namespace, exposed) {
                warn!(%namespace, error = %error, "failed to record known tools");
            }
        }
        Err(error) => {
            warn!(%namespace, error = %error, "failed to open storage for known tools");
        }
    }
}
```

In `discover_upstream`, in the `Ok(tools)` branch, record before returning:

```rust
Ok(tools) => {
    record_known_tools_for_namespace(config, namespace, tools.clone());
    SingleDiscovery {
        upstream: Some(upstream),
        tools,
        unhealthy: None,
        auth_required: None,
    }
}
```

This clones `Tool` only after a successful `tools/list`. Recording failures only warn.

- [ ] **Step 4: Run registry test**

Run:

```bash
cargo test --test registry_test discovery_records_known_tools_for_tui
```

Expected: PASS.

- [ ] **Step 5: Run broader discovery tests**

Run:

```bash
cargo test --test registry_test
```

Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add src/registry.rs tests/registry_test.rs
git commit -m "feat: record known tools during discovery"
```

---

### Task 5: Confirm Hot Reload Uses Discovery Recording

**Files:**
- Modify: `tests/reload_manager_test.rs`

- [ ] **Step 1: Document the reload coverage boundary**

The current `UpstreamManager` has no upstream factory injection seam for starting new upstreams, and existing reload manager tests avoid real HTTP servers. Do not add a brittle reload-start test that depends on a live upstream. Instead, document the regression boundary in the existing stop-path test: reload start goes through `registry::discover_upstream`, which Task 4 tests directly.

Add this comment above `apply_reload_stops_disabled_upstream` in `tests/reload_manager_test.rs`:

```rust
// Reload start uses registry::discover_upstream, so known-tool recording is covered
// by registry_test::discovery_records_known_tools_for_tui. This test keeps the
// complementary stop path covered without requiring a real upstream server.
```

- [ ] **Step 2: Run reload tests**

Run:

```bash
cargo test --test reload_manager_test
```

Expected: PASS.

- [ ] **Step 3: Commit**

```bash
git add tests/reload_manager_test.rs
git commit -m "test: document reload tool policy coverage"
```

---

### Task 6: Dynamic Runtime Filtering in Server

**Files:**
- Modify: `src/server.rs`
- Modify: `src/main.rs`
- Modify: `tests/server_test.rs`

- [ ] **Step 1: Write failing `tools/list` test**

In `tests/server_test.rs`, update imports:

```rust
use mcplease::{
    catalog::ToolCatalog,
    error::Result,
    mcp::Tool,
    router::ToolRouter,
    server::app,
    session::ClientSessions,
    stats::StatsRecorder,
    storage::open_database,
    tool_policy::{record_known_tools, set_tool_disabled},
    upstream::{BoxedUpstream, UpstreamTransport},
};
```

Add test:

```rust
#[tokio::test]
async fn tools_list_hides_disabled_tools() {
    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("github", vec![tool("search"), tool("create_issue")])
        .unwrap();
    let router = ToolRouter::new(catalog, BTreeMap::new());

    let file = NamedTempFile::new().unwrap();
    let connection = open_database(file.path()).unwrap();
    record_known_tools(
        &connection,
        "github",
        vec![
            ("search".to_string(), tool("github_search")),
            ("create_issue".to_string(), tool("github_create_issue")),
        ],
    )
    .unwrap();
    set_tool_disabled(&connection, "github_create_issue", true).unwrap();
    drop(connection);

    let response = app(
        Arc::new(RwLock::new(router)),
        ClientSessions::new(),
        None,
        Some(file.path().to_path_buf()),
    )
    .oneshot(rpc("tools/list", json!({})))
    .await
    .unwrap();

    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();
    let names: Vec<String> = value["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_string())
        .collect();

    assert_eq!(names, vec!["github_search".to_string()]);
}
```

- [ ] **Step 2: Write failing `tools/call` test**

Change `FakeUpstream` in `tests/server_test.rs` to count calls:

```rust
#[derive(Default)]
struct FakeUpstream {
    calls: tokio::sync::Mutex<usize>,
}
```

Update its `call_tool`:

```rust
async fn call_tool(&self, _original_name: &str, _arguments: Value) -> Result<Value> {
    *self.calls.lock().await += 1;
    Ok(json!({"content": [{"type": "text", "text": "ok"}]}))
}
```

Where tests currently construct `FakeUpstream::default()`, keep that unchanged.

Add test:

```rust
#[tokio::test]
async fn tools_call_rejects_disabled_tool_without_calling_upstream() {
    let fake = Arc::new(FakeUpstream::default());
    let mut upstreams: BTreeMap<String, BoxedUpstream> = BTreeMap::new();
    upstreams.insert("github".to_string(), fake.clone());

    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("github", vec![tool("search")])
        .unwrap();
    let router = ToolRouter::new(catalog, upstreams);

    let file = NamedTempFile::new().unwrap();
    let connection = open_database(file.path()).unwrap();
    set_tool_disabled(&connection, "github_search", true).unwrap();
    drop(connection);

    let response = app(
        Arc::new(RwLock::new(router)),
        ClientSessions::new(),
        None,
        Some(file.path().to_path_buf()),
    )
    .oneshot(rpc(
        "tools/call",
        json!({"name": "github_search", "arguments": {}}),
    ))
    .await
    .unwrap();

    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(value["error"]["code"], -32000);
    assert_eq!(value["error"]["message"], "tool disabled: github_search");
    assert_eq!(*fake.calls.lock().await, 0);
}
```

- [ ] **Step 3: Run server tests to verify failure**

Run:

```bash
cargo test --test server_test tools_list_hides_disabled_tools tools_call_rejects_disabled_tool_without_calling_upstream
```

Expected: FAIL because `server::app` does not accept `storage_path` and no filtering exists.

- [ ] **Step 4: Implement server policy helpers**

In `src/server.rs`, add imports:

```rust
use std::{path::PathBuf, sync::mpsc, sync::Arc, time::Instant};
use rusqlite::{Connection, OpenFlags};
use tokio::task;
use crate::tool_policy::{disabled_tool_names, is_tool_disabled};
```

Add to `AppState`:

```rust
storage_path: Option<PathBuf>,
```

Change `app` signature:

```rust
pub fn app(
    router: Arc<RwLock<ToolRouter>>,
    sessions: ClientSessions,
    stats: Option<mpsc::SyncSender<ToolCallEvent>>,
    storage_path: Option<PathBuf>,
) -> Router {
```

Include `storage_path` in `AppState`.

Add helpers near the bottom:

```rust
async fn disabled_names_from_storage(storage_path: Option<PathBuf>) -> Option<std::collections::BTreeSet<String>> {
    let path = storage_path?;
    match task::spawn_blocking(move || {
        let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        disabled_tool_names(&connection)
    })
    .await
    {
        Ok(Ok(names)) => Some(names),
        Ok(Err(error)) => {
            warn!(%error, "failed to read disabled tools");
            None
        }
        Err(error) => {
            warn!(%error, "disabled tools read task failed");
            None
        }
    }
}

async fn tool_disabled_in_storage(storage_path: Option<PathBuf>, tool_name: String) -> bool {
    let Some(path) = storage_path else {
        return false;
    };
    match task::spawn_blocking(move || {
        let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        is_tool_disabled(&connection, &tool_name)
    })
    .await
    {
        Ok(Ok(disabled)) => disabled,
        Ok(Err(error)) => {
            warn!(%error, "failed to check disabled tool");
            false
        }
        Err(error) => {
            warn!(%error, "disabled tool check task failed");
            false
        }
    }
}
```

If `?` cannot convert `rusqlite::Error` to `McpleaseError` in these closures, replace with explicit `map_err(|source| McpleaseError::StorageQuery { message: source.to_string() })`.

In `tools/list` handler:

```rust
let tools = {
    let router = state.router.read().await;
    router.catalog().list_tools()
};
let disabled = disabled_names_from_storage(state.storage_path.clone()).await;
let tools: Vec<_> = match disabled {
    Some(disabled) => tools
        .into_iter()
        .filter(|tool| !disabled.contains(&tool.name))
        .collect(),
    None => tools,
};
json_response(success(id, json!({ "tools": tools })))
```

In `tools/call`, after validating `name` and before `router.call`:

```rust
if tool_disabled_in_storage(state.storage_path.clone(), name.to_string()).await {
    warn!(tool = %name, "disabled tool call rejected");
    return json_response(error(id, -32000, format!("tool disabled: {name}")));
}
```

- [ ] **Step 5: Update app call sites**

In `src/main.rs`, change:

```rust
let server_result = serve(listener, app(router, sessions, stats_sender))
```

to:

```rust
let server_result = serve(
    listener,
    app(router, sessions, stats_sender, Some(config.storage.path.clone())),
)
```

In tests, change helper:

```rust
fn test_app(router: ToolRouter) -> axum::Router {
    app(
        Arc::new(RwLock::new(router)),
        ClientSessions::new(),
        None,
        None,
    )
}
```

Update all direct `app(...)` calls in tests to pass a fourth argument, usually `None`.

- [ ] **Step 6: Run server tests**

Run:

```bash
cargo test --test server_test
```

Expected: PASS.

- [ ] **Step 7: Run main unit tests**

Run:

```bash
cargo test --bin mcplease
```

Expected: PASS.

- [ ] **Step 8: Commit**

```bash
git add src/server.rs src/main.rs tests/server_test.rs
git commit -m "feat: filter disabled tools at runtime"
```

---

### Task 7: TUI Tools Screen State

**Files:**
- Modify: `src/tui.rs`
- Create: `tests/tui_state_test.rs`

- [ ] **Step 1: Extract testable state and write failing tests**

Make these items public enough from `src/tui.rs`:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Upstreams,
    Tools,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolRowView {
    pub exposed_name: String,
    pub namespace: String,
    pub disabled: bool,
}
```

Create `tests/tui_state_test.rs`:

```rust
use mcplease::tui::{Screen, TuiApp};
use tempfile::tempdir;

#[test]
fn tui_switches_between_upstreams_and_tools() {
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("config.yaml");
    let db_path = dir.path().join("mcplease.db");
    std::fs::write(
        &config_path,
        format!(
            r#"version: 1
server:
  listen: 127.0.0.1:7331
storage:
  path: {}
upstreams: {{}}
"#,
            db_path.display()
        ),
    )
    .unwrap();

    let mut app = TuiApp::new(config_path).unwrap();
    assert_eq!(app.screen(), Screen::Upstreams);
    app.next_screen();
    assert_eq!(app.screen(), Screen::Tools);
    app.next_screen();
    assert_eq!(app.screen(), Screen::Upstreams);
}
```

- [ ] **Step 2: Run test to verify it fails**

Run:

```bash
cargo test --test tui_state_test
```

Expected: FAIL because `TuiApp`, `Screen`, and screen methods are private/missing.

- [ ] **Step 3: Implement screen state**

In `src/tui.rs`:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Upstreams,
    Tools,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolRowView {
    pub exposed_name: String,
    pub namespace: String,
    pub disabled: bool,
}
```

Change `struct TuiApp` to `pub struct TuiApp` and add:

```rust
storage_path: PathBuf,
screen: Screen,
tool_rows: Vec<ToolRowView>,
tool_list_state: ListState,
```

In `TuiApp::new`, after loading config:

```rust
let storage_path = config.storage.path.clone();
let tool_rows = load_tool_rows(&storage_path)?;
let mut tool_list_state = ListState::default();
if !tool_rows.is_empty() {
    tool_list_state.select(Some(0));
}
```

Expose methods:

```rust
impl TuiApp {
    pub fn new(config_path: PathBuf) -> Result<Self> {
        // keep existing constructor body, plus new fields
    }

    pub fn screen(&self) -> Screen {
        self.screen
    }

    pub fn next_screen(&mut self) {
        self.screen = match self.screen {
            Screen::Upstreams => Screen::Tools,
            Screen::Tools => Screen::Upstreams,
        };
    }
}
```

Add helper:

```rust
fn load_tool_rows(storage_path: &Path) -> Result<Vec<ToolRowView>> {
    let connection = crate::storage::open_database(storage_path)?;
    crate::tool_policy::list_tool_rows(&connection).map(|rows| {
        rows.into_iter()
            .map(|row| ToolRowView {
                exposed_name: row.exposed_name,
                namespace: row.namespace,
                disabled: row.disabled,
            })
            .collect()
    })
}
```

- [ ] **Step 4: Run state test**

Run:

```bash
cargo test --test tui_state_test
```

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/tui.rs tests/tui_state_test.rs
git commit -m "feat: add tui screen state for tools"
```

---

### Task 8: TUI Tool Toggle Behavior

**Files:**
- Modify: `src/tui.rs`
- Modify: `tests/tui_state_test.rs`

- [ ] **Step 1: Write failing toggle test**

Add to `tests/tui_state_test.rs`:

```rust
use mcplease::{
    mcp::Tool,
    storage::open_database,
    tool_policy::{is_tool_disabled, record_known_tools},
};
use serde_json::json;

#[test]
fn tui_toggles_selected_tool_disabled_state() {
    let dir = tempdir().unwrap();
    let config_path = dir.path().join("config.yaml");
    let db_path = dir.path().join("mcplease.db");
    std::fs::write(
        &config_path,
        format!(
            r#"version: 1
server:
  listen: 127.0.0.1:7331
storage:
  path: {}
upstreams: {{}}
"#,
            db_path.display()
        ),
    )
    .unwrap();

    let connection = open_database(&db_path).unwrap();
    record_known_tools(
        &connection,
        "github",
        vec![(
            "search".to_string(),
            Tool {
                name: "github_search".to_string(),
                description: None,
                input_schema: json!({"type": "object"}),
            },
        )],
    )
    .unwrap();
    drop(connection);

    let mut app = TuiApp::new(config_path).unwrap();
    app.next_screen();
    app.toggle_selected().unwrap();

    let connection = open_database(&db_path).unwrap();
    assert!(is_tool_disabled(&connection, "github_search").unwrap());

    app.toggle_selected().unwrap();
    assert!(!is_tool_disabled(&connection, "github_search").unwrap());
}
```

- [ ] **Step 2: Run test to verify it fails**

Run:

```bash
cargo test --test tui_state_test tui_toggles_selected_tool_disabled_state
```

Expected: FAIL because `toggle_selected` is private and only handles upstreams.

- [ ] **Step 3: Implement tool toggle**

In `src/tui.rs`, change `toggle_selected` to public:

```rust
pub fn toggle_selected(&mut self) -> Result<()> {
    match self.screen {
        Screen::Upstreams => self.toggle_selected_upstream(),
        Screen::Tools => self.toggle_selected_tool(),
    }
}
```

Rename old upstream body to:

```rust
fn toggle_selected_upstream(&mut self) -> Result<()> {
    // old toggle_selected body
}
```

Add:

```rust
fn selected_tool_index(&self) -> Option<usize> {
    self.tool_list_state.selected()
}

fn toggle_selected_tool(&mut self) -> Result<()> {
    let Some(index) = self.selected_tool_index() else {
        return Ok(());
    };

    let row = &mut self.tool_rows[index];
    let next = !row.disabled;
    let connection = crate::storage::open_database(&self.storage_path)?;
    crate::tool_policy::set_tool_disabled(&connection, &row.exposed_name, next)?;
    row.disabled = next;
    self.status = format!(
        "{} {}",
        row.exposed_name,
        if next { "disabled" } else { "enabled" }
    );
    Ok(())
}
```

- [ ] **Step 4: Run TUI state tests**

Run:

```bash
cargo test --test tui_state_test
```

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/tui.rs tests/tui_state_test.rs
git commit -m "feat: toggle tools from tui state"
```

---

### Task 9: TUI Rendering and Navigation

**Files:**
- Modify: `src/tui.rs`

- [ ] **Step 1: Update key handling**

In `run_loop`, add `Tab` and route movement by screen:

```rust
match key.code {
    KeyCode::Char('q') | KeyCode::Esc => break,
    KeyCode::Tab => app.next_screen(),
    KeyCode::Char('j') | KeyCode::Down => app.move_selection(1),
    KeyCode::Char('k') | KeyCode::Up => app.move_selection(-1),
    KeyCode::Char(' ') | KeyCode::Enter => app.toggle_selected()?,
    KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => break,
    _ => {}
}
```

Change `move_selection`:

```rust
fn move_selection(&mut self, delta: isize) {
    match self.screen {
        Screen::Upstreams => move_list_selection(&mut self.list_state, self.rows.len(), delta),
        Screen::Tools => move_list_selection(&mut self.tool_list_state, self.tool_rows.len(), delta),
    }
}
```

Add helper:

```rust
fn move_list_selection(state: &mut ListState, len: usize, delta: isize) {
    if len == 0 {
        return;
    }

    let current = state.selected().unwrap_or(0);
    let next = if delta.is_negative() {
        current.saturating_sub(delta.unsigned_abs())
    } else {
        (current + delta as usize).min(len - 1)
    };
    state.select(Some(next));
}
```

- [ ] **Step 2: Render screen tabs in title**

Update `draw_list` to dispatch:

```rust
fn draw_list(frame: &mut Frame, app: &mut TuiApp, area: Rect) {
    match app.screen {
        Screen::Upstreams => draw_upstream_list(frame, app, area),
        Screen::Tools => draw_tool_list(frame, app, area),
    }
}
```

Rename existing body to `draw_upstream_list`.

Add:

```rust
fn draw_tool_list(frame: &mut Frame, app: &mut TuiApp, area: Rect) {
    let items: Vec<ListItem> = app
        .tool_rows
        .iter()
        .map(|row| {
            let checkbox = if row.disabled { "[ ]" } else { "[x]" };
            let line = Line::from(vec![
                Span::raw(format!("{checkbox} ")),
                Span::styled(&row.exposed_name, Style::default().add_modifier(Modifier::BOLD)),
                Span::raw(format!("  {}", row.namespace)),
            ]);
            ListItem::new(line)
        })
        .collect();

    let title = format!(" mcplease tools — {} ", app.config_path.display());
    let list = List::new(items)
        .block(Block::default().borders(Borders::ALL).title(title))
        .highlight_style(
            Style::default()
                .bg(Color::Blue)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("▸ ");

    frame.render_stateful_widget(list, area, &mut app.tool_list_state);
}
```

The checkbox convention is `[x]` for enabled and `[ ]` for disabled, matching upstreams.

- [ ] **Step 3: Update footer**

Change help text in `draw_footer`:

```rust
let screen = match app.screen {
    Screen::Upstreams => "upstreams",
    Screen::Tools => "tools",
};
let help = format!("tab: screen ({screen})  j/k ↑↓: move  space/enter: toggle  q: quit");
let text = if app.status.is_empty() {
    help
} else {
    format!("{help}  |  {}", app.status)
};
```

If `app.screen == Screen::Tools && app.tool_rows.is_empty() && app.status.is_empty()`, use:

```rust
let text = "tab: screen (tools)  q: quit  |  no tools discovered yet".to_string();
```

- [ ] **Step 4: Run TUI tests and format**

Run:

```bash
cargo test --test tui_state_test
cargo fmt
```

Expected: PASS and formatting succeeds.

- [ ] **Step 5: Commit**

```bash
git add src/tui.rs tests/tui_state_test.rs
git commit -m "feat: render tool toggles in tui"
```

---

### Task 10: Full Verification and Docs

**Files:**
- Modify: `README.md`

- [ ] **Step 1: Update README**

Add to the MVP/status feature list:

```markdown
- TUI toggles for upstreams and individual tools;
```

Add a short section after `Run`:

```markdown
## TUI

```bash
cargo run -- tui --config ./config.yaml
```

Use `Tab` to switch between upstream and tool screens. Tool rows are populated from the last successful daemon discovery. Disabling a tool hides it from `tools/list` and rejects `tools/call` immediately; no reload is required.
```
```

Fix Markdown fence nesting manually so the README renders correctly.

- [ ] **Step 2: Run targeted tests**

Run:

```bash
cargo test --test storage_test --test tool_policy_test --test catalog_router_test --test registry_test --test reload_manager_test --test server_test --test tui_state_test
```

Expected: PASS.

- [ ] **Step 3: Run full test suite**

Run:

```bash
cargo test
```

Expected: PASS.

- [ ] **Step 4: Run formatting check**

Run:

```bash
cargo fmt --check
```

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add README.md
git commit -m "docs: describe tool toggles"
```

If `cargo fmt` changed files not yet committed from earlier tasks, include those exact files in the relevant earlier task commit before this docs commit.

---

## Self-Review Checklist

- Spec coverage:
  - SQLite tables: Task 1.
  - Policy helper module: Task 2.
  - Shared exposed-name/rewrite behavior: Task 3.
  - Discovery known-tools recording: Task 4.
  - Hot reload known-tools recording: Task 4 covers the shared `discover_upstream` path; Task 5 documents this boundary in reload tests.
  - Dynamic `tools/list` and `tools/call` filtering: Task 6.
  - Two-screen TUI and toggles: Tasks 7-9.
  - Tests and docs: Task 10.
- Placeholder scan: no task contains `TBD`, `TODO`, or undefined follow-up work.
- Type consistency:
  - `ToolRow` belongs to `tool_policy`.
  - `ToolRowView`, `Screen`, and `TuiApp` belong to `tui`.
  - `server::app` has four arguments after Task 6: router, sessions, stats, storage path.
  - `record_known_tools` accepts `(String, Tool)` pairs, where `String` is original upstream name and `Tool.name` is exposed name.
