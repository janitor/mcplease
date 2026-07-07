# Search Entrypoint Tool Surface Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make direct vs searchable MCP tool exposure depend on the HTTP entrypoint instead of config: `/mcp` remains direct/static and `/mcp/search` exposes the search gateway.

**Architecture:** Remove `tool_surface.mode` from config and always build the SQLite FTS tool-search index during daemon startup. Keep one shared `ToolRouter`, session store, stats recorder, storage path, and event hub, but route `/` and `/mcp` through `ToolSurface::Static` while routing `/mcp/search` through `ToolSurface::Search`. Hot reload continues rebuilding the same search index whenever the catalog changes, so `/mcp/search` stays consistent without a config flag.

**Tech Stack:** Rust 2021, Axum routing, `rusqlite` FTS5, existing `ToolRouter`, `ToolSurface`, `ToolSearchIndex`, reload manager, and MCP tests.

---

## File Structure

- Modify `src/config.rs`: remove `ToolSurfaceConfig`, `ToolSurfaceMode`, raw `tool_surface` parsing, and `AppConfig::tool_surface`.
- Modify `src/main.rs`: remove config-dependent surface selection; always create/rebuild `SqliteFtsToolSearchIndex`; pass a search index to `server::app` and `UpstreamManager`.
- Modify `src/server.rs`: change `app(...)` to receive `Option<Arc<dyn ToolSearchIndex>>` or `Arc<dyn ToolSearchIndex>` and build per-route state internally; `/` and `/mcp` use static mode, `/mcp/search` uses search mode for both GET SSE and POST JSON-RPC.
- Modify `src/reload/manager.rs`: keep optional search index support or simplify to a required index if all production and tests can cheaply provide one.
- Modify tests:
  - `tests/config_test.rs`
  - `tests/reload_socket_test.rs`
  - `tests/registry_test.rs`
  - `tests/http_integration_test.rs`
  - `tests/server_test.rs`
  - `tests/reload_manager_test.rs`
- Modify docs:
  - `README.md`
  - optionally update the old plan note in `docs/superpowers/plans/2026-07-07-tool-search-surface.md` only if it causes confusion; otherwise leave historical plans untouched.

---

### Task 1: Remove `tool_surface.mode` From Config

**Files:**
- Modify: `src/config.rs`
- Modify: `tests/config_test.rs`
- Modify: `tests/reload_socket_test.rs`
- Modify: `tests/registry_test.rs`
- Modify: `tests/http_integration_test.rs`

- [ ] **Step 1: Update config tests first**

In `tests/config_test.rs`, delete these tests:

```rust
#[test]
fn tool_surface_defaults_to_static() { ... }

#[test]
fn tool_surface_search_mode_can_be_configured() { ... }

#[test]
fn unknown_tool_surface_mode_is_rejected() { ... }
```

Then add this test near the other config-compatibility tests:

```rust
#[test]
fn legacy_tool_surface_section_is_ignored() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
tool_surface:
  mode: search
upstreams: {}
"#;

    let config = load_config_from_str(yaml, |_| None).unwrap();

    assert_eq!(config.version, 1);
    assert!(config.upstreams.is_empty());
}
```

This test preserves backward compatibility for users who already added the key; the setting no longer controls behavior, but its presence should not break config loading.

- [ ] **Step 2: Run tests to verify config type usage fails**

Run:

```bash
cargo test --test config_test legacy_tool_surface_section_is_ignored -q
cargo test --test registry_test -q
cargo test --test http_integration_test -q
cargo test --test reload_socket_test -q
```

Expected: at least the integration tests fail to compile because manual `AppConfig` initializers still include `tool_surface`, and `src/config.rs` still exposes config types that will be removed.

- [ ] **Step 3: Remove config types and raw parsing**

In `src/config.rs`:

Remove this field from `AppConfig`:

```rust
pub tool_surface: ToolSurfaceConfig,
```

Delete these public types:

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

Remove this field from `RawAppConfig`:

```rust
#[serde(default)]
tool_surface: RawToolSurfaceConfig,
```

Delete these raw parsing types:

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

Remove this mapping from `load_config_from_str`:

```rust
let tool_surface_mode = match raw.tool_surface.mode {
    RawToolSurfaceMode::Static => ToolSurfaceMode::Static,
    RawToolSurfaceMode::Search => ToolSurfaceMode::Search,
};
```

Remove this field from the returned `AppConfig`:

```rust
tool_surface: ToolSurfaceConfig {
    mode: tool_surface_mode,
},
```

Serde's default behavior ignores unknown YAML fields, so `legacy_tool_surface_section_is_ignored` should pass after this change.

- [ ] **Step 4: Remove manual test config fields**

