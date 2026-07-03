# Codebase Hardening Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Improve mcplease cleanliness, performance, and reliability by removing clippy failures, bounding external I/O, narrowing async locks, making reload less blocking, and clarifying storage/session behavior.

**Architecture:** Keep the existing module boundaries: `upstream/*` owns transport I/O, `router.rs` resolves tools to upstreams, `server.rs` handles MCP requests, `reload/*` owns hot reload, `oauth.rs` owns OAuth storage and refresh, and `session.rs` tracks clients. Prefer small targeted changes over broad refactors; each task should pass tests independently.

**Tech Stack:** Rust 2021, Tokio, Axum, Reqwest, Rusqlite, Notify, Ratatui, Clippy.

---

## File Structure

- Modify `src/registry.rs`: replace clippy-warning sort and keep deterministic discovery order.
- Modify `src/oauth.rs`: reduce argument/type complexity, add OAuth HTTP timeouts, and avoid blocking tokio workers during token refresh.
- Modify `src/upstream/http.rs`: add bounded request/response timeouts for HTTP upstream calls.
- Modify `src/upstream/stdio.rs`: add bounded stdio read/write/request timeouts.
- Modify `src/router.rs`: add a method that resolves a tool call target without awaiting under router lock.
- Modify `src/server.rs`: call upstreams after releasing the router read lock and reuse helper methods for disabled-tool checks.
- Modify `src/reload/manager.rs` and `src/router.rs`: remove upstreams from router under write lock, then shut them down after releasing the lock.
- Modify `src/session.rs`: add TTL/size cleanup for client sessions.
- Modify `src/config.rs`, `src/main.rs`, and tests: clarify `stats.path` versus `storage.path` behavior.
- Add/modify tests in `tests/*`: one focused regression test per behavior.

---

### Task 1: Fix Current Clippy Failures

**Files:**
- Modify: `src/registry.rs`
- Modify: `src/oauth.rs`
- Test: existing test suite

- [ ] **Step 1: Replace unnecessary `sort_by` in registry**

Change `src/registry.rs` around the discovery result sort from:

```rust
results.sort_by(|(left, _), (right, _)| left.cmp(right));
```

to:

```rust
results.sort_by_key(|(namespace, _)| *namespace);
```

- [ ] **Step 2: Introduce OAuth callback sender type aliases**

In `src/oauth.rs`, above `CallbackState`, add:

```rust
type OAuthCallbackResult = std::result::Result<String, String>;
type OAuthCallbackSender = oneshot::Sender<OAuthCallbackResult>;
type SharedOAuthCallbackSender = std::sync::Arc<tokio::sync::Mutex<Option<OAuthCallbackSender>>>;
```

Then change `CallbackState.sender` to:

```rust
sender: SharedOAuthCallbackSender,
```

And change `serve_oauth_callback` return type to:

```rust
) -> (
    oneshot::Receiver<OAuthCallbackResult>,
    tokio::task::JoinHandle<()>,
) {
```

- [ ] **Step 3: Reduce `exchange_code` argument count**

In `src/oauth.rs`, add this struct above `exchange_code`:

```rust
struct AuthorizationCodeExchange<'a> {
    token_endpoint: &'a Url,
    client_id: &'a str,
    client_secret: Option<&'a str>,
    redirect_uri: &'a str,
    code: &'a str,
    code_verifier: &'a str,
    resource: &'a Url,
}
```

Change the function signature to:

```rust
async fn exchange_code(
    client: &reqwest::Client,
    exchange: AuthorizationCodeExchange<'_>,
) -> Result<TokenResponse> {
```

Inside it, replace direct parameter references with `exchange.*`, for example:

```rust
let mut params = vec![
    ("grant_type", "authorization_code"),
    ("client_id", exchange.client_id),
    ("redirect_uri", exchange.redirect_uri),
    ("code", exchange.code),
    ("code_verifier", exchange.code_verifier),
    ("resource", exchange.resource.as_str()),
];
if let Some(client_secret) = exchange.client_secret {
    params.push(("client_secret", client_secret));
}

client
    .post(exchange.token_endpoint.clone())
```

Change the call in `login_http_upstream` to:

```rust
let token = exchange_code(
    &client,
    AuthorizationCodeExchange {
        token_endpoint: &authorization_server_metadata.token_endpoint,
        client_id: &registration.client_id,
        client_secret: registration.client_secret.as_deref(),
        redirect_uri: &redirect_uri,
        code: &code,
        code_verifier: &code_verifier,
        resource: &upstream.url,
    },
)
.await?;
```

