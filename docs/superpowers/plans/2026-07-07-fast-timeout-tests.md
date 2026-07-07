# Fast Timeout Tests Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make timeout-focused tests finish in milliseconds instead of waiting for the 30 second production timeout.

**Architecture:** Keep production timeout defaults unchanged, but store timeout durations as explicit per-instance settings. Tests construct upstreams/providers with short durations, while normal constructors continue to use the existing constants.

**Tech Stack:** Rust 2021, Tokio, reqwest, wiremock, rusqlite, existing integration tests.

---

## Chosen Option

Use dependency injection for timeout durations instead of virtual Tokio time.

Reasons:
- The slow tests currently assert production constants by waiting for real time in `tests/http_upstream_test.rs`, `tests/stdio_upstream_test.rs`, and `tests/oauth_storage_test.rs`.
- `tokio::time::advance` would require enabling `tokio/test-util` and is less reliable around `reqwest`, wiremock, child processes, and the sync OAuth refresh wrapper.
- Environment-variable overrides would be global state and unsafe under parallel test execution.
- Instance-level settings are deterministic, parallel-safe, and keep production behavior unchanged.

## File Structure

- Modify `src/upstream/http.rs`
  - Add `HttpUpstreamTimeouts`.
  - Store timeouts on `HttpUpstream`.
  - Add `new_with_timeouts` and `new_with_bearer_token_provider_and_timeouts`.
  - Make request and shutdown timeout helpers use instance durations.

- Modify `tests/http_upstream_test.rs`
  - Use short request timeout in `http_upstream_request_times_out_slow_response`.
  - Use short shutdown timeout in `http_upstream_shutdown_times_out_delayed_delete`.
  - Keep delayed wiremock responses long enough to exceed the short configured timeout.

- Modify `src/upstream/stdio.rs`
  - Add `StdioUpstreamTimeouts`.
  - Store request, shutdown, and init retry delay on `StdioUpstream`.
  - Add `new_with_timeouts`.
  - Pass timeouts into helper functions instead of reading global constants directly.

- Modify `tests/stdio_upstream_test.rs`
  - Use short request timeout in `stdio_upstream_read_times_out_when_process_never_replies`.

- Modify `src/oauth.rs`
  - Add a small internal `OAuthHttpTimeouts` or single `http_timeout` field on `DatabaseOAuthTokenProvider`.
  - Add `DatabaseOAuthTokenProvider::new_with_http_timeout`.
  - Thread the timeout through `refresh_token_sync`, `refresh_token_async`, metadata fetch, token refresh, and `send_oauth_request`.

- Modify `tests/oauth_storage_test.rs`
  - Use short OAuth HTTP timeout in `database_provider_refresh_times_out_slow_authorization_metadata`.

---

### Task 1: Make HTTP Upstream Timeouts Instance-Configurable

**Files:**
- Modify: `src/upstream/http.rs`
- Test: `tests/http_upstream_test.rs`

- [ ] **Step 1: Add the timeout settings type**

In `src/upstream/http.rs`, add this near the existing timeout constants:

```rust
#[derive(Clone, Copy, Debug)]
pub struct HttpUpstreamTimeouts {
    pub request: Duration,
    pub shutdown: Duration,
}

impl Default for HttpUpstreamTimeouts {
    fn default() -> Self {
        Self {
            request: HTTP_REQUEST_TIMEOUT,
            shutdown: HTTP_SHUTDOWN_TIMEOUT,
        }
    }
}
```

- [ ] **Step 2: Store timeouts on `HttpUpstream`**

Add the field:

```rust
timeouts: HttpUpstreamTimeouts,
```

Update `new_inner` to accept `timeouts: HttpUpstreamTimeouts` and assign it in `Self`.

- [ ] **Step 3: Keep existing constructors on defaults**

Update `new`:

```rust
Self::new_inner(namespace, url, headers, None, HttpUpstreamTimeouts::default())
```

Update `new_with_bearer_token_provider`:

```rust
Self::new_inner(
    namespace,
    url,
    headers,
    Some(Arc::new(bearer_token_provider)),
    HttpUpstreamTimeouts::default(),
)
```