In `tests/reload_socket_test.rs`, remove these imports:

```rust
ToolSurfaceConfig, ToolSurfaceMode,
```

Remove this field from `empty_config()`:

```rust
tool_surface: ToolSurfaceConfig {
    mode: ToolSurfaceMode::Static,
},
```

In `tests/registry_test.rs`, remove these imports:

```rust
ToolSurfaceConfig, ToolSurfaceMode,
```

Delete helper:

```rust
fn test_tool_surface_config() -> ToolSurfaceConfig {
    ToolSurfaceConfig {
        mode: ToolSurfaceMode::Static,
    }
}
```

Remove every manual initializer line:

```rust
tool_surface: test_tool_surface_config(),
```

In `tests/http_integration_test.rs`, remove these imports:

```rust
ToolSurfaceConfig, ToolSurfaceMode,
```

Remove both manual initializer blocks:

```rust
tool_surface: ToolSurfaceConfig {
    mode: ToolSurfaceMode::Static,
},
```

- [ ] **Step 5: Run config-related tests**

Run:

```bash
cargo test --test config_test -q
cargo test --test registry_test -q
cargo test --test http_integration_test -q
cargo test --test reload_socket_test -q
```

Expected: PASS for config/manual initializer cleanup. Main/server may still fail later because they still reference `ToolSurfaceMode`.

- [ ] **Step 6: Commit**

```bash
git add src/config.rs tests/config_test.rs tests/reload_socket_test.rs tests/registry_test.rs tests/http_integration_test.rs
git commit -m "refactor: remove tool surface config mode"
```

---

### Task 2: Route `/mcp/search` to Search Surface

**Files:**
- Modify: `src/server.rs`
- Modify: `tests/server_test.rs`
- Modify: `tests/http_integration_test.rs`

- [ ] **Step 1: Update server tests for entrypoint behavior**

In `tests/server_test.rs`, keep existing static tests using `test_app(router)` and direct `app(...)` calls for `/mcp`.

Replace `search_mode_tools_list_returns_only_gateway_tools` with this route-based test:

```rust
#[tokio::test]
async fn mcp_search_tools_list_returns_only_gateway_tools() {
    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("github", vec![tool("search"), tool("create_issue")])
        .unwrap();
    let router = ToolRouter::new(catalog, BTreeMap::new());

    let file = NamedTempFile::new().unwrap();
    let index = SqliteFtsToolSearchIndex::new(file.path().to_path_buf());
    let documents = router.catalog().search_documents();
    mcplease::tool_search::rebuild_tool_search_index(&index, &documents).unwrap();

    let response = app(
        Arc::new(RwLock::new(router)),
        ClientSessions::new(),
        None,
        Some(file.path().to_path_buf()),
        ClientEventHub::new(),
        Some(Arc::new(index)),
    )
    .oneshot(rpc_at("/mcp/search", "tools/list", json!({})))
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
```

Add this companion test to prove `/mcp` stays direct:

```rust
#[tokio::test]
async fn mcp_tools_list_remains_direct_when_search_index_exists() {
    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("github", vec![tool("search")])
        .unwrap();
    let router = ToolRouter::new(catalog, BTreeMap::new());

    let file = NamedTempFile::new().unwrap();
    let index = SqliteFtsToolSearchIndex::new(file.path().to_path_buf());

    let response = app(
        Arc::new(RwLock::new(router)),
        ClientSessions::new(),
        None,
        Some(file.path().to_path_buf()),
        ClientEventHub::new(),
        Some(Arc::new(index)),
    )
    .oneshot(rpc_at("/mcp", "tools/list", json!({})))
    .await
    .unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(value["result"]["tools"][0]["name"], "github_search");
}
```

Update search gateway tests to use `/mcp/search`:

```rust
rpc_at("/mcp/search", "tools/call", json!({
    "name": "mcplease_search_tools",
    "arguments": {"query": "find github repositories", "limit": 5}
}))
```

Do the same for `mcplease_describe_tools`, `mcplease_call_tool`, and `search_gateway_calls_are_recorded_in_stats`.

Update existing `test_app(router)` helper to call `app(..., None)` after the `app` signature changes.

- [ ] **Step 2: Run route tests to verify failure**

Run:

```bash
cargo test --test server_test mcp_search_tools_list_returns_only_gateway_tools -q
cargo test --test server_test mcp_tools_list_remains_direct_when_search_index_exists -q
```

Expected: FAIL to compile because `app` still takes `ToolSurface`, not an optional search index, and `/mcp/search` is not routed.

- [ ] **Step 3: Change `server::app` to create per-route state**

In `src/server.rs`, change imports to include `ToolSearchIndex`:

```rust
use crate::tool_search::ToolSearchIndex;
```