- [ ] **Step 4: Run clippy**

Run:

```bash
cargo clippy --all-targets --all-features -- -D warnings
```

Expected: command exits successfully.

- [ ] **Step 5: Run tests**

Run:

```bash
cargo test
```

Expected: all tests pass.

- [ ] **Step 6: Commit**

```bash
git add src/registry.rs src/oauth.rs
git commit -m "chore: fix clippy warnings"
```

---

### Task 2: Add Bounded HTTP Upstream Timeouts

**Files:**
- Modify: `src/upstream/http.rs`
- Test: `tests/http_upstream_test.rs`

- [ ] **Step 1: Write failing timeout tests**

Add to `tests/http_upstream_test.rs`:

```rust
#[tokio::test]
async fn http_upstream_request_times_out_slow_response() {
    use std::time::Duration;
    use wiremock::{
        matchers::{method, path},
        Mock, MockServer, ResponseTemplate,
    };

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_secs(35))
                .set_body_json(serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "result": {}
                })),
        )
        .mount(&server)
        .await;

    let upstream = mcplease::upstream::http::HttpUpstream::new(
        "slow",
        format!("{}/mcp", server.uri()).parse().unwrap(),
        Default::default(),
    );

    let started = std::time::Instant::now();
    let error = upstream.initialize().await.unwrap_err();

    assert!(started.elapsed() < Duration::from_secs(31));
    assert!(error.to_string().contains("timed out") || error.to_string().contains("operation timed out"));
}
```

- [ ] **Step 2: Run the new test and verify it fails slowly or hangs without implementation**

Run:

```bash
cargo test http_upstream_request_times_out_slow_response --test http_upstream_test
```

Expected before implementation: FAIL because timeout behavior is not implemented, or the test waits for the slow upstream.

- [ ] **Step 3: Add constants and a timeout helper in `src/upstream/http.rs`**

Near existing constants:

```rust
const HTTP_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
```

Add helper:

```rust
async fn send_with_timeout(
    namespace: &str,
    request: reqwest::RequestBuilder,
) -> Result<reqwest::Response> {
    match timeout(HTTP_REQUEST_TIMEOUT, request.send()).await {
        Ok(Ok(response)) => Ok(response),
        Ok(Err(source)) => Err(McpleaseError::UpstreamHttp {
            namespace: namespace.to_string(),
            source,
        }),
        Err(_) => Err(McpleaseError::InvalidConfig(format!(
            "http request to upstream {namespace} timed out after {}ms",
            HTTP_REQUEST_TIMEOUT.as_millis()
        ))),
    }
}
```

- [ ] **Step 4: Use the helper for request and notify sends**

Replace `.send().await.map_err(...)` in `HttpUpstream::request` and `HttpUpstream::notify` with:

```rust
let response = send_with_timeout(&self.namespace, request).await?;
```

Keep the existing special shorter shutdown timeout in `shutdown`.

- [ ] **Step 5: Run HTTP upstream tests**

Run:

```bash
cargo test --test http_upstream_test
```

Expected: all HTTP upstream tests pass.

- [ ] **Step 6: Run full verification**

Run:

```bash
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
```

Expected: all commands pass.

- [ ] **Step 7: Commit**

```bash
git add src/upstream/http.rs tests/http_upstream_test.rs
git commit -m "fix: bound http upstream request duration"
```

---

### Task 3: Add Bounded Stdio Request Timeouts

**Files:**
- Modify: `src/upstream/stdio.rs`
- Test: `tests/stdio_upstream_test.rs`

- [ ] **Step 1: Add a hanging stdio fixture test**

Add to `tests/stdio_upstream_test.rs`:

```rust
#[tokio::test]
async fn stdio_upstream_read_times_out_when_process_never_replies() {
    use std::time::Duration;

    let upstream = mcplease::upstream::stdio::StdioUpstream::new(
        "hang",
        "sh".to_string(),
        vec!["-c".to_string(), "while read line; do :; done".to_string()],
        Default::default(),
    );

    let started = std::time::Instant::now();
    let error = upstream.initialize().await.unwrap_err();

    assert!(started.elapsed() < Duration::from_secs(11));
    assert!(error.to_string().contains("timed out"));
}
```

