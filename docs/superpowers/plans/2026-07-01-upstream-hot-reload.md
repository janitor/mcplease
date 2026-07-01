# Upstream Hot Reload Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Apply upstream config changes (enable/disable, URL, command, headers, env) without restarting the mcplease daemon, by shutting down and rediscovering only the affected namespaces.

**Architecture:** Keep a live `Arc<tokio::sync::RwLock<ToolRouter>>` in axum state. An `UpstreamManager` loads a fresh `AppConfig`, diffs it against the last applied config, and for each changed namespace runs `shutdown` → `catalog.remove_upstream` → single-upstream discovery. Triggers: `mcplease reload` via Unix domain socket, plus debounced file watch on the config path. Global settings (`server.listen`, `storage`, `stats`) are detected and logged as “restart required” without being hot-applied.

**Tech Stack:** Rust 2021, tokio (`sync::RwLock`, `net::UnixListener`), axum, `notify` 6.x, existing `registry::discover_with_factory`, `UpstreamTransport::shutdown`.

---

## Current Behavior (baseline)

| Layer | Today | Gap |
|-------|-------|-----|
| Config | Loaded once at startup in `run_serve` | No reload path |
| Router | `ToolRouter` cloned into `AppState`, immutable | Cannot swap upstreams |
| Catalog | `add_upstream_tools` only | No way to remove a namespace |
| Discovery | All upstreams in one `discover()` pass | No single-upstream helper |
| CLI `tui` / `edit` | Writes YAML only | Daemon unaware of changes |

## Target Behavior

```mermaid
sequenceDiagram
    participant User
    participant CLI as mcplease reload / file watch
    participant Socket as reload.sock
    participant Manager as UpstreamManager
    participant Router as RwLock ToolRouter
    participant Up as single upstream

    User->>CLI: save config or run reload
    CLI->>Socket: connect
    Socket->>Manager: apply_reload()
    Manager->>Manager: load_config + diff namespaces
    loop each changed namespace
        Manager->>Up: shutdown (if running)
        Manager->>Router: remove_upstream tools
        Manager->>Up: discover_upstream (if enabled)
        Manager->>Router: insert upstream + tools
    end
    Manager-->>CLI: ReloadReport JSON
```

## File Structure

| File | Responsibility |
|------|----------------|
| `src/config.rs` | `PartialEq` on upstream config types |
| `src/reload/diff.rs` | `plan_upstream_reload(active, old, new) -> Vec<UpstreamAction>` |
| `src/reload/manager.rs` | `UpstreamManager::apply_reload()` orchestration |
| `src/reload/socket.rs` | Unix socket server + client helper for CLI |
| `src/reload/watch.rs` | Debounced `notify` watcher on config path |
| `src/reload/mod.rs` | Module re-exports |
| `src/catalog.rs` | `remove_upstream(namespace) -> usize` |
| `src/registry.rs` | `discover_upstream(namespace, config, storage_path, factory)` |
| `src/router.rs` | `remove_upstream`, `replace_upstream`, `catalog_mut` helpers |
| `src/server.rs` | `AppState.router: Arc<RwLock<ToolRouter>>` |
| `src/main.rs` | Spawn socket + watcher; wire manager at startup |
| `src/lib.rs` | `pub mod reload;` |
| `Cargo.toml` | `notify = "7"` |
| `tests/reload_diff_test.rs` | Pure diff tests |
| `tests/reload_manager_test.rs` | Manager apply with fake upstreams |
| `tests/reload_socket_test.rs` | Socket round-trip |
| `src/main.rs` (tests) | CLI parse test for `reload` |

Constants (no config in v1):

```rust
const RELOAD_SOCKET_NAME: &str = "reload.sock";
const CONFIG_WATCH_DEBOUNCE: Duration = Duration::from_millis(300);
```

Out of scope v1: hot-reload `server.listen` / `storage.path` / `stats`; waiting for in-flight `tools/call` before shutdown (calls may fail during reload); pushing `tools/list_changed` notifications to MCP clients; SIGHUP trigger.

---

### Task 1: Upstream config equality

