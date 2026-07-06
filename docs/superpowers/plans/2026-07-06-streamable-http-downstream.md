# Streamable HTTP Downstream (MVP) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add MCP 2025-06-18 Streamable HTTP downstream support (GET SSE) and push `notifications/tools/list_changed` to connected clients after upstream reload.

**Architecture:** Introduce a `ClientEventHub` that tracks open GET SSE streams keyed by `Mcp-Session-Id`. The existing POST handlers stay JSON-first for compatibility. After `UpstreamManager::apply_reload` changes the tool catalog, the hub broadcasts a JSON-RPC notification on every live SSE stream. Reload manager receives the hub via constructor injection from `main.rs`.

**Tech Stack:** Rust 2021, axum 0.7 (`axum::response::sse`), tokio broadcast channels, existing `ClientSessions`.

**Spec references:**
- [Transports — Streamable HTTP](https://modelcontextprotocol.io/specification/2025-06-18/basic/transports)
- [Tools — List Changed Notification](https://modelcontextprotocol.io/specification/2025-06-18/server/tools)

**Out of scope for this plan (follow-up PR):**
- POST responses as SSE (`text/event-stream`)
- `Last-Event-ID` resumability
- `DELETE` session termination on downstream
- `MCP-Protocol-Version` validation on inbound requests
- Protocol version negotiation
- `Origin` header validation

**Branch:** `streamable-http-downstream` off `mcp-spec-compliance` (or `main` after merge).

---

## File map

| File | Responsibility |
|------|----------------|
| `src/client_events.rs` | SSE subscriber registry, broadcast notifications |
| `src/session.rs` | Extend sessions with `touch(session_id)` for GET keepalive |
| `src/server.rs` | GET SSE handler, wire hub into `AppState`, unify `/` and `/mcp` routes |
| `src/reload/manager.rs` | Notify hub after catalog-changing reload |
| `src/main.rs` | Construct hub, pass into `app()` and `UpstreamManager` |
| `src/lib.rs` | Export `client_events` module |
| `tests/client_events_test.rs` | Unit tests for hub |
| `tests/server_test.rs` | Integration tests for GET SSE + notification delivery |

---

### Task 1: Client event hub

**Files:**
- Create: `src/client_events.rs`
- Modify: `src/lib.rs`
- Test: `tests/client_events_test.rs`

- [ ] **Step 1: Write failing test for subscribe and broadcast**

```rust
use mcplease::client_events::ClientEventHub;

#[tokio::test]
async fn hub_delivers_notification_to_subscriber() {
    let hub = ClientEventHub::new();
    let mut rx = hub.subscribe("session-1".to_string()).await;

    hub.broadcast_tools_list_changed().await;

    let message = rx.recv().await.expect("notification");
    assert_eq!(message["method"], "notifications/tools/list_changed");
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test hub_delivers_notification -q`
Expected: FAIL — module/function not found

- [ ] **Step 3: Implement `ClientEventHub`**

```rust
use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::sync::{broadcast, Mutex, RwLock};

const HUB_CAPACITY: usize = 64;

#[derive(Clone, Default)]
pub struct ClientEventHub {
    inner: Arc<RwLock<HashMap<String, broadcast::Sender<String>>>>,
}

impl ClientEventHub {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn subscribe(&self, session_id: String) -> broadcast::Receiver<String> {
        let mut inner = self.inner.write().await;
        let sender = inner
            .entry(session_id)
            .or_insert_with(|| broadcast::channel(HUB_CAPACITY).0);
        sender.subscribe()
    }

    pub async fn unsubscribe(&self, session_id: &str) {
        let mut inner = self.inner.write().await;
        inner.remove(session_id);
    }

    pub async fn broadcast_tools_list_changed(&self) {
        let payload = json!({
            "jsonrpc": "2.0",
            "method": "notifications/tools/list_changed"
        })
        .to_string();
        self.broadcast_raw(payload).await;
    }

    async fn broadcast_raw(&self, payload: String) {
        let inner = self.inner.read().await;
        for sender in inner.values() {
            let _ = sender.send(payload.clone());
        }
    }

    pub async fn subscriber_count(&self) -> usize {
        self.inner.read().await.len()
    }
}
```

- [ ] **Step 4: Export module**

```rust
pub mod client_events;
```

- [ ] **Step 5: Run tests**

Run: `cargo test client_events -q`
Expected: PASS

- [ ] **Step 6: Commit**

```bash
git add src/client_events.rs src/lib.rs tests/client_events_test.rs
git commit -m "feat: add client event hub for downstream SSE notifications"
```

---

### Task 2: GET SSE endpoint

**Files:**
- Modify: `src/server.rs`
- Modify: `src/session.rs`
- Test: `tests/server_test.rs`

- [ ] **Step 1: Write failing integration test**

```rust
#[tokio::test]
async fn get_mcp_returns_sse_stream() {
    let hub = ClientEventHub::new();
    let sessions = ClientSessions::new();
    let router = Arc::new(RwLock::new(ToolRouter::new(
        ToolCatalog::default(),
        BTreeMap::new(),
    )));
    let service = app(router, sessions, None, None, hub.clone());

    let init = service
        .clone()
        .oneshot(rpc("initialize", json!({"protocolVersion": "2025-06-18"})))
        .await
        .unwrap();
    let session_id = init
        .headers()
        .get("mcp-session-id")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();

    let response = service
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/mcp")
                .header("accept", "text/event-stream")
                .header("mcp-session-id", &session_id)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get("content-type").unwrap().to_str().unwrap(),
        "text/event-stream"
    );
}
```

- [ ] **Step 2: Extend `app()` signature**

Re-enable `listChanged: true` in `initialize` only when GET SSE ships in this plan. Until Task 2 lands, keep `capabilities.tools` empty so clients do not wait for notifications that never arrive.

```rust
pub fn app(
    router: Arc<RwLock<ToolRouter>>,
    sessions: ClientSessions,
    stats: Option<mpsc::SyncSender<ToolCallEvent>>,
    storage_path: Option<PathBuf>,
    events: ClientEventHub,
) -> Router {
    Router::new()
        .route("/", get(handle_mcp_get).post(handle_mcp_post))
        .route("/mcp", get(handle_mcp_get).post(handle_mcp_post))
        .with_state(AppState { router, sessions, stats, storage_path, events })
}
```

Rename current `handle_mcp` → `handle_mcp_post`.

- [ ] **Step 3: Implement GET handler**

```rust
use axum::{
    extract::State,
    http::{header, HeaderMap, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    Json,
};
use futures_util::stream::Stream;
use std::convert::Infallible;

async fn handle_mcp_get(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let accepts_sse = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/event-stream"));
    if !accepts_sse {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }

    let Some(session_id) = headers
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };

    if state.sessions.client_name(&session_id).is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }

    let mut rx = state.events.subscribe(session_id.clone()).await;
    let hub = state.events.clone();
    let session_id_for_cleanup = session_id.clone();

    let stream = async_stream::stream! {
        while let Ok(payload) = rx.recv().await {
            yield Ok::<Event, Infallible>(Event::default().data(payload));
        }
    };

    tokio::spawn(async move {
        let _ = rx;
        hub.unsubscribe(&session_id_for_cleanup).await;
    });

    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}
```

Add dependency if needed: `async-stream = "0.3"` (or build stream manually with `futures_util::stream::unfold` to avoid new dep).

Prefer **no new dependency** — use `futures_util::stream::unfold`:

```rust
let stream = futures_util::stream::unfold(rx, |mut rx| async move {
    match rx.recv().await {
        Ok(payload) => Some((Ok(Event::default().data(payload)), rx)),
        Err(_) => None,
    }
});
```

- [ ] **Step 4: Update all `app(...)` call sites**

Files: `src/main.rs`, `tests/server_test.rs`, any other tests using `app()`.

- [ ] **Step 5: Run tests**

Run: `cargo test get_mcp_returns_sse server_test -q`
Expected: PASS

- [ ] **Step 6: Commit**

```bash
git add src/server.rs src/session.rs src/main.rs tests/server_test.rs
git commit -m "feat: add GET SSE endpoint for downstream MCP clients"
```

---

### Task 3: Push `tools/list_changed` after reload

**Files:**
- Modify: `src/reload/manager.rs`
- Modify: `src/main.rs`
- Test: `tests/server_test.rs`
- Test: `tests/reload_manager_test.rs` (optional smoke)

- [ ] **Step 1: Write failing end-to-end test**

```rust
#[tokio::test]
async fn reload_broadcasts_tools_list_changed_over_sse() {
    // Setup: app with hub, open GET SSE with session from initialize,
    // apply reload that adds/removes an upstream,
    // read first SSE data line and assert notifications/tools/list_changed.
}
```

Use `tokio::time::timeout` when reading SSE body to avoid hangs.

- [ ] **Step 2: Inject hub into `UpstreamManager`**

```rust
pub struct UpstreamManager {
    router: Arc<RwLock<ToolRouter>>,
    config_path: PathBuf,
    applied_config: AppConfig,
    events: ClientEventHub,
}

pub fn new(
    router: Arc<RwLock<ToolRouter>>,
    config_path: PathBuf,
    applied_config: AppConfig,
    events: ClientEventHub,
) -> Self { ... }
```

- [ ] **Step 3: Notify after catalog changes**

At end of `apply_reload`, before `Ok(report)`:

```rust
let catalog_changed = !report.started.is_empty()
    || !report.stopped.is_empty()
    || !report.restarted.is_empty();

if catalog_changed {
    self.events.broadcast_tools_list_changed().await;
}
```

- [ ] **Step 4: Wire in `main.rs`**

```rust
let events = ClientEventHub::new();
let manager = Arc::new(Mutex::new(UpstreamManager::new(
    router.clone(),
    config_path.clone(),
    config.clone(),
    events.clone(),
)));
// ...
app(router, sessions, stats_sender, Some(config.storage.path), events)
```

Update `serve_reload_socket` / `watch_config` paths if they construct manager separately — they already clone `manager` from main.

- [ ] **Step 5: Run tests**

Run: `cargo test reload_broadcasts_tools_list_changed reload_manager server_test -q`
Expected: PASS

- [ ] **Step 6: Commit**

```bash
git add src/reload/manager.rs src/main.rs tests/
git commit -m "feat: push tools/list_changed notifications after upstream reload"
```

---

### Task 4: SSE stream lifecycle cleanup

**Files:**
- Modify: `src/server.rs`
- Modify: `src/client_events.rs`
- Test: `tests/client_events_test.rs`

- [ ] **Step 1: Write failing test — unsubscribe when last receiver drops**

When GET client disconnects, `subscriber_count` should decrease (or session entry removed).

- [ ] **Step 2: Track active receivers per session**

Use `broadcast::Sender::receiver_count()` in cleanup task spawned when GET handler returns:

```rust
tokio::spawn(async move {
    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;
        if sender.receiver_count() == 0 {
            hub.unsubscribe(&session_id).await;
            break;
        }
    }
});
```

Return `sender` from `subscribe` alongside `Receiver`, or store `Sender` in hub and check `receiver_count()`.

- [ ] **Step 3: Run tests and commit**

```bash
git commit -m "fix: clean up SSE subscriptions when clients disconnect"
```

---

### Task 5: Final verification

- [ ] `cargo fmt`
- [ ] `cargo test`
- [ ] `cargo clippy -- -D warnings` (if used in CI)
- [ ] Manual smoke:
  1. `mcplease serve`
  2. Connect Cursor to `http://127.0.0.1:7331/mcp`
  3. `mcplease reload` after enabling a new upstream
  4. Confirm client refreshes tool list (or observe SSE notification in logs with `RUST_LOG=debug`)

---

## Self-review

| Requirement | Task |
|-------------|------|
| GET `/mcp` returns SSE | Task 2 |
| `Accept: text/event-stream` required on GET | Task 2 |
| `Mcp-Session-Id` on GET after init | Task 2 |
| `notifications/tools/list_changed` after reload | Task 3 |
| Multiple concurrent SSE clients | Task 1 broadcast |
| Stream cleanup on disconnect | Task 4 |
| POST JSON responses unchanged | Implicit — no POST changes |
| Resumability / POST SSE / DELETE | Out of scope |

No placeholder steps. `ClientEventHub` introduced in Task 1 is used in Tasks 2–4. `app()` signature change in Task 2 is reflected in Task 3 `main.rs` wiring.

---

## Sequence diagram (target behavior)

```mermaid
sequenceDiagram
    participant Client as MCP Client
    participant Mcplease
    participant Hub as ClientEventHub

    Client->>Mcplease: POST initialize
    Mcplease-->>Client: InitializeResult + Mcp-Session-Id
    Client->>Mcplease: POST notifications/initialized
    Mcplease-->>Client: 202 Accepted
    Client->>Mcplease: GET /mcp (Accept: text/event-stream, Mcp-Session-Id)
    Mcplease->>Hub: subscribe(session)
    Mcplease-->>Client: SSE stream open

    Note over Mcplease: upstream reload changes catalog
    Mcplease->>Hub: broadcast_tools_list_changed()
    Hub-->>Client: data: {"method":"notifications/tools/list_changed",...}
    Client->>Mcplease: POST tools/list
    Mcplease-->>Client: updated tools
```