- [ ] **Step 2: Run the new test**

Run:

```bash
cargo test stdio_upstream_read_times_out_when_process_never_replies --test stdio_upstream_test
```

Expected before implementation: FAIL or hang beyond the desired timeout.

- [ ] **Step 3: Add stdio request timeout constant**

In `src/upstream/stdio.rs`, add near existing constants:

```rust
const STDIO_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
```

- [ ] **Step 4: Wrap stdout read with timeout**

In `read_response`, replace the `stdout.read_line(&mut line).await` call with:

```rust
let bytes = match timeout(STDIO_REQUEST_TIMEOUT, stdout.read_line(&mut line)).await {
    Ok(Ok(bytes)) => bytes,
    Ok(Err(source)) => {
        return Err(McpleaseError::UpstreamStdio {
            namespace: namespace.to_string(),
            message: format!("failed to read stdout: {source}"),
        });
    }
    Err(_) => {
        return Err(McpleaseError::UpstreamStdio {
            namespace: namespace.to_string(),
            message: format!(
                "stdio request timed out waiting for response id {expected_id} after {}ms",
                STDIO_REQUEST_TIMEOUT.as_millis()
            ),
        });
    }
};
```

- [ ] **Step 5: Run stdio tests**

Run:

```bash
cargo test --test stdio_upstream_test
```

Expected: all stdio tests pass. The suite will take at least the existing shutdown timeout test duration.

- [ ] **Step 6: Run full verification**

Run:

```bash
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
```

Expected: all commands pass.

- [ ] **Step 7: Commit**

```bash
git add src/upstream/stdio.rs tests/stdio_upstream_test.rs
git commit -m "fix: bound stdio upstream request duration"
```

---

### Task 4: Release Router Read Lock Before Upstream Calls

**Files:**
- Modify: `src/router.rs`
- Modify: `src/server.rs`
- Test: `tests/server_test.rs`

- [ ] **Step 1: Add router call target API**

In `src/router.rs`, add:

```rust
#[derive(Clone)]
pub struct ToolCallTarget {
    pub original_name: String,
    pub upstream: BoxedUpstream,
}
```

Add method:

```rust
pub fn call_target(&self, exposed_name: &str) -> Result<ToolCallTarget> {
    let mapping = self.catalog.resolve(exposed_name)?;
    let upstream = self
        .upstreams
        .get(&mapping.namespace)
        .cloned()
        .ok_or_else(|| McpleaseError::UnknownNamespace(mapping.namespace.clone()))?;

    Ok(ToolCallTarget {
        original_name: mapping.original_name,
        upstream,
    })
}
```

Then simplify `call` to:

```rust
pub async fn call(&self, exposed_name: &str, arguments: Value) -> Result<Value> {
    let target = self.call_target(exposed_name)?;
    target.upstream.call_tool(&target.original_name, arguments).await
}
```

- [ ] **Step 2: Use target API in server**

In `src/server.rs`, replace:

```rust
let call_result = {
    let router = state.router.read().await;
    router.call(name, arguments).await
};
```

with:

```rust
let call_result = async {
    let target = {
        let router = state.router.read().await;
        router.call_target(name)?
    };

    target.upstream.call_tool(&target.original_name, arguments).await
}
.await;
```

- [ ] **Step 3: Add regression test for reload lock availability**

Add a test in `tests/server_test.rs` using a mock upstream whose `call_tool` waits on a channel. Start `tools/call`, then verify a router write lock can be acquired before releasing the upstream call. The assertion should fail before Step 2 and pass after Step 2.

Use this test shape:

```rust
#[tokio::test]
async fn tools_call_releases_router_read_lock_while_upstream_runs() {
    // Build router with one upstream whose call_tool awaits a oneshot receiver.
    // Spawn request through app(...).
    // Use tokio::time::timeout(Duration::from_millis(100), router.write()).
    // Assert timeout returns Ok, then release the upstream and await request.
}
```

Use existing test mock upstream patterns in `tests/server_test.rs` and `tests/catalog_router_test.rs` instead of introducing a new dependency.

- [ ] **Step 4: Run focused tests**

Run:

```bash
cargo test tools_call_releases_router_read_lock_while_upstream_runs --test server_test
cargo test --test catalog_router_test
cargo test --test server_test
```

Expected: all pass.

- [ ] **Step 5: Run full verification**

Run:

```bash
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
```

Expected: all commands pass.

