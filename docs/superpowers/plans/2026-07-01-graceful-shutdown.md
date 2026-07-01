# Graceful Shutdown Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Shut down `mcplease` in line with MCP lifecycle expectations: stop accepting new client requests, drain in-flight HTTP calls, gracefully close stdio upstream subprocesses, and terminate HTTP upstream sessions when applicable.

**Architecture:** Extend `UpstreamTransport` with `shutdown()`. On `SIGINT`/`SIGTERM`, axum stops accepting new connections via `with_graceful_shutdown`, then `ToolRouter::shutdown_all()` walks healthy upstreams and calls transport-specific cleanup. Stdio follows MCP stdio shutdown (close stdin → wait → kill). HTTP sends optional `DELETE` with `Mcp-Session-Id` when a session was negotiated.

**Tech Stack:** Rust 2021, tokio (`signal`, `process`, `time`), axum `serve().with_graceful_shutdown`, existing `UpstreamTransport` trait.

**MCP references:**
- [Lifecycle / Shutdown](https://modelcontextprotocol.io/specification/2025-06-18/basic/lifecycle#shutdown)
- [Transports / stdio shutdown](https://modelcontextprotocol.io/specification/2025-06-18/basic/transports#stdio)
- [Transports / HTTP session DELETE](https://modelcontextprotocol.io/specification/2025-06-18/basic/transports#session-management)

---

## Current Behavior (baseline)

| Layer | Today | Gap |
|-------|-------|-----|
| stdio upstream | `kill_on_drop(true)` on abrupt process exit | No stdin close, no wait, no SIGTERM escalation |
| HTTP upstream | TCP dies with process | No `DELETE` with `Mcp-Session-Id` |
| Cursor → mcplease | `serve().await` until kill | No signal handling, no graceful drain |
| Failed discovery upstream | Not stored in router | Nothing to shut down (OK) |

## Target Behavior

```mermaid
sequenceDiagram
    participant User
    participant Mcplease
    participant Axum
    participant Stdio as stdio upstream
    participant Http as http upstream

    User->>Mcplease: SIGINT / SIGTERM
    Mcplease->>Axum: graceful_shutdown triggered
    Note over Axum: finish in-flight requests
    Axum-->>Mcplease: server stopped
    Mcplease->>Stdio: close stdin, wait, kill if needed
    Mcplease->>Http: DELETE /mcp (if session_id)
    Mcplease-->>User: exit 0
```

## File Structure

| File | Change |
|------|--------|
| `src/upstream/mod.rs` | Add `shutdown()` to `UpstreamTransport` |
| `src/upstream/stdio.rs` | Implement MCP stdio shutdown sequence |
| `src/upstream/http.rs` | Implement session `DELETE` on shutdown |
| `src/router.rs` | Add `shutdown_all()` |
| `src/main.rs` | Signal handling + graceful axum shutdown + upstream cleanup |
| `tests/stdio_upstream_test.rs` | Test stdin-close exit + timeout kill |
| `tests/http_upstream_test.rs` | Test DELETE on shutdown when session exists |
| `tests/registry_test.rs`, `tests/catalog_router_test.rs` | Add `shutdown()` to fake upstreams |

Constants (no config in v1 — YAGNI):

```rust
const STDIO_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);
```

Out of scope: configurable timeouts, `brew services` integration docs, SSE stream teardown beyond axum graceful shutdown, shutdown of disabled-but-never-started upstreams.

---

### Task 1: `UpstreamTransport::shutdown` + router orchestration

**Files:**
- Modify: `src/upstream/mod.rs`
- Modify: `src/router.rs`
- Modify: `tests/registry_test.rs`
- Modify: `tests/catalog_router_test.rs`

- [ ] **Step 1: Write failing router shutdown test**

Add to `tests/registry_test.rs`:

```rust
use std::sync::atomic::{AtomicUsize, Ordering};

struct FakeUpstream {
    fail_initialize: bool,
    fail_list: bool,
    shutdown_calls: Arc<AtomicUsize>,
}

#[async_trait]
impl UpstreamTransport for FakeUpstream {
    // ... existing methods ...

    async fn shutdown(&self) -> Result<()> {
        self.shutdown_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test]
async fn router_shutdown_all_calls_each_upstream() {
    let shutdown_calls = Arc::new(AtomicUsize::new(0));
    let config = AppConfig { /* one http upstream via factory */ };

    let calls = shutdown_calls.clone();
    let discovery = discover_with_factory(&config, move |_, _| {
        Arc::new(FakeUpstream {
            fail_initialize: false,
            fail_list: false,
            shutdown_calls: calls,
        })
    })
    .await;

    let router = ToolRouter::new(discovery.catalog, discovery.upstreams);
    router.shutdown_all().await;

    assert_eq!(shutdown_calls.load(Ordering::SeqCst), 1);
}
```

Update existing `FakeUpstream` structs in `registry_test.rs` and `catalog_router_test.rs` to include `async fn shutdown() { Ok(()) }` once the trait method exists.

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --test registry_test router_shutdown_all_calls_each_upstream -v`

Expected: FAIL — `shutdown` not found on trait.

- [ ] **Step 3: Add trait method and router helper**

In `src/upstream/mod.rs`:

```rust
#[async_trait]
pub trait UpstreamTransport: Send + Sync {
    async fn initialize(&self) -> Result<()>;
    async fn list_tools(&self) -> Result<Vec<Tool>>;
    async fn call_tool(&self, original_name: &str, arguments: Value) -> Result<Value>;

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}
```

In `src/router.rs`:

```rust
use tracing::warn;

impl ToolRouter {
    pub async fn shutdown_all(&self) {
        for (namespace, upstream) in &self.upstreams {
            if let Err(error) = upstream.shutdown().await {
                warn!(%namespace, error = %error, "upstream shutdown failed");
            }
        }
    }
}
```

- [ ] **Step 4: Run tests**

Run: `cargo test --test registry_test --test catalog_router_test -v`

Expected: PASS.

---

### Task 2: Stdio graceful shutdown (MCP-compliant)

**Files:**
- Modify: `src/upstream/stdio.rs`
- Test: `tests/stdio_upstream_test.rs`

MCP stdio shutdown sequence to implement:

1. Close stdin (drop `ChildStdin`)
2. `child.wait()` with timeout
3. On timeout: `child.kill().await`
4. Keep `kill_on_drop(true)` as last-resort safety net

- [ ] **Step 1: Write failing stdio shutdown tests**

Add to `tests/stdio_upstream_test.rs`:

```rust
const EXIT_ON_STDIN_CLOSE: &str = r#"#!/usr/bin/env python3
import sys
for line in sys.stdin:
    pass
"#;

#[tokio::test]
async fn stdio_upstream_shutdown_waits_for_process_exit() {
    let (_dir, script) = write_fake_server(EXIT_ON_STDIN_CLOSE);
    let upstream = StdioUpstream::new("fake", script.to_string_lossy().to_string(), vec![], BTreeMap::new());
    upstream.initialize().await.unwrap();

    upstream.shutdown().await.unwrap();
    // process should be gone; second shutdown is no-op
    upstream.shutdown().await.unwrap();
}

const HANG_FOREVER: &str = r#"#!/usr/bin/env python3
import time
import sys
sys.stdin.read()
time.sleep(3600)
"#;

#[tokio::test]
async fn stdio_upstream_shutdown_kills_on_timeout() {
    let (_dir, script) = write_fake_server(HANG_FOREVER);
    let upstream = StdioUpstream::new("fake", script.to_string_lossy().to_string(), vec![], BTreeMap::new());
    upstream.initialize().await.unwrap();

    upstream.shutdown().await.unwrap();
}
```

Refactor `write_fake_server` to accept script body as parameter.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --test stdio_upstream_test stdio_upstream_shutdown -v`

Expected: FAIL — `shutdown` not implemented on `StdioUpstream` (or process not cleaned up).

- [ ] **Step 3: Implement `StdioUpstream::shutdown`**

Add to `src/upstream/stdio.rs`:

```rust
use std::time::Duration;
use tokio::time::timeout;

const STDIO_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

#[async_trait]
impl UpstreamTransport for StdioUpstream {
    // ... existing methods ...

    async fn shutdown(&self) -> Result<()> {
        let mut guard = self.session.lock().await;
        let Some(mut session) = guard.take() else {
            return Ok(());
        };

        let namespace = self.namespace.clone();
        drop(session.stdin);
        debug!(namespace = %namespace, "closed stdio upstream stdin");

        match timeout(STDIO_SHUTDOWN_TIMEOUT, session._child.wait()).await {
            Ok(Ok(status)) => {
                debug!(namespace = %namespace, ?status, "stdio upstream exited");
                Ok(())
            }
            Ok(Err(source)) => Err(McpleaseError::UpstreamStdio {
                namespace,
                message: format!("failed waiting for process exit: {source}"),
            }),
            Err(_) => {
                debug!(namespace = %namespace, "stdio upstream shutdown timed out, killing");
                session._child.kill().await.map_err(|source| McpleaseError::UpstreamStdio {
                    namespace,
                    message: format!("failed to kill process: {source}"),
                })?;
                let _ = session._child.wait().await;
                Ok(())
            }
        }
    }
}
```

- [ ] **Step 4: Run stdio tests**

Run: `cargo test --test stdio_upstream_test -v`

Expected: PASS (all stdio tests).

---

### Task 3: HTTP upstream session termination

**Files:**
- Modify: `src/upstream/http.rs`
- Test: `tests/http_upstream_test.rs`

Per MCP HTTP session management: if `Mcp-Session-Id` was received during `initialize`, client **SHOULD** send `DELETE` to MCP endpoint on shutdown. Server **MAY** respond `405` — treat as success.

- [ ] **Step 1: Write failing HTTP shutdown test**

Add to `tests/http_upstream_test.rs`:

```rust
#[tokio::test]
async fn http_upstream_shutdown_deletes_session_when_present() {
    let server = MockServer::start().await;

    // initialize mock returns mcp-session-id
    // ...

    Mock::given(method("DELETE"))
        .and(path("/mcp"))
        .and(header("mcp-session-id", "session-123"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;

    let upstream = HttpUpstream::new(/* ... */);
    upstream.initialize().await.unwrap();
    upstream.shutdown().await.unwrap();
}
```

Also add test: when no session id was negotiated, `shutdown()` sends no DELETE (use `expect(0)` on DELETE mock or simply call shutdown without init).

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --test http_upstream_test http_upstream_shutdown -v`

Expected: FAIL.

- [ ] **Step 3: Implement `HttpUpstream::shutdown`**

Add to `src/upstream/http.rs`:

```rust
#[async_trait]
impl UpstreamTransport for HttpUpstream {
    // ... existing methods ...

    async fn shutdown(&self) -> Result<()> {
        let session_id = self.session_id.lock().await.clone();
        let Some(session_id) = session_id else {
            return Ok(());
        };

        debug!(namespace = %self.namespace, "terminating http upstream session");
        let response = self
            .client
            .delete(self.url.clone())
            .headers(self.headers.clone())
            .header("Mcp-Session-Id", session_id)
            .header("MCP-Protocol-Version", PROTOCOL_VERSION)
            .send()
            .await
            .map_err(|source| McpleaseError::UpstreamHttp {
                namespace: self.namespace.clone(),
                source,
            })?;

        let status = response.status();
        if status.is_success() || status == reqwest::StatusCode::METHOD_NOT_ALLOWED {
            Ok(())
        } else {
            Err(McpleaseError::UpstreamHttp {
                namespace: self.namespace.clone(),
                source: reqwest::Error::from(response.error_for_status().unwrap_err()),
            })
        }
    }
}
```

Adjust error mapping to avoid awkward `error_for_status` — log warning and return `Ok(())` on unexpected 4xx/5xx if DELETE is best-effort (recommended: best-effort, warn on failure, don't block daemon exit).

- [ ] **Step 4: Run HTTP upstream tests**

Run: `cargo test --test http_upstream_test -v`

Expected: PASS.

---

### Task 4: Daemon signal handling and shutdown orchestration

**Files:**
- Modify: `src/main.rs`
- Test: manual smoke test (no automated signal test in v1 — flaky in CI)

- [ ] **Step 1: Refactor `main` for graceful shutdown**

Replace `serve(listener, app(router)).await?` with:

```rust
use tokio::signal;

let router = ToolRouter::new(discovery.catalog, discovery.upstreams);
let shutdown_router = router.clone();

let shutdown_signal = async {
    let ctrl_c = signal::ctrl_c();
    #[cfg(unix)]
    let mut sigterm = signal::unix::signal(signal::unix::SignalKind::terminate())
        .expect("failed to install SIGTERM handler");

    #[cfg(unix)]
    tokio::select! {
        _ = ctrl_c => {},
        _ = sigterm.recv() => {},
    }

    #[cfg(not(unix))]
    ctrl_c.await.expect("failed to listen for ctrl-c");

    info!("shutdown signal received");
};

serve(listener, app(router))
    .with_graceful_shutdown(shutdown_signal)
    .await?;

info!("shutting down upstreams");
shutdown_router.shutdown_all().await;
info!("mcplease stopped");
Ok(())
```

Enable `signal` feature is already in `Cargo.toml`. On non-Unix, SIGTERM handler is skipped (Ctrl+C only).

- [ ] **Step 2: Run full test suite**

Run: `cargo test -v`

Expected: PASS (all existing tests).

- [ ] **Step 3: Manual smoke test**

Terminal 1:

```bash
cargo run -- --config ./config.yaml --log-level debug
```

Terminal 2: press Ctrl+C.

Expected logs (order may vary):

```
INFO shutdown signal received
INFO shutting down upstreams
DEBUG closed stdio upstream stdin        # per stdio upstream
DEBUG stdio upstream exited              # or "timed out, killing"
DEBUG terminating http upstream session  # if session_id was set
INFO mcplease stopped
```

Verify no orphaned subprocess:

```bash
pgrep -fl "@upstash/context7-mcp"   # or your stdio command
```

Expected: no matches after shutdown.

---

## Spec Coverage Self-Review

| MCP requirement | Task |
|-----------------|------|
| stdio: client closes stdin first | Task 2 (`drop(stdin)`) |
| stdio: wait for server exit | Task 2 (`child.wait()` with timeout) |
| stdio: escalate to kill | Task 2 (`child.kill()` on timeout) |
| HTTP: client MAY DELETE session | Task 3 |
| HTTP: shutdown = close connections | Task 4 (axum graceful shutdown) |
| Orchestrate all upstreams on daemon exit | Task 1 + Task 4 |

## Risks and Decisions

| Decision | Rationale |
|----------|-----------|
| Best-effort HTTP DELETE (warn, don't fail exit) | Daemon must exit even if remote server is down |
| Keep `kill_on_drop(true)` on stdio | Safety net if `shutdown()` is skipped (panic, abort) |
| No config for timeouts in v1 | One constant; add config only if users need tuning |
| No automated SIGINT integration test | Flaky in CI; manual smoke test sufficient for v1 |
| `shutdown_all` only for healthy upstreams in router | Failed discovery upstreams never spawned — correct |

## Execution Handoff

Plan saved to `docs/superpowers/plans/2026-07-01-graceful-shutdown.md`.

**Two execution options:**

1. **Subagent-Driven (recommended)** — fresh subagent per task, review between tasks
2. **Inline Execution** — implement all tasks in one session with checkpoints

Which approach?
