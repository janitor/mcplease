# HTTP Stale Session Recovery Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Transparently recover HTTP MCP upstreams after a stale `Mcp-Session-Id` returns HTTP 404 by re-initializing once and retrying the original request.

**Architecture:** Split `HttpUpstream::request` / `notify` into locked helpers that take `&mut HttpSession`, so recovery can clear the session, run `initialize` + `notifications/initialized`, and retry while holding the same mutex (no deadlock, no concurrent races). Detect stale sessions only as HTTP 404 when a session id was sent.

**Tech Stack:** Rust, tokio Mutex, reqwest, wiremock integration tests.

**Spec:** `docs/superpowers/specs/2026-08-07-http-stale-session-recovery-design.md`

## Global Constraints

- Recover only on HTTP 404 when `Mcp-Session-Id` was sent (do not require body text matching).
- Exactly one recovery attempt per original call (no loops).
- Do not apply recovery to `initialize` itself.
- Leave OAuth/`401` handling unchanged.
- Do not refresh the tool catalog after recovery.

## File Structure

- Modify: `src/upstream/http.rs` — locked request/notify/handshake + recovery in `request_locked`
- Modify: `tests/http_upstream_test.rs` — three recovery tests

---

### Task 1: Failing tests for stale session recovery

**Files:**
- Test: `tests/http_upstream_test.rs`

**Interfaces:**
- Consumes: `HttpUpstream`, `UpstreamTransport::{initialize, list_tools, call_tool}`
- Produces: three failing tests that encode the recovery contract

- [x] **Step 1: Write the failing tests**

Add:

```rust
#[tokio::test]
async fn http_upstream_reinitializes_after_stale_session_404() {
    // initialize -> session-old
    // tools/call with session-old -> 404
    // initialize without session-old -> session-new
    // notifications/initialized (optional mock)
    // tools/call with session-new -> 200
}

#[tokio::test]
async fn http_upstream_404_without_session_does_not_reinitialize() {
    // tools/list with no session -> 404
    // expect error; initialize must not be called (expect(0) on initialize mock)
}

#[tokio::test]
async fn http_upstream_stale_session_recovery_retries_only_once() {
    // initialize -> session-old
    // tools/call + session-old -> 404
    // re-init -> session-new
    // tools/call + session-new -> 404
    // expect error; initialize expected exactly twice (startup + one recovery)
}
```

Use `wiremock` `Mock::given(...).expect(N)` to assert call counts. Include `notifications/initialized` mocks where needed so handshake can complete.

- [x] **Step 2: Run tests to verify they fail**

Run: `cargo test --test http_upstream_test http_upstream_reinitializes_after_stale_session_404 http_upstream_404_without_session_does_not_reinitialize http_upstream_stale_session_recovery_retries_only_once -- --nocapture`

Expected: FAIL (404 still surfaces as `UpstreamHttp` without re-init)

- [x] **Step 3: Commit tests**

```bash
git add tests/http_upstream_test.rs
git commit -m "test: cover HTTP stale session recovery"
```

---

### Task 2: Implement recovery in HttpUpstream

**Files:**
- Modify: `src/upstream/http.rs`

**Interfaces:**
- Consumes: existing `HttpSession`, `send_with_timeout`, `parse_json_rpc_response`
- Produces:
  - `request_locked(&self, session: &mut HttpSession, method: &str, params: Value, allow_recovery: bool) -> Result<Value>`
  - `notify_locked(&self, session: &mut HttpSession, method: &str) -> Result<()>`
  - `handshake_locked(&self, session: &mut HttpSession) -> Result<()>`
  - public `request` / `notify` / `UpstreamTransport::initialize` acquire the mutex and delegate

- [x] **Step 1: Refactor to locked helpers**

Move the body of `request` / `notify` into `*_locked` methods taking `&mut HttpSession`.

`initialize` becomes:

```rust
async fn initialize(&self) -> Result<()> {
    let mut session = self.session.lock().await;
    self.handshake_locked(&mut session).await
}
```

`handshake_locked` calls `request_locked(..., "initialize", ..., allow_recovery: false)` then `notify_locked(..., "notifications/initialized")`.

- [x] **Step 2: Add stale-404 recovery**

In `request_locked`, after reading status (and before `error_for_status`):

```rust
let sent_session = session_id.is_some();
if status == reqwest::StatusCode::NOT_FOUND
    && sent_session
    && allow_recovery
    && method != "initialize"
{
    debug!(namespace = %self.namespace, method, "stale http session, re-initializing");
    session.session_id = None;
    // drain body so the connection can be reused; ignore content
    let _ = response.bytes().await;
    self.handshake_locked(session).await?;
    return Box::pin(self.request_locked(session, method, params, false)).await;
}
```

Notes:
- Pass `params` by value into `request_locked` (or clone only when recovering).
- Use `Box::pin` if the compiler complains about recursive async.
- Keep `401` handling before this branch as today.

- [x] **Step 3: Run recovery tests**

Run: `cargo test --test http_upstream_test -- --nocapture`

Expected: all PASS

- [x] **Step 4: Commit implementation**

```bash
git add src/upstream/http.rs tests/http_upstream_test.rs
git commit -m "fix: re-initialize HTTP upstream on stale session 404"
```

---

### Task 3: Full suite sanity check

**Files:** none (verification only)

- [x] **Step 1: Run focused + related suites**

Run: `cargo test --test http_upstream_test --test http_integration_test`

Expected: PASS

- [x] **Step 2: Done**

No further commits unless something failed and needed a fix.