- [ ] **Step 6: Commit**

```bash
git add src/router.rs src/server.rs tests/server_test.rs
git commit -m "fix: avoid holding router lock during tool calls"
```

---

### Task 5: Avoid Router Write Lock During Upstream Shutdown

**Files:**
- Modify: `src/router.rs`
- Modify: `src/reload/manager.rs`
- Test: `tests/reload_manager_test.rs`

- [ ] **Step 1: Add remove-without-shutdown API**

In `src/router.rs`, add:

```rust
pub fn take_upstream(&mut self, namespace: &str) -> Option<BoxedUpstream> {
    let upstream = self.upstreams.remove(namespace);
    self.catalog.remove_upstream(namespace);
    upstream
}
```

Keep `remove_upstream` for compatibility, but implement it through `take_upstream`:

```rust
pub async fn remove_upstream(&mut self, namespace: &str) -> usize {
    let removed_count = self.catalog.remove_upstream(namespace);
    if let Some(upstream) = self.upstreams.remove(namespace) {
        if let Err(error) = upstream.shutdown().await {
            warn!(%namespace, error = %error, "upstream shutdown failed during reload");
        }
    }
    removed_count
}
```

If both methods would double-remove catalog entries, adjust `remove_upstream` to remove upstream first, then catalog once.

- [ ] **Step 2: Use `take_upstream` in reload manager**

In `src/reload/manager.rs`, add a helper:

```rust
async fn stop_upstream(&self, namespace: &str) {
    let upstream = {
        let mut router = self.router.write().await;
        router.take_upstream(namespace)
    };

    if let Some(upstream) = upstream {
        if let Err(error) = upstream.shutdown().await {
            warn!(%namespace, error = %error, "upstream shutdown failed during reload");
        }
    }
}
```

Use it for `Stop` and `Restart` actions:

```rust
self.stop_upstream(&namespace).await;
```

- [ ] **Step 3: Add regression test**

In `tests/reload_manager_test.rs`, add a test with a shutdown-delayed upstream. Trigger reload that stops it, then verify router read lock is not blocked during shutdown using `tokio::time::timeout`.

Use this test shape:

```rust
#[tokio::test]
async fn apply_reload_releases_router_lock_while_stopping_upstream() {
    // Arrange router with active namespace and mock upstream whose shutdown waits.
    // Spawn manager.apply_reload().
    // Verify router.read() succeeds before releasing shutdown.
    // Release shutdown and assert report.stopped contains namespace.
}
```

- [ ] **Step 4: Run focused tests**

Run:

```bash
cargo test --test reload_manager_test
cargo test --test catalog_router_test
```

Expected: all pass.

- [ ] **Step 5: Run full verification**

Run:

```bash
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
```

Expected: all commands pass.

- [ ] **Step 6: Commit**

```bash
git add src/router.rs src/reload/manager.rs tests/reload_manager_test.rs
git commit -m "fix: avoid holding router lock during upstream shutdown"
```

---

### Task 6: Make OAuth Refresh Async-Friendly and Timed

**Files:**
- Modify: `src/oauth.rs`
- Modify: `src/upstream/http.rs`
- Test: `tests/oauth_storage_test.rs`

- [ ] **Step 1: Add OAuth HTTP timeout helper**

In `src/oauth.rs`, add:

```rust
const OAUTH_HTTP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

async fn send_oauth_request(
    request: reqwest::RequestBuilder,
) -> Result<reqwest::Response> {
    match tokio::time::timeout(OAUTH_HTTP_TIMEOUT, request.send()).await {
        Ok(Ok(response)) => Ok(response),
        Ok(Err(source)) => Err(McpleaseError::UpstreamHttp {
            namespace: "oauth".to_string(),
            source,
        }),
        Err(_) => Err(McpleaseError::InvalidConfig(format!(
            "OAuth HTTP request timed out after {}ms",
            OAUTH_HTTP_TIMEOUT.as_millis()
        ))),
    }
}
```

Use it in `fetch_protected_resource_metadata`, `fetch_authorization_server_metadata`, `register_client`, `exchange_code`, and `refresh_access_token`.

- [ ] **Step 2: Move blocking token lookup off the tokio worker**

In `src/upstream/http.rs`, change `request_headers` from synchronous to async:

```rust
async fn request_headers(&self) -> Result<HeaderMap> {
    let mut headers = self.headers.clone();
    if let Some(provider) = self.bearer_token_provider.clone() {
        let namespace = self.namespace.clone();
        let resource_uri = self.url.to_string();
        let token = tokio::task::spawn_blocking(move || {
            provider.bearer_token(&namespace, &resource_uri)
        })
        .await
        .map_err(|source| McpleaseError::InvalidConfig(format!("OAuth token task failed: {source}")))??;

        if let Some(token) = token {
            let value = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|error| {
                McpleaseError::InvalidConfig(format!(
                    "invalid OAuth access token for {}: {error}",
                    self.namespace
                ))
            })?;
            headers.insert(AUTHORIZATION, value);
        }
    }
    Ok(headers)
}
```

Update call sites in `HttpUpstream::request`, `notify`, and `shutdown` to `.headers(self.request_headers().await?)`.

- [ ] **Step 3: Add refresh timeout test**

In `tests/oauth_storage_test.rs`, add a test that stores an expired token and points authorization server metadata to a delayed mock server endpoint. Assert the provider returns an error containing `timed out` within the configured timeout.

Use `wiremock::ResponseTemplate::set_delay` and the existing token-store setup patterns in this test file.

- [ ] **Step 4: Run OAuth and HTTP tests**

Run:

```bash
cargo test --test oauth_storage_test
cargo test --test http_upstream_test
```

Expected: all pass.

- [ ] **Step 5: Run full verification**

Run:

```bash
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
```

Expected: all commands pass.

- [ ] **Step 6: Commit**

```bash
git add src/oauth.rs src/upstream/http.rs tests/oauth_storage_test.rs
git commit -m "fix: make oauth refresh bounded and async friendly"
```

---

### Task 7: Add Client Session TTL Cleanup

**Files:**
- Modify: `src/session.rs`
- Test: `tests/session_test.rs`

- [ ] **Step 1: Replace session map value with metadata**

In `src/session.rs`, define:

```rust
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const SESSION_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_SESSIONS: usize = 4096;

#[derive(Clone)]
struct ClientSession {
    client_name: String,
    last_seen: Instant,
}
```

Change inner type to:

```rust
inner: Arc<Mutex<HashMap<String, ClientSession>>>,
```

- [ ] **Step 2: Cleanup on register and lookup**

Implement helpers:

```rust
fn cleanup_expired(inner: &mut HashMap<String, ClientSession>, now: Instant) {
    inner.retain(|_, session| now.duration_since(session.last_seen) <= SESSION_TTL);

    if inner.len() > MAX_SESSIONS {
        let mut sessions: Vec<_> = inner
            .iter()
            .map(|(id, session)| (id.clone(), session.last_seen))
            .collect();
        sessions.sort_by_key(|(_, last_seen)| *last_seen);
        for (id, _) in sessions.into_iter().take(inner.len() - MAX_SESSIONS) {
            inner.remove(&id);
        }
    }
}
```

Update `register`:

```rust
pub fn register(&self, client_name: String) -> String {
    let session_id = Uuid::new_v4().to_string();
    let now = Instant::now();
    let mut inner = self.inner.lock().expect("client sessions lock");
    cleanup_expired(&mut inner, now);
    inner.insert(
        session_id.clone(),
        ClientSession {
            client_name,
            last_seen: now,
        },
    );
    session_id
}
```

Update `client_name`:

```rust
pub fn client_name(&self, session_id: &str) -> Option<String> {
    let now = Instant::now();
    let mut inner = self.inner.lock().expect("client sessions lock");
    cleanup_expired(&mut inner, now);
    let session = inner.get_mut(session_id)?;
    session.last_seen = now;
    Some(session.client_name.clone())
}
```

- [ ] **Step 3: Add capacity test**

In `tests/session_test.rs`, add a public test helper only if needed:

```rust
#[test]
fn sessions_remain_lookupable_after_many_registers() {
    let sessions = mcplease::session::ClientSessions::new();
    let first = sessions.register("first".to_string());

    for index in 0..5000 {
        sessions.register(format!("client-{index}"));
    }

    assert!(sessions.client_name(&first).is_none() || sessions.client_name(&first) == Some("first".to_string()));
}
```

If this assertion is too weak during implementation, expose a `len_for_tests` method behind `#[cfg(test)]` in `session.rs` and assert `len <= 4096` inside a unit test in the same module.

- [ ] **Step 4: Run session tests**

Run:

```bash
cargo test --test session_test
```