Change `app` signature from:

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

to:

```rust
pub fn app(
    router: Arc<RwLock<ToolRouter>>,
    sessions: ClientSessions,
    stats: Option<mpsc::SyncSender<ToolCallEvent>>,
    storage_path: Option<PathBuf>,
    events: ClientEventHub,
    search_index: Option<Arc<dyn ToolSearchIndex>>,
) -> Router {
```

Inside `app`, build two states:

```rust
let static_state = AppState {
    router: router.clone(),
    sessions: sessions.clone(),
    stats: stats.clone(),
    storage_path: storage_path.clone(),
    events: events.clone(),
    surface: ToolSurface::Static,
};

let search_surface = match search_index {
    Some(index) => ToolSurface::Search { index },
    None => ToolSurface::Static,
};

let search_state = AppState {
    router,
    sessions,
    stats,
    storage_path,
    events,
    surface: search_surface,
};
```

Change route setup to:

```rust
Router::new()
    .route("/", get(handle_mcp_get).post(handle_mcp_post))
    .route("/mcp", get(handle_mcp_get).post(handle_mcp_post))
    .with_state(static_state)
    .nest(
        "/mcp/search",
        Router::new()
            .route("/", get(handle_mcp_get).post(handle_mcp_post))
            .with_state(search_state),
    )
    .layer(CorsLayer::permissive())
```

If Axum nesting for exact `/mcp/search` produces redirect/slash behavior in tests, use two explicit route groups instead:

```rust
let static_routes = Router::new()
    .route("/", get(handle_mcp_get).post(handle_mcp_post))
    .route("/mcp", get(handle_mcp_get).post(handle_mcp_post))
    .with_state(static_state);

let search_routes = Router::new()
    .route("/mcp/search", get(handle_mcp_get).post(handle_mcp_post))
    .with_state(search_state);

static_routes.merge(search_routes).layer(CorsLayer::permissive())
```

Prefer the explicit `merge` form because the desired path is exactly `/mcp/search`.

- [ ] **Step 4: Update all `app(...)` call sites**

In `tests/server_test.rs`, replace `ToolSurface::Static` final args with `None`.

Replace search final args:

```rust
ToolSurface::Search {
    index: Arc::new(index),
}
```

with:

```rust
Some(Arc::new(index))
```

In `tests/http_integration_test.rs`, replace final `ToolSurface::Static` with `None`.

Production `src/main.rs` will be updated in Task 3.

- [ ] **Step 5: Run server tests**

Run:

```bash
cargo test --test server_test -q
cargo test --test http_integration_test -q
```

Expected: PASS after route wiring and call-site updates.

- [ ] **Step 6: Commit**

```bash
git add src/server.rs tests/server_test.rs tests/http_integration_test.rs
git commit -m "feat: expose search tool surface on mcp search endpoint"
```

---

### Task 3: Always Build Search Index on Startup

**Files:**
- Modify: `src/main.rs`
- Modify: `src/reload/manager.rs`
- Modify: `tests/reload_manager_test.rs`
- Modify: `tests/reload_socket_test.rs`

- [ ] **Step 1: Update `main.rs` expectations through compile**

Run:

```bash
cargo build
```

Expected: FAIL because `main.rs` still imports and uses `ToolSurfaceMode` and constructs `ToolSurface` from config.

- [ ] **Step 2: Simplify startup search index construction**

In `src/main.rs`, remove imports:

```rust
ToolSurfaceMode
ToolSurface
```

Keep imports:

```rust
tool_search::{rebuild_tool_search_index, SqliteFtsToolSearchIndex, ToolSearchIndex},
```

Replace this block:

```rust
let tool_search_index: Option<Arc<dyn ToolSearchIndex>> =
    if config.tool_surface.mode == ToolSurfaceMode::Search {
        let index = Arc::new(SqliteFtsToolSearchIndex::new(config.storage.path.clone()));
        {
            let router = router.read().await;
            rebuild_tool_search_index(index.as_ref(), &router.catalog().search_documents())?;
        }
        info!(
            path = %config.storage.path.display(),
            "tool search surface enabled"
        );
        Some(index)
    } else {
        None
    };
let tool_surface = match tool_search_index.clone() {
    Some(index) => ToolSurface::Search { index },
    None => ToolSurface::Static,
};
```

with:

```rust
let tool_search_index: Arc<dyn ToolSearchIndex> =
    Arc::new(SqliteFtsToolSearchIndex::new(config.storage.path.clone()));
{
    let router = router.read().await;
    rebuild_tool_search_index(tool_search_index.as_ref(), &router.catalog().search_documents())?;
}
debug!(
    path = %config.storage.path.display(),
    "tool search index rebuilt"
);
```