- [ ] **Step 4: Add timeout-aware constructors**

Add these public constructors inside `impl HttpUpstream`:

```rust
pub fn new_with_timeouts(
    namespace: impl Into<String>,
    url: Url,
    headers: BTreeMap<String, String>,
    timeouts: HttpUpstreamTimeouts,
) -> Self {
    Self::new_inner(namespace, url, headers, None, timeouts)
}

pub fn new_with_bearer_token_provider_and_timeouts(
    namespace: impl Into<String>,
    url: Url,
    headers: BTreeMap<String, String>,
    bearer_token_provider: impl BearerTokenProvider + 'static,
    timeouts: HttpUpstreamTimeouts,
) -> Self {
    Self::new_inner(
        namespace,
        url,
        headers,
        Some(Arc::new(bearer_token_provider)),
        timeouts,
    )
}
```

- [ ] **Step 5: Use instance request timeout**

Change `send_with_timeout` to accept a duration:

```rust
async fn send_with_timeout(
    namespace: &str,
    request: reqwest::RequestBuilder,
    request_timeout: Duration,
) -> Result<reqwest::Response> {
    match timeout(request_timeout, request.send()).await {
        Ok(Ok(response)) => Ok(response),
        Ok(Err(source)) => Err(McpleaseError::UpstreamHttp {
            namespace: namespace.to_string(),
            source,
        }),
        Err(_) => Err(McpleaseError::InvalidConfig(format!(
            "http request to upstream {namespace} timed out after {}ms",
            request_timeout.as_millis()
        ))),
    }
}
```

Update every call site in `src/upstream/http.rs`:

```rust
send_with_timeout(&self.namespace, request, self.timeouts.request).await?
```

- [ ] **Step 6: Use instance shutdown timeout**

In `HttpUpstream::shutdown`, replace `HTTP_SHUTDOWN_TIMEOUT` reads with `self.timeouts.shutdown`.

- [ ] **Step 7: Update slow HTTP timeout tests**

In `tests/http_upstream_test.rs`, import `HttpUpstreamTimeouts` where `HttpUpstream` is imported.

In `http_upstream_request_times_out_slow_response`, construct the upstream with:

```rust
let upstream = HttpUpstream::new_with_timeouts(
    "slow",
    format!("{}/mcp", server.uri()).parse().unwrap(),
    BTreeMap::new(),
    HttpUpstreamTimeouts {
        request: Duration::from_millis(50),
        shutdown: Duration::from_secs(1),
    },
);
```

Change the elapsed assertion:

```rust
assert!(started.elapsed() < Duration::from_secs(1));
```

In `http_upstream_shutdown_times_out_delayed_delete`, construct the upstream with:

```rust
let upstream = HttpUpstream::new_with_timeouts(
    "github",
    format!("{}/mcp", server.uri()).parse().unwrap(),
    BTreeMap::new(),
    HttpUpstreamTimeouts {
        request: Duration::from_secs(30),
        shutdown: Duration::from_millis(50),
    },
);
```

Change the outer guard:

```rust
tokio::time::timeout(Duration::from_secs(1), upstream.shutdown())
```

- [ ] **Step 8: Run the focused HTTP tests**

Run:

```bash
cargo test --test http_upstream_test http_upstream_request_times_out_slow_response -- --nocapture
cargo test --test http_upstream_test http_upstream_shutdown_times_out_delayed_delete -- --nocapture
```

Expected: both pass in about 1 second total, not 30+ seconds.

---

### Task 2: Make Stdio Request Timeout Instance-Configurable

**Files:**
- Modify: `src/upstream/stdio.rs`
- Test: `tests/stdio_upstream_test.rs`

- [ ] **Step 1: Add timeout settings**

In `src/upstream/stdio.rs`, add near the timeout constants:

```rust
#[derive(Clone, Copy, Debug)]
pub struct StdioUpstreamTimeouts {
    pub request: Duration,
    pub shutdown: Duration,
    pub init_retry_delay: Duration,
}

impl Default for StdioUpstreamTimeouts {
    fn default() -> Self {
        Self {
            request: STDIO_REQUEST_TIMEOUT,
            shutdown: STDIO_SHUTDOWN_TIMEOUT,
            init_retry_delay: STDIO_INIT_RETRY_DELAY,
        }
    }
}
```

- [ ] **Step 2: Store timeouts on `StdioUpstream`**

Add the field:

```rust
timeouts: StdioUpstreamTimeouts,
```

Update `StdioUpstream::new` to set:

```rust
timeouts: StdioUpstreamTimeouts::default(),
```

- [ ] **Step 3: Add a timeout-aware constructor**

Add:

```rust
pub fn new_with_timeouts(
    namespace: impl Into<String>,
    command: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    timeouts: StdioUpstreamTimeouts,
) -> Self {
    Self {
        namespace: namespace.into(),
        command,
        args,
        env,
        timeouts,
        session: Mutex::new(None),
    }
}
```

Then make `new` delegate to `new_with_timeouts`.

- [ ] **Step 4: Pass request timeout into `read_response`**

Change the signature:

```rust
async fn read_response(
    namespace: &str,
    stdout: &mut BufReader<ChildStdout>,
    expected_id: u64,
    request_timeout: Duration,
) -> Result<JsonRpcResponse>
```

Inside it, replace `STDIO_REQUEST_TIMEOUT` with `request_timeout`.

At call sites, pass:

```rust
self.timeouts.request
```

- [ ] **Step 5: Use instance retry delay and shutdown timeout**

Replace direct `STDIO_INIT_RETRY_DELAY` sleeps in methods with:

```rust
tokio::time::sleep(self.timeouts.init_retry_delay).await;
```

Replace `STDIO_SHUTDOWN_TIMEOUT` in `shutdown` with:

```rust
self.timeouts.shutdown
```

- [ ] **Step 6: Update the slow stdio test**

In `tests/stdio_upstream_test.rs`, import `StdioUpstreamTimeouts` where `StdioUpstream` is imported.

Change `stdio_upstream_read_times_out_when_process_never_replies` to:

```rust
let upstream = StdioUpstream::new_with_timeouts(
    "hang",
    "sh".to_string(),
    vec!["-c".to_string(), "while read line; do :; done".to_string()],
    BTreeMap::new(),
    StdioUpstreamTimeouts {
        request: std::time::Duration::from_millis(50),
        shutdown: std::time::Duration::from_secs(5),
        init_retry_delay: std::time::Duration::from_millis(1),
    },
);
```

Change the elapsed assertion:

```rust
assert!(started.elapsed() < std::time::Duration::from_secs(1));
```

- [ ] **Step 7: Run the focused stdio test**

Run:

```bash
cargo test --test stdio_upstream_test stdio_upstream_read_times_out_when_process_never_replies -- --nocapture
```

Expected: pass in about 1 second, not 30 seconds.

---

### Task 3: Make OAuth HTTP Timeout Provider-Configurable

**Files:**
- Modify: `src/oauth.rs`
- Test: `tests/oauth_storage_test.rs`

- [ ] **Step 1: Store HTTP timeout on `DatabaseOAuthTokenProvider`**

Change the struct:

```rust
pub struct DatabaseOAuthTokenProvider {
    path: PathBuf,
    http_timeout: std::time::Duration,
}
```

Update `new`:

```rust
pub fn new(path: PathBuf) -> Self {
    Self {
        path,
        http_timeout: OAUTH_HTTP_TIMEOUT,
    }
}
```

- [ ] **Step 2: Add timeout-aware constructor**

Add:

```rust
pub fn new_with_http_timeout(path: PathBuf, http_timeout: std::time::Duration) -> Self {
    Self { path, http_timeout }
}
```

- [ ] **Step 3: Thread timeout through refresh**

Change:

```rust
let refreshed = refresh_token_sync(&token, &client, &refresh_token)?;
```

to:

```rust
let refreshed = refresh_token_sync(&token, &client, &refresh_token, self.http_timeout)?;
```

Update signatures:

```rust
fn refresh_token_sync(
    token: &OAuthToken,
    client: &OAuthClient,
    refresh_token: &str,
    http_timeout: std::time::Duration,
) -> Result<OAuthToken>

async fn refresh_token_async(
    token: &OAuthToken,
    client: &OAuthClient,
    refresh_token: &str,
    http_timeout: std::time::Duration,
) -> Result<OAuthToken>
```

Inside `refresh_token_sync`, call:

```rust
runtime.block_on(refresh_token_async(&token, &client, &refresh_token, http_timeout))
```

- [ ] **Step 4: Pass timeout into OAuth HTTP helpers**

Update helper signatures:

```rust
async fn fetch_authorization_server_metadata(
    http: &reqwest::Client,
    authorization_server: &Url,
    http_timeout: std::time::Duration,
) -> Result<AuthorizationServerMetadata>

async fn refresh_access_token(
    http: &reqwest::Client,
    token: &OAuthToken,
    client: &OAuthClient,
    refresh_token: &str,
    metadata: &AuthorizationServerMetadata,
    http_timeout: std::time::Duration,
) -> Result<OAuthToken>

async fn send_oauth_request(
    request: reqwest::RequestBuilder,
    http_timeout: std::time::Duration,
) -> Result<reqwest::Response>
```

Replace `OAUTH_HTTP_TIMEOUT` in `send_oauth_request` with `http_timeout`.

Update call sites to pass `http_timeout`.

- [ ] **Step 5: Update the slow OAuth test**

In `tests/oauth_storage_test.rs`, change:

```rust
let provider = DatabaseOAuthTokenProvider::new(file.path().to_path_buf());
```

to:

```rust
let provider = DatabaseOAuthTokenProvider::new_with_http_timeout(
    file.path().to_path_buf(),
    Duration::from_millis(50),
);
```

Change:

```rust
assert!(started.elapsed() < Duration::from_secs(31));
```

to:

```rust
assert!(started.elapsed() < Duration::from_secs(1));
```

- [ ] **Step 6: Run the focused OAuth test**

Run:

```bash
cargo test --test oauth_storage_test database_provider_refresh_times_out_slow_authorization_metadata -- --nocapture
```

Expected: pass in about 1 second, not 30 seconds.

---

### Task 4: Full Verification and Cleanup

**Files:**
- Verify all files touched above.

- [ ] **Step 1: Format**

Run:

```bash
cargo fmt
```

Expected: no errors.

- [ ] **Step 2: Run focused timeout tests together**

Run:

```bash
cargo test http_upstream_request_times_out_slow_response stdio_upstream_read_times_out_when_process_never_replies database_provider_refresh_times_out_slow_authorization_metadata -- --nocapture
```

If Cargo does not accept multiple filters as intended, run the three focused commands from Tasks 1-3 instead.

Expected: the timeout tests pass without a 30 second wall-clock wait.

- [ ] **Step 3: Run relevant integration suites**

Run:

```bash
cargo test --test http_upstream_test
cargo test --test stdio_upstream_test
cargo test --test oauth_storage_test
```

Expected: all pass.

- [ ] **Step 4: Run full test suite**

Run:

```bash
cargo test
```

Expected: all pass.

- [ ] **Step 5: Commit**

Run:

```bash
git add src/upstream/http.rs src/upstream/stdio.rs src/oauth.rs tests/http_upstream_test.rs tests/stdio_upstream_test.rs tests/oauth_storage_test.rs docs/superpowers/plans/2026-07-07-fast-timeout-tests.md
git commit -m "test: speed up timeout coverage"
```

Expected: commit succeeds.

---

## Self-Review

- Spec coverage: covers all timeout tests that currently wait against 30 second production constants: HTTP request, stdio read, and OAuth metadata refresh. Also covers HTTP shutdown timeout even though it is already one second, because it uses the same pattern.
- Placeholder scan: no TODO/TBD placeholders are present.
- Type consistency: timeout config names are consistent within each subsystem: `HttpUpstreamTimeouts`, `StdioUpstreamTimeouts`, and `new_with_http_timeout`.