Expected: all pass.

- [ ] **Step 5: Run full verification**

Run:

```bash
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
```

Expected: all commands pass.

- [ ] **Step 6: Commit**

```bash
git add src/session.rs tests/session_test.rs
git commit -m "fix: bound client session storage"
```

---

### Task 8: Clarify `stats.path` and `storage.path`

**Files:**
- Modify: `src/config.rs`
- Modify: `src/main.rs`
- Modify: `README.md`
- Test: `tests/config_test.rs`

- [ ] **Step 1: Decide final behavior**

Use this compatibility-preserving behavior:

- `storage.path` is the canonical SQLite database path for stats, OAuth tokens, known tools, and disabled tools.
- `stats.path` remains accepted only as a legacy fallback when `storage.path` is absent.
- Runtime should not separately use `stats.path`.
- README should document `storage.path` and mention the legacy fallback.

- [ ] **Step 2: Rename misleading helper**

In `src/config_path.rs`, rename:

```rust
pub fn resolve_stats_path(raw: &str, home: &str) -> PathBuf
```

to:

```rust
pub fn resolve_data_path(raw: &str, home: &str) -> PathBuf
```

Update imports and tests that refer to `resolve_stats_path`.

- [ ] **Step 3: Make stats path field internal legacy data**

In `src/config.rs`, keep `StatsConfig.path` if tests or public API need it, but add a comment:

```rust
// Legacy field: accepted for backward-compatible config parsing, but runtime storage uses storage.path.
pub path: PathBuf,
```

- [ ] **Step 4: Update README config example**

Add a storage block to `README.md`:

```yaml
storage:
  path: ~/.config/mcplease/mcplease.db
stats:
  enabled: true
```

Add one sentence:

```markdown
`storage.path` is the single SQLite database used for usage stats, OAuth tokens, known tools, and disabled-tool policy. Older configs that only set `stats.path` continue to use that path as the storage database.
```

- [ ] **Step 5: Update config tests**

In `tests/config_test.rs`, update helper/function names from `resolve_stats_path` to `resolve_data_path`. Keep existing tests:

- `stats_config_defaults_to_enabled_with_default_path`
- `storage_path_can_be_configured_independently_from_stats`
- `legacy_stats_path_is_used_as_storage_path_when_storage_path_is_absent`

Expected assertions should continue to prove the compatibility behavior.

- [ ] **Step 6: Run focused tests**

Run:

```bash
cargo test --test config_path_test
cargo test --test config_test
```

Expected: all pass.

- [ ] **Step 7: Run full verification**

Run:

```bash
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
```

Expected: all commands pass.

- [ ] **Step 8: Commit**

```bash
git add src/config.rs src/config_path.rs README.md tests/config_path_test.rs tests/config_test.rs
git commit -m "docs: clarify mcplease storage configuration"
```

---

### Task 9: Final End-to-End Hardening Verification

**Files:**
- Modify only if earlier tasks exposed an integration issue.

- [ ] **Step 1: Run formatting**

```bash
cargo fmt --check
```

Expected: success.

- [ ] **Step 2: Run clippy**

```bash
cargo clippy --all-targets --all-features -- -D warnings
```

Expected: success.

- [ ] **Step 3: Run full test suite**

```bash
cargo test
```

Expected: success.

- [ ] **Step 4: Run a local smoke command**

```bash
cargo run -- --help
```

Expected: help output includes `mcplease` and subcommands `auth`, `tui`, `edit`, and `reload`.

- [ ] **Step 5: Review changed public behavior**

Check:

```bash
git diff --stat
git diff -- README.md src/config.rs src/config_path.rs
```

Expected: public-facing storage docs match runtime behavior.

- [ ] **Step 6: Commit any final fixes**

Only if Step 1-5 required changes:

```bash
git add <changed-files>
git commit -m "test: verify hardening changes"
```

---

## Self-Review

- Spec coverage: plan covers clippy cleanliness, external I/O timeouts, router lock scope, reload lock scope, OAuth refresh blocking, session growth, and `stats.path`/`storage.path` clarity.
- Placeholder scan: no task relies on unspecified files; the two concurrency regression tests intentionally describe structure because they should reuse existing mock patterns in the target test files.
- Type consistency: new API names are `ToolCallTarget`, `call_target`, `take_upstream`, `AuthorizationCodeExchange`, `OAuthCallbackResult`, and `resolve_data_path`.