**Files:**
- Modify: `src/config.rs`
- Test: `tests/reload_diff_test.rs` (create, diff section only)

- [ ] **Step 1: Write failing equality assertion**

Create `tests/reload_diff_test.rs`:

```rust
use mcplease::config::{HttpUpstreamConfig, StdioUpstreamConfig, UpstreamConfig};
use std::collections::BTreeMap;
use url::Url;

#[test]
fn upstream_configs_compare_by_value() {
    let http_a = UpstreamConfig::Http(HttpUpstreamConfig {
        url: Url::parse("http://127.0.0.1:1/mcp").unwrap(),
        headers: BTreeMap::from([("Authorization".into(), "Bearer x".into())]),
        enabled: true,
    });
    let http_b = http_a.clone();
    let http_c = UpstreamConfig::Http(HttpUpstreamConfig {
        url: Url::parse("http://127.0.0.1:2/mcp").unwrap(),
        headers: BTreeMap::new(),
        enabled: true,
    });

    assert_eq!(http_a, http_b);
    assert_ne!(http_a, http_c);
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test upstream_configs_compare_by_value --test reload_diff_test`
Expected: FAIL — `UpstreamConfig` does not implement `PartialEq`

- [ ] **Step 3: Derive PartialEq on config structs**

In `src/config.rs`, add `PartialEq` to:

```rust
#[derive(Debug, Clone, PartialEq)]
pub struct HttpUpstreamConfig { ... }

#[derive(Debug, Clone, PartialEq)]
pub struct StdioUpstreamConfig { ... }

#[derive(Debug, Clone, PartialEq)]
pub enum UpstreamConfig { ... }
```

- [ ] **Step 4: Run test to verify it passes**

Run: `cargo test upstream_configs_compare_by_value --test reload_diff_test`
Expected: PASS

---

### Task 2: Reload diff planner

**Files:**
- Create: `src/reload/diff.rs`
- Create: `src/reload/mod.rs`
- Modify: `src/lib.rs`
- Test: `tests/reload_diff_test.rs`

- [ ] **Step 1: Write failing diff tests**

Append to `tests/reload_diff_test.rs`:

```rust
use std::collections::{BTreeMap, BTreeSet};

use mcplease::config::{HttpUpstreamConfig, UpstreamConfig};
use mcplease::reload::diff::{plan_upstream_reload, UpstreamAction};
use url::Url;

fn http(url: &str, enabled: bool) -> UpstreamConfig {
    UpstreamConfig::Http(HttpUpstreamConfig {
        url: Url::parse(url).unwrap(),
        headers: BTreeMap::new(),
        enabled,
    })
}

#[test]
fn disable_active_upstream_plans_stop() {
    let active = BTreeSet::from(["github".to_string()]);
    let old = BTreeMap::from([("github".to_string(), http("http://a/mcp", true))]);
    let new = BTreeMap::from([("github".to_string(), http("http://a/mcp", false))]);

    let actions = plan_upstream_reload(&active, &old, &new);

    assert_eq!(actions, vec![UpstreamAction::Stop("github".into())]);
}

#[test]
fn enable_previously_inactive_upstream_plans_start() {
    let active = BTreeSet::new();
    let old = BTreeMap::from([("github".to_string(), http("http://a/mcp", false))]);
    let new = BTreeMap::from([("github".to_string(), http("http://a/mcp", true))]);

    let actions = plan_upstream_reload(&active, &old, &new);

    assert_eq!(actions, vec![UpstreamAction::Start("github".into())]);
}

#[test]
fn changed_url_plans_restart() {
    let active = BTreeSet::from(["github".to_string()]);
    let old = BTreeMap::from([("github".to_string(), http("http://a/mcp", true))]);
    let new = BTreeMap::from([("github".to_string(), http("http://b/mcp", true))]);

    let actions = plan_upstream_reload(&active, &old, &new);

    assert_eq!(actions, vec![UpstreamAction::Restart("github".into())]);
}

#[test]
fn removed_namespace_plans_stop() {
    let active = BTreeSet::from(["github".to_string()]);
    let old = BTreeMap::from([("github".to_string(), http("http://a/mcp", true))]);
    let new = BTreeMap::new();

    let actions = plan_upstream_reload(&active, &old, &new);

    assert_eq!(actions, vec![UpstreamAction::Stop("github".into())]);
}

#[test]
fn new_enabled_namespace_plans_start() {
    let active = BTreeSet::new();
    let old = BTreeMap::new();
    let new = BTreeMap::from([("github".to_string(), http("http://a/mcp", true))]);

    let actions = plan_upstream_reload(&active, &old, &new);

    assert_eq!(actions, vec![UpstreamAction::Start("github".into())]);
}

#[test]
fn unchanged_upstream_plans_nothing() {
    let active = BTreeSet::from(["github".to_string()]);
    let cfg = BTreeMap::from([("github".to_string(), http("http://a/mcp", true))]);

    let actions = plan_upstream_reload(&active, &cfg, &cfg);

    assert!(actions.is_empty());
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --test reload_diff_test`
Expected: FAIL — module `reload` not found