Pass `Some(tool_search_index.clone())` to `app(...)`:

```rust
app(
    router,
    sessions,
    stats_sender,
    Some(config.storage.path.clone()),
    events,
    Some(tool_search_index.clone()),
)
```

Pass `Some(tool_search_index)` to `UpstreamManager::new`.

- [ ] **Step 3: Keep reload manager optional for tests**

Leave `UpstreamManager` accepting `Option<Arc<dyn ToolSearchIndex>>`. Production always supplies `Some(...)`; existing tests that pass `None` still cover non-search reload behavior.

No code change is required in `src/reload/manager.rs` if Task 2 did not alter it.

- [ ] **Step 4: Run startup/reload compile checks**

Run:

```bash
cargo build
cargo test --test reload_manager_test -q
cargo test --test reload_socket_test -q
```

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/main.rs src/reload/manager.rs tests/reload_manager_test.rs tests/reload_socket_test.rs
git commit -m "refactor: always maintain tool search index"
```

---

### Task 4: Update CLI and Docs for Entrypoint-Based Mode

**Files:**
- Modify: `README.md`
- Modify: `tests/cli_test.rs` only if help text assertions need adjustment

- [ ] **Step 1: Update README tool search section**

Replace the current config-based section:

```markdown
By default, `mcplease` exposes every discovered upstream tool through `tools/list`.
For large tool catalogs, enable search mode to expose a small gateway surface instead:

```yaml
tool_surface:
  mode: search
```
```

with:

```markdown
By default, `mcplease` exposes every discovered upstream tool through `tools/list` on `/mcp`.
For large tool catalogs, point clients at `/mcp/search` to expose a small gateway surface instead:

```text
http://127.0.0.1:7331/mcp/search
```
```

Keep the gateway tool list:

```markdown
Search mode exposes:

- `mcplease_search_tools`: search the hidden tool catalog and return compact candidates.
- `mcplease_describe_tools`: return full definitions and input schemas for exact tool names.
- `mcplease_call_tool`: call a real upstream tool by exact exposed name.
```

Update backend wording:

```markdown
The search backend is internal. It uses the local SQLite storage database with FTS5/BM25 and rebuilds the index after startup discovery and hot reload.
```

Keep the CLI inspection command:

```bash
mcplease call tool-search --query "github repositories"
```

- [ ] **Step 2: Search for stale docs/config references**

Run:

```bash
rg -n "tool_surface|mode: search|ToolSurfaceMode|/mcp/search|mcplease_search_tools" README.md src tests docs/superpowers/plans
```

Expected:
- `tool_surface` should only appear in historical plan docs if those are left untouched.
- `ToolSurfaceMode` should not appear in `src` or `tests`.
- `/mcp/search` should appear in README and server tests.

- [ ] **Step 3: Run docs-adjacent tests**

Run:

```bash
cargo test --test cli_test -q
```

Expected: PASS.

- [ ] **Step 4: Commit**

```bash
git add README.md tests/cli_test.rs
git commit -m "docs: describe search endpoint tool surface"
```

---

### Task 5: Full Verification and Push

**Files:**
- No source edits expected unless verification catches an issue.

- [ ] **Step 1: Format**

Run:

```bash
cargo fmt
```

Expected: no output.

- [ ] **Step 2: Run focused tests**

Run:

```bash
cargo test --test config_test -q
cargo test --test server_test -q
cargo test --test reload_manager_test -q
cargo test --test cli_test -q
```

Expected: PASS.

- [ ] **Step 3: Run full test suite**

Run:

```bash
cargo test
```

Expected: PASS. The existing `tests/tui_state_test.rs` unused-import warning may still appear unless separately fixed.

- [ ] **Step 4: Check final diff and status**

Run:

```bash
git status --short --branch
git log --oneline --decorate -5
```

Expected: working tree clean after commits; branch ahead of `origin/main` if not pushed yet.

- [ ] **Step 5: Push if working on `main`**

If implementation is happening directly on `main` and tests pass:

```bash
git push origin main
```

Expected: push succeeds. If SSH auth fails, report the exact error and leave the local commits intact.

---

## Self-Review Notes

- Requirement coverage: `/mcp` remains old direct mode; `/mcp/search` becomes the search gateway mode; config setting is removed and ignored if present as a legacy unknown field.
- Index lifecycle: production always builds the FTS index at startup and passes it to reload manager, so `/mcp/search` works without config.
- Compatibility: existing clients on `/mcp` continue seeing all direct tools. Clients opt into reduced-context behavior only by changing endpoint URL.
- Main risk: exact Axum route matching for `/mcp/search`; Task 2 explicitly prefers `merge` with an exact route over `nest` to avoid slash redirect behavior.