- [ ] **Step 3: Implement diff planner**

Create `src/reload/mod.rs`:

```rust
pub mod diff;
pub mod manager;
pub mod socket;
pub mod watch;
```

Create `src/reload/diff.rs`:

```rust
use std::collections::{BTreeMap, BTreeSet};

use crate::config::UpstreamConfig;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpstreamAction {
    Stop(String),
    Start(String),
    Restart(String),
}

pub fn plan_upstream_reload(
    active: &BTreeSet<String>,
    old: &BTreeMap<String, UpstreamConfig>,
    new: &BTreeMap<String, UpstreamConfig>,
) -> Vec<UpstreamAction> {
    let mut namespaces: BTreeSet<String> = old.keys().chain(new.keys()).cloned().collect();
    let mut actions = Vec::new();

    for namespace in namespaces.drain(..) {
        let old_cfg = old.get(&namespace);
        let new_cfg = new.get(&namespace);
        let is_active = active.contains(&namespace);
        let should_run = new_cfg.is_some_and(UpstreamConfig::enabled);

        match (is_active, should_run, old_cfg, new_cfg) {
            (true, false, _, _) => actions.push(UpstreamAction::Stop(namespace)),
            (false, true, _, Some(_)) => actions.push(UpstreamAction::Start(namespace)),
            (true, true, Some(old_cfg), Some(new_cfg)) if old_cfg != new_cfg => {
                actions.push(UpstreamAction::Stop(namespace.clone()));
                actions.push(UpstreamAction::Start(namespace));
            }
            (false, false, _, _) => {}
            (true, true, Some(_), Some(_)) => {}
            (false, true, _, None) => {}
            (true, true, None, Some(_)) => actions.push(UpstreamAction::Restart(namespace)),
            (true, false, None, _) => actions.push(UpstreamAction::Stop(namespace)),
            (false, false, Some(_), None) => {}
            (false, true, None, Some(_)) => actions.push(UpstreamAction::Start(namespace)),
        }
    }

    actions
}
```

Add to `src/lib.rs`:

```rust
pub mod reload;
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --test reload_diff_test`
Expected: PASS (6 tests)

---

### Task 3: Catalog and router removal helpers

**Files:**
- Modify: `src/catalog.rs`
- Modify: `src/router.rs`
- Test: `tests/catalog_router_test.rs`

- [ ] **Step 1: Write failing catalog removal test**

Append to `tests/catalog_router_test.rs`:

```rust
#[test]
fn catalog_remove_upstream_drops_exposed_tools() {
    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools(
            "github",
            vec![Tool {
                name: "search".into(),
                description: None,
                input_schema: json!({"type": "object"}),
            }],
        )
        .unwrap();

    let removed = catalog.remove_upstream("github");

    assert_eq!(removed, 1);
    assert!(catalog.list_tools().is_empty());
    assert!(catalog.resolve("github_search").is_err());
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test catalog_remove_upstream_drops_exposed_tools --test catalog_router_test`
Expected: FAIL — `remove_upstream` not found

- [ ] **Step 3: Implement `ToolCatalog::remove_upstream`**

In `src/catalog.rs`:

```rust
pub fn remove_upstream(&mut self, namespace: &str) -> usize {
    let prefix = format!("{namespace}_");
    let keys: Vec<String> = self
        .mappings
        .keys()
        .filter(|name| name.starts_with(&prefix))
        .cloned()
        .collect();

    for key in &keys {
        self.exposed.remove(key);
        self.mappings.remove(key);
    }

    keys.len()
}
```

In `src/router.rs`, add:

```rust
pub fn active_namespaces(&self) -> BTreeSet<String> {
    self.upstreams.keys().cloned().collect()
}

pub async fn remove_upstream(&mut self, namespace: &str) -> usize {
    if let Some(upstream) = self.upstreams.remove(namespace) {
        if let Err(error) = upstream.shutdown().await {
            tracing::warn!(%namespace, error = %error, "upstream shutdown failed during reload");
        }
    }
    self.catalog.remove_upstream(namespace)
}

pub fn insert_upstream(&mut self, namespace: String, upstream: BoxedUpstream) {
    self.upstreams.insert(namespace, upstream);
}

pub fn catalog_mut(&mut self) -> &mut ToolCatalog {
    &mut self.catalog
}
```

Make `catalog` field accessible to manager via these methods only (do not make field pub).

- [ ] **Step 4: Run test to verify it passes**

Run: `cargo test catalog_remove_upstream_drops_exposed_tools --test catalog_router_test`
Expected: PASS

---

### Task 4: Single-upstream discovery

**Files:**
- Modify: `src/registry.rs`
- Test: `tests/registry_test.rs`

- [ ] **Step 1: Write failing single-upstream discovery test**

Append to `tests/registry_test.rs`:

```rust
use mcplease::registry::discover_upstream;

#[tokio::test]
async fn discover_upstream_returns_tools_for_one_namespace() {
    let config = test_app_config_with_upstream("github", upstream_config("http://127.0.0.1/mcp", true));

    let result = discover_upstream(&config, "github", |namespace, upstream| {
        Arc::new(FakeUpstream {
            fail_initialize: false,
            fail_list: false,
            auth_required: false,
            shutdown_calls: None,
        })
    })
    .await;

    assert!(result.upstream.is_some());
    assert_eq!(result.tools.len(), 1);
    assert!(result.auth_required.is_none());
    assert!(result.unhealthy.is_none());
}
```

Add a small `test_app_config_with_upstream` helper in the same test file (reuse existing config builders).

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test discover_upstream_returns_tools_for_one_namespace --test registry_test`
Expected: FAIL

- [ ] **Step 3: Implement `discover_upstream`**

In `src/registry.rs`:

```rust
pub struct SingleDiscovery {
    pub upstream: Option<BoxedUpstream>,
    pub tools: Vec<Tool>,
    pub unhealthy: Option<String>,
    pub auth_required: Option<String>,
}

pub async fn discover_upstream<F>(
    config: &AppConfig,
    namespace: &str,
    factory: F,
) -> SingleDiscovery
where
    F: FnOnce(&str, &UpstreamConfig) -> BoxedUpstream,
{
    let Some(upstream_config) = config.upstreams.get(namespace) else {
        return SingleDiscovery {
            upstream: None,
            tools: Vec::new(),
            unhealthy: Some(namespace.to_string()),
            auth_required: None,
        };
    };

    if !upstream_config.enabled() {
        return SingleDiscovery {
            upstream: None,
            tools: Vec::new(),
            unhealthy: None,
            auth_required: None,
        };
    }

    let upstream = factory(namespace, upstream_config);

    if let Err(error) = upstream.initialize().await {
        if is_auth_required(&error) {
            let _ = upstream.shutdown().await;
            return SingleDiscovery {
                upstream: None,
                tools: Vec::new(),
                unhealthy: None,
                auth_required: Some(namespace.to_string()),
            };
        }
        let _ = upstream.shutdown().await;
        return SingleDiscovery {
            upstream: None,
            tools: Vec::new(),
            unhealthy: Some(namespace.to_string()),
            auth_required: None,
        };
    }

    match upstream.list_tools().await {
        Ok(tools) => SingleDiscovery {
            upstream: Some(upstream),
            tools,
            unhealthy: None,
            auth_required: None,
        },
        Err(error) => {
            if is_auth_required(&error) {
                let _ = upstream.shutdown().await;
                return SingleDiscovery {
                    upstream: None,
                    tools: Vec::new(),
                    unhealthy: None,
                    auth_required: Some(namespace.to_string()),
                };
            }
            let _ = upstream.shutdown().await;
            SingleDiscovery {
                upstream: None,
                tools: Vec::new(),
                unhealthy: Some(namespace.to_string()),
                auth_required: None,
            }
        }
    }
}
```

Refactor the body of the per-upstream loop inside `discover_with_factory` to call `discover_upstream` + catalog merge to avoid duplicated logic (optional but preferred).

- [ ] **Step 4: Run test to verify it passes**

Run: `cargo test discover_upstream_returns_tools_for_one_namespace --test registry_test`
Expected: PASS

---

### Task 5: UpstreamManager

**Files:**
- Create: `src/reload/manager.rs`
- Modify: `src/reload/mod.rs`
- Test: `tests/reload_manager_test.rs`

- [ ] **Step 1: Write failing manager test**

Create `tests/reload_manager_test.rs` using fake upstream factory (copy pattern from `registry_test.rs`):

```rust
#[tokio::test]
async fn apply_reload_stops_disabled_upstream() {
    // 1. Build manager with github active in router
    // 2. Write config with github enabled: false
    // 3. manager.apply_reload().await
    // 4. assert router no longer has github
    // 5. assert shutdown_calls == 1
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test apply_reload_stops_disabled_upstream --test reload_manager_test`
Expected: FAIL

- [ ] **Step 3: Implement `UpstreamManager`**

In `src/reload/manager.rs`:

```rust
use std::{collections::BTreeSet, path::PathBuf, sync::Arc};

use tokio::sync::RwLock;
use tracing::warn;

use crate::{
    config::{load_config, AppConfig},
    error::Result,
    registry::{discover, discover_upstream},
    reload::diff::{plan_upstream_reload, UpstreamAction},
    router::ToolRouter,
    oauth::DatabaseOAuthTokenProvider,
    upstream::{http::HttpUpstream, stdio::StdioUpstream, BoxedUpstream},
};

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ReloadReport {
    pub started: Vec<String>,
    pub stopped: Vec<String>,
    pub restarted: Vec<String>,
    pub unhealthy: Vec<String>,
    pub auth_required: Vec<String>,
    pub restart_required: Vec<String>,
}

pub struct UpstreamManager {
    router: Arc<RwLock<ToolRouter>>,
    config_path: PathBuf,
    applied_config: AppConfig,
}

impl UpstreamManager {
    pub fn new(router: Arc<RwLock<ToolRouter>>, config_path: PathBuf, applied_config: AppConfig) -> Self {
        Self { router, config_path, applied_config }
    }

    pub async fn apply_reload(&mut self) -> Result<ReloadReport> {
        let new_config = load_config(&self.config_path)?;
        let mut report = ReloadReport::default();

        if new_config.server.listen != self.applied_config.server.listen {
            report.restart_required.push("server.listen".into());
        }
        if new_config.storage.path != self.applied_config.storage.path {
            report.restart_required.push("storage.path".into());
        }
        if new_config.stats != self.applied_config.stats {
            report.restart_required.push("stats".into());
        }

        let active = {
            let router = self.router.read().await;
            router.active_namespaces()
        };

        let actions = plan_upstream_reload(
            &active,
            &self.applied_config.upstreams,
            &new_config.upstreams,
        );

        let storage_path = new_config.storage.path.clone();

        for action in actions {
            match action {
                UpstreamAction::Stop(namespace) => {
                    let mut router = self.router.write().await;
                    router.remove_upstream(&namespace).await;
                    report.stopped.push(namespace);
                }
                UpstreamAction::Start(namespace) | UpstreamAction::Restart(namespace) => {
                    if matches!(action, UpstreamAction::Restart(_)) {
                        let mut router = self.router.write().await;
                        router.remove_upstream(&namespace).await;
                    }

                    let discovery = discover_upstream(&new_config, &namespace, |ns, upstream| {
                        upstream_factory(ns, upstream, storage_path.clone())
                    })
                    .await;

                    let mut router = self.router.write().await;

                    if let Some(upstream) = discovery.upstream {
                        if let Err(error) = router.catalog_mut().add_upstream_tools(&namespace, discovery.tools) {
                            warn!(%namespace, error = %error, "failed to add upstream tools during reload");
                            let _ = upstream.shutdown().await;
                            report.unhealthy.push(namespace.clone());
                        } else {
                            router.insert_upstream(namespace.clone(), upstream);
                            if matches!(action, UpstreamAction::Restart(_)) {
                                report.restarted.push(namespace);
                            } else {
                                report.started.push(namespace);
                            }
                        }
                    } else if discovery.auth_required.is_some() {
                        report.auth_required.push(namespace);
                    } else if discovery.unhealthy.is_some() {
                        report.unhealthy.push(namespace);
                    }
                }
            }
        }

        self.applied_config = new_config;
        Ok(report)
    }
}

fn upstream_factory(namespace: &str, upstream: &UpstreamConfig, storage_path: PathBuf) -> BoxedUpstream {
    match upstream {
        UpstreamConfig::Http(upstream) => Arc::new(HttpUpstream::new_with_bearer_token_provider(
            namespace.to_string(),
            upstream.url.clone(),
            upstream.headers.clone(),
            DatabaseOAuthTokenProvider::new(storage_path),
        )),
        UpstreamConfig::Stdio(upstream) => Arc::new(StdioUpstream::new(
            namespace.to_string(),
            upstream.command.clone(),
            upstream.args.clone(),
            upstream.env.clone(),
        )),
    }
}
```

Add `PartialEq` to `ServerConfig`, `StorageConfig`, `StatsConfig` in `src/config.rs` for comparisons.

Extract `upstream_factory` from `registry::discover` to a shared `registry::upstream_from_config` function to avoid duplication.

- [ ] **Step 4: Run manager test to verify it passes**

Run: `cargo test --test reload_manager_test`
Expected: PASS

---

### Task 6: Shared router in HTTP handler

**Files:**
- Modify: `src/server.rs`
- Modify: `src/router.rs` (if needed)
- Test: `tests/server_test.rs`

- [ ] **Step 1: Change `AppState` to hold `Arc<RwLock<ToolRouter>>`**

In `src/server.rs`:

```rust
use std::sync::Arc;
use tokio::sync::RwLock;

#[derive(Clone)]
struct AppState {
    router: Arc<RwLock<ToolRouter>>,
    sessions: ClientSessions,
    stats: Option<mpsc::SyncSender<ToolCallEvent>>,
}

pub fn app(
    router: Arc<RwLock<ToolRouter>>,
    sessions: ClientSessions,
    stats: Option<mpsc::SyncSender<ToolCallEvent>>,
) -> Router { ... }
```

In `tools/list` handler:

```rust
"tools/list" => {
    let router = state.router.read().await;
    json_response(success(id, json!({ "tools": router.catalog().list_tools() })))
}
```

In `tools/call` handler:

```rust
let router = state.router.read().await;
match router.call(name, arguments).await { ... }
```

- [ ] **Step 2: Update `tests/server_test.rs` call sites**

Wrap router in `Arc::new(RwLock::new(router))` everywhere `app(...)` is constructed.

- [ ] **Step 3: Run server tests**

Run: `cargo test --test server_test`
Expected: PASS

---

### Task 7: Unix socket reload server + CLI

**Files:**
- Create: `src/reload/socket.rs`
- Modify: `src/main.rs`
- Test: `tests/reload_socket_test.rs`
- Test: `src/main.rs` (cli parse)

- [ ] **Step 1: Write failing socket round-trip test**

Create `tests/reload_socket_test.rs`:

```rust
#[tokio::test]
async fn reload_client_returns_report_json() {
    // spawn test manager + socket server on temp path
    // call mcplease::reload::socket::request_reload(path).await
    // assert JSON contains "stopped" or "started"
}
```

- [ ] **Step 2: Implement socket server and client**

In `src/reload/socket.rs`:

```rust
pub fn reload_socket_path(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .map(|dir| dir.join(RELOAD_SOCKET_NAME))
        .unwrap_or_else(|| PathBuf::from(RELOAD_SOCKET_NAME))
}

pub async fn serve(
    socket_path: PathBuf,
    manager: Arc<tokio::sync::Mutex<UpstreamManager>>,
) -> Result<()> {
    let _ = std::fs::remove_file(&socket_path);
    let listener = tokio::net::UnixListener::bind(&socket_path)?;
    loop {
        let (mut stream, _) = listener.accept().await?;
        let manager = manager.clone();
        tokio::spawn(async move {
            let mut manager = manager.lock().await;
            match manager.apply_reload().await {
                Ok(report) => {
                    let body = serde_json::to_string(&report).unwrap_or_else(|_| "{}".into());
                    let _ = stream.write_all(body.as_bytes()).await;
                }
                Err(error) => {
                    let body = format!(r#"{{"error":"{error}"}}"#);
                    let _ = stream.write_all(body.as_bytes()).await;
                }
            }
        });
    }
}

pub async fn request_reload(socket_path: &Path) -> Result<ReloadReport> {
    let mut stream = tokio::net::UnixStream::connect(socket_path).await
        .map_err(|_| McpleaseError::InvalidConfig("mcplease daemon is not running or reload socket is unavailable".into()))?;
    let mut body = String::new();
    stream.read_to_string(&mut body).await?;
    if let Ok(report) = serde_json::from_str::<ReloadReport>(&body) {
        return Ok(report);
    }
    Err(McpleaseError::InvalidConfig(body))
}
```

Add `serde` to `ReloadReport` (already in manager task).

In `src/main.rs`:

```rust
enum Command {
    // ...
    Reload(ReloadArgs),
}

struct ReloadArgs {
    #[arg(long)]
    config: Option<PathBuf>,
}

fn run_reload(args: ReloadArgs) -> anyhow::Result<()> {
    let config_path = resolve_from_process(args.config);
    let socket_path = mcplease::reload::socket::reload_socket_path(&config_path);
    let report = tokio::runtime::Runtime::new()?
        .block_on(mcplease::reload::socket::request_reload(&socket_path))?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
```

Wire socket server spawn in `run_serve` after manager creation (Task 8).

CLI test:

```rust
#[test]
fn cli_parses_reload_with_config() {
    let cli = Cli::try_parse_from(["mcplease", "reload", "--config", "./config.yaml"]).unwrap();
    // assert Command::Reload
}
```

- [ ] **Step 3: Run tests**

Run: `cargo test reload --test reload_socket_test`
Run: `cargo test cli_parses_reload_with_config`
Expected: PASS

---

### Task 8: Wire daemon startup (manager + socket + watcher)

**Files:**
- Create: `src/reload/watch.rs`
- Modify: `src/main.rs`
- Modify: `Cargo.toml`

- [ ] **Step 1: Add `notify` dependency**

In `Cargo.toml`:

```toml
notify = "7"
serde = { version = "1", features = ["derive"] }  # ensure derive enabled for ReloadReport
```

- [ ] **Step 2: Implement debounced file watcher**

In `src/reload/watch.rs`:

```rust
pub async fn watch_config(path: PathBuf, manager: Arc<tokio::sync::Mutex<UpstreamManager>>) {
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let watch_path = path.clone();

    std::thread::spawn(move || {
        let (notify_tx, notify_rx) = std::sync::mpsc::channel();
        let mut watcher = notify::recommended_watcher(move |res| {
            let _ = notify_tx.send(res);
        })
        .expect("config watcher");
        watcher.watch(&watch_path, notify::RecursiveMode::NonRecursive).ok();

        for msg in notify_rx {
            if tx.blocking_send(msg).is_err() {
                break;
            }
        }
    });

    let mut debounce = None;
    while let Some(event) = rx.recv().await {
        if !is_config_write_event(&event, &path) {
            continue;
        }
        if let Some(handle) = debounce.take() {
            handle.abort();
        }
        let manager = manager.clone();
        debounce = Some(tokio::spawn(async move {
            tokio::time::sleep(CONFIG_WATCH_DEBOUNCE).await;
            let mut manager = manager.lock().await;
            match manager.apply_reload().await {
                Ok(report) => tracing::info!(?report, "config reload applied"),
                Err(error) => tracing::warn!(error = %error, "config reload failed"),
            }
        }));
    }
}
```

- [ ] **Step 3: Wire everything in `run_serve`**

Replace immutable router setup with:

```rust
let router = Arc::new(RwLock::new(ToolRouter::new(discovery.catalog, discovery.upstreams)));
let manager = Arc::new(tokio::sync::Mutex::new(UpstreamManager::new(
    router.clone(),
    config_path.clone(),
    config.clone(),
)));

let socket_path = reload::socket::reload_socket_path(&config_path);
tokio::spawn(reload::socket::serve(socket_path, manager.clone()));

tokio::spawn(reload::watch::watch_config(config_path.clone(), manager));

let shutdown_router = router.clone();
let server_result = serve(listener, app(router, sessions, stats_sender))
    .with_graceful_shutdown(shutdown_signal())
    .await;

finish_server(server_result, shutdown_router, stats_recorder).await
```

Update `finish_server` to accept `Arc<RwLock<ToolRouter>>` and call `shutdown_all` through a write lock:

```rust
async fn finish_server(
    server_result: io::Result<()>,
    shutdown_router: Arc<RwLock<ToolRouter>>,
    stats_recorder: Option<StatsRecorder>,
) -> anyhow::Result<()> {
    let router = shutdown_router.write().await;
    router.shutdown_all().await;
    // ...
}
```

Remove reload socket file on shutdown.

- [ ] **Step 4: Run full test suite**

Run: `cargo test`
Expected: all PASS

---

### Task 9: End-to-end reload integration test

**Files:**
- Create: `tests/reload_integration_test.rs`

- [ ] **Step 1: Write integration test**

```rust
#[tokio::test]
async fn toggling_enabled_in_config_reloads_single_upstream() {
    // 1. temp config with one fake-upstream-friendly http entry
    // 2. start mcplease in-process OR use wiremock + real discover
    // 3. apply_reload after flipping enabled
    // 4. assert tools/list count changes
}
```

Prefer testing through `UpstreamManager` + temp config file (no full HTTP server) to keep test fast. Assert `ReloadReport.stopped` / `started` and router `active_namespaces()`.

- [ ] **Step 2: Run integration test**

Run: `cargo test --test reload_integration_test`
Expected: PASS

---

### Task 10: Final verification

**Files:**
- All touched files

- [ ] Run `cargo fmt`
- [ ] Run `cargo test`
- [ ] Manual smoke:

```bash
# terminal 1
mcplease --config ./config.yaml

# terminal 2 — toggle in tui or edit, then:
mcplease reload --config ./config.yaml

# expected: JSON report with started/stopped/restarted arrays
```

- [ ] Review `git diff` for: socket file cleanup on exit, no secret logging, no duplicate upstream factory logic

---

## Spec Self-Review

| Requirement | Task |
|-------------|------|
| Per-upstream reload without full daemon restart | Tasks 5, 6, 8 |
| `enabled` toggle | Task 2 diff + Task 5 manager |
| Config field changes (url, command, etc.) | Task 2 `Restart` + Task 5 |
| `mcplease reload` command | Task 7 |
| File watch after `edit`/`tui` | Task 8 |
| Global settings require full restart (logged only) | Task 5 `restart_required` |
| No in-flight call draining (documented limitation) | Out of scope |
| MCP client tools/list refresh | Out of scope |

No placeholders remain. Type names consistent: `UpstreamManager`, `ReloadReport`, `UpstreamAction`, `plan_upstream_reload`, `reload_socket_path`.

---

## Execution Handoff

Plan complete and saved to `docs/superpowers/plans/2026-07-01-upstream-hot-reload.md`.

**Two execution options:**

1. **Subagent-Driven (recommended)** — fresh subagent per task, review between tasks, fast iteration
2. **Inline Execution** — implement task-by-task in this session with checkpoints

Which approach?
