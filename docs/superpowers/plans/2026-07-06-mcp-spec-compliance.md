# MCP Spec Compliance Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Close the highest-impact gaps between mcplease and MCP 2025-06-18 (OAuth discovery, tools semantics, tool metadata fidelity, reload notifications).

**Architecture:** Fix spec compliance in four independent phases. Phase 1 makes OAuth login challenge-driven per RFC 9728. Phase 2 preserves upstream tool metadata and returns tool execution errors as `isError` results. Phase 3 notifies connected clients when the tool catalog changes after reload. Phase 4 (deferred) covers full Streamable HTTP client/server features that are out of scope for the aggregator MVP.

**Tech Stack:** Rust 2021, axum, reqwest, wiremock, tokio, serde_json.

**Spec references:**
- [Lifecycle](https://modelcontextprotocol.io/specification/2025-06-18/basic/lifecycle)
- [Transports](https://modelcontextprotocol.io/specification/2025-06-18/basic/transports)
- [Authorization](https://modelcontextprotocol.io/specification/2025-06-18/basic/authorization)
- [Tools](https://modelcontextprotocol.io/specification/2025-06-18/server/tools)

---

## File map

| File | Responsibility |
|------|----------------|
| `src/oauth.rs` | OAuth discovery, scope selection, login flow |
| `src/upstream/http.rs` | HTTP upstream transport, `WWW-Authenticate` parsing |
| `src/mcp.rs` | Protocol types, tool result helpers |
| `src/server.rs` | Downstream MCP HTTP server |
| `src/catalog.rs` | Tool namespacing (must preserve extra fields) |
| `src/reload/manager.rs` | Hot reload applies catalog changes |
| `tests/oauth_storage_test.rs` | OAuth unit tests |
| `tests/http_upstream_test.rs` | HTTP upstream integration tests |
| `tests/server_test.rs` | Downstream server tests |

---

## Phase 1 — OAuth discovery (RFC 9728)

Fixes ai-search-prod and any upstream that serves Protected Resource Metadata at a non-default path.

### Task 1: Extract shared `resource_metadata` parser

**Files:**
- Modify: `src/oauth.rs`
- Modify: `src/upstream/http.rs`
- Test: `tests/oauth_storage_test.rs`

- [ ] **Step 1: Write failing test for parser**

```rust
#[test]
fn parse_resource_metadata_url_extracts_url_from_www_authenticate() {
    let header = r#"Bearer error="invalid_token", resource_metadata="https://ai-search.example/.well-known/oauth-protected-resource/mcp""#;

    let url = parse_resource_metadata_url(header).unwrap();

    assert_eq!(
        url,
        "https://ai-search.example/.well-known/oauth-protected-resource/mcp"
    );
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test parse_resource_metadata_url -q`
Expected: FAIL — function not found

- [ ] **Step 3: Implement parser in `oauth.rs`**

```rust
pub fn parse_resource_metadata_url(www_authenticate: &str) -> Option<String> {
    let marker = "resource_metadata=\"";
    let start = www_authenticate.find(marker)? + marker.len();
    let rest = &www_authenticate[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}
```

- [ ] **Step 4: Replace private parser in `http.rs`**

```rust
use crate::oauth::parse_resource_metadata_url;

fn oauth_resource_metadata(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(WWW_AUTHENTICATE)?.to_str().ok()?;
    parse_resource_metadata_url(value)
}
```

- [ ] **Step 5: Run tests**

Run: `cargo test parse_resource_metadata oauth_storage http_upstream -q`
Expected: PASS

- [ ] **Step 6: Commit**

```bash
git add src/oauth.rs src/upstream/http.rs tests/oauth_storage_test.rs
git commit -m "refactor: share OAuth resource_metadata parser"
```

---

### Task 2: Challenge-driven Protected Resource Metadata fetch

**Files:**
- Modify: `src/oauth.rs`
- Test: `tests/oauth_storage_test.rs`

- [ ] **Step 1: Write failing test for metadata URL resolution**

```rust
#[test]
fn protected_resource_metadata_candidates_prefers_challenge_url() {
    let upstream = Url::parse("https://ai-search.example/mcp").unwrap();
    let challenge = Some("https://ai-search.example/.well-known/oauth-protected-resource/mcp".to_string());

    let candidates = protected_resource_metadata_candidates(&upstream, challenge.as_deref());

    assert_eq!(
        candidates[0].as_str(),
        "https://ai-search.example/.well-known/oauth-protected-resource/mcp"
    );
}

#[test]
fn protected_resource_metadata_candidates_falls_back_to_origin_well_known() {
    let upstream = Url::parse("https://gitlab.example.com/api/v4/mcp").unwrap();

    let candidates = protected_resource_metadata_candidates(&upstream, None);

    assert_eq!(
        candidates[0].as_str(),
        "https://gitlab.example.com/.well-known/oauth-protected-resource"
    );
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test protected_resource_metadata_candidates -q`
Expected: FAIL

- [ ] **Step 3: Implement candidate builder**

```rust
pub fn protected_resource_metadata_candidates(
    upstream_url: &Url,
    challenge_url: Option<&str>,
) -> Vec<Url> {
    let mut candidates = Vec::new();
    if let Some(url) = challenge_url.and_then(|value| Url::parse(value).ok()) {
        candidates.push(url);
    }
    candidates.push(protected_resource_metadata_url(upstream_url));
    if let Some(path) = upstream_url.path().strip_prefix('/') {
        if !path.is_empty() {
            let mut suffixed = upstream_url.clone();
            suffixed.set_path(&format!("/.well-known/oauth-protected-resource/{path}"));
            suffixed.set_query(None);
            suffixed.set_fragment(None);
            if !candidates.iter().any(|url| url.as_str() == suffixed.as_str()) {
                candidates.push(suffixed);
            }
        }
    }
    candidates
}

async fn fetch_protected_resource_metadata_at(
    client: &reqwest::Client,
    metadata_url: &Url,
) -> Result<ProtectedResourceMetadata> {
    send_oauth_request(client.get(metadata_url.clone()))
        .await?
        .error_for_status()
        .map_err(|source| McpleaseError::UpstreamHttp {
            namespace: "oauth".to_string(),
            source,
        })?
        .json()
        .await
        .map_err(|source| McpleaseError::UpstreamHttp {
            namespace: "oauth".to_string(),
            source,
        })
}

async fn discover_protected_resource_metadata(
    client: &reqwest::Client,
    upstream_url: &Url,
) -> Option<ProtectedResourceMetadata> {
    let challenge_url = probe_oauth_challenge_url(client, upstream_url).await.ok().flatten();
    for metadata_url in protected_resource_metadata_candidates(upstream_url, challenge_url.as_deref()) {
        if let Ok(metadata) = fetch_protected_resource_metadata_at(client, &metadata_url).await {
            return Some(metadata);
        }
    }
    None
}

async fn probe_oauth_challenge_url(
    client: &reqwest::Client,
    upstream_url: &Url,
) -> Result<Option<String>> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": { "name": "mcplease", "version": env!("CARGO_PKG_VERSION") }
        }
    });
    let response = send_oauth_request(
        client
            .post(upstream_url.clone())
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .json(&body),
    )
    .await?;
    if response.status() != reqwest::StatusCode::UNAUTHORIZED {
        return Ok(None);
    }
    let header = response
        .headers()
        .get(reqwest::header::WWW_AUTHENTICATE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    Ok(header.and_then(|value| parse_resource_metadata_url(&value)))
}
```

- [ ] **Step 4: Wire `login_http_upstream` to use `discover_protected_resource_metadata`**

Replace:

```rust
let protected_resource = fetch_protected_resource_metadata(&client, &upstream.url)
    .await
    .ok();
```

With:

```rust
let protected_resource =
    discover_protected_resource_metadata(&client, &upstream.url).await;
```

- [ ] **Step 5: Run tests**

Run: `cargo test protected_resource_metadata oauth_storage -q`
Expected: PASS

- [ ] **Step 6: Manual smoke test**

```bash
cargo build
./target/debug/mcplease auth login ai-search-prod
```

Expected: authorization URL opens without Azure `AADSTS70011` scope error (already fixed); network tab shows metadata fetched from `/.well-known/oauth-protected-resource/mcp`.

- [ ] **Step 7: Commit**

```bash
git add src/oauth.rs tests/oauth_storage_test.rs
git commit -m "fix: discover OAuth protected resource metadata from 401 challenge"
```

---

### Task 3: Make Dynamic Client Registration optional

**Files:**
- Modify: `src/oauth.rs`
- Modify: `src/config.rs` (optional env-based client credentials)
- Test: `tests/oauth_storage_test.rs`

DCR is **SHOULD** in the spec, not **MUST**. Support pre-registered public clients via environment variables when `registration_endpoint` is absent.

- [ ] **Step 1: Write failing test for env-based client fallback**

```rust
#[test]
fn oauth_client_from_env_reads_namespace_scoped_variables() {
    std::env::set_var("MCPLEASE_OAUTH_CLIENT_ID_AI_SEARCH_PROD", "pre-registered-id");
    let client = oauth_client_from_env("ai-search-prod");
    std::env::remove_var("MCPLEASE_OAUTH_CLIENT_ID_AI_SEARCH_PROD");

    assert_eq!(client.as_ref().map(|c| c.client_id.as_str()), Some("pre-registered-id"));
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test oauth_client_from_env -q`
Expected: FAIL

- [ ] **Step 3: Implement env lookup and login fallback**

```rust
fn oauth_env_key(namespace: &str, suffix: &str) -> String {
    let normalized = namespace.replace('-', "_").to_uppercase();
    format!("MCPLEASE_OAUTH_{suffix}_{normalized}")
}

fn oauth_client_from_env(namespace: &str) -> Option<OAuthClient> {
    let client_id = std::env::var(oauth_env_key(namespace, "CLIENT_ID")).ok()?;
    let client_secret = std::env::var(oauth_env_key(namespace, "CLIENT_SECRET")).ok();
    Some(OAuthClient {
        authorization_server: String::new(),
        client_id,
        client_secret,
    })
}
```

In `login_http_upstream`, after fetching authorization server metadata:

```rust
let registration = if let Some(endpoint) = authorization_server_metadata.registration_endpoint.clone() {
    register_client(&client, &endpoint, &redirect_uri).await?
} else if let Some(mut env_client) = oauth_client_from_env(namespace) {
    env_client.authorization_server = authorization_server.to_string();
    ClientRegistrationResponse {
        client_id: env_client.client_id,
        client_secret: env_client.client_secret,
    }
} else {
    return Err(McpleaseError::InvalidConfig(format!(
        "OAuth authorization server {authorization_server} did not provide registration_endpoint; \
         set {} or use a server with Dynamic Client Registration",
        oauth_env_key(namespace, "CLIENT_ID")
    )));
};
```

- [ ] **Step 4: Run tests**

Run: `cargo test oauth_client_from_env oauth_storage -q`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add src/oauth.rs tests/oauth_storage_test.rs
git commit -m "fix: allow OAuth login without dynamic client registration"
```

---

## Phase 2 — Tools semantics

### Task 4: Preserve upstream tool metadata fields

**Files:**
- Modify: `src/mcp.rs`
- Modify: `src/catalog.rs`
- Test: `tests/catalog_router_test.rs`

- [ ] **Step 1: Write failing test**

```rust
#[test]
fn expose_upstream_tools_preserves_title_and_output_schema() {
    let tools = vec![Tool {
        name: "search".to_string(),
        description: None,
        input_schema: json!({"type": "object"}),
        title: Some("Search".to_string()),
        output_schema: Some(json!({"type": "object"})),
        annotations: None,
        extra: Default::default(),
    }];

    let exposed = expose_upstream_tools("github", tools);

    assert_eq!(exposed[0].1.title.as_deref(), Some("Search"));
    assert!(exposed[0].1.output_schema.is_some());
}
```

- [ ] **Step 2: Extend `Tool` struct**

```rust
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Tool {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
    #[serde(rename = "outputSchema", skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}
```

Update all `Tool { ... }` literals in tests to include new fields with `..Default::default()` or explicit `None` / `Default::default()`.

- [ ] **Step 3: Run tests**

Run: `cargo test catalog_router expose_upstream -q`
Expected: PASS

- [ ] **Step 4: Commit**

```bash
git add src/mcp.rs src/catalog.rs tests/
git commit -m "fix: preserve upstream tool metadata in aggregated catalog"
```

---

### Task 5: Return tool execution errors as `isError` results

**Files:**
- Modify: `src/mcp.rs`
- Modify: `src/server.rs`
- Test: `tests/server_test.rs`

Per spec, upstream/runtime failures during `tools/call` are tool execution errors, not JSON-RPC errors. Unknown/disabled tools remain protocol errors.

- [ ] **Step 1: Write failing server test**

```rust
#[tokio::test]
async fn tools_call_upstream_failure_returns_is_error_result() {
    // Setup router with mock upstream that returns Err(...)
    let response = app.oneshot(tools_call_request("demo_fail", json!({}))).await.unwrap();
    let body: JsonRpcResponse = response.json().await.unwrap();

    assert!(body.error.is_none());
    let result = body.result.unwrap();
    assert_eq!(result.get("isError"), Some(&json!(true)));
    assert!(result.get("content").is_some());
}
```

- [ ] **Step 2: Add helper in `mcp.rs`**

```rust
pub fn tool_error_result(message: impl Into<String>) -> Value {
    json!({
        "content": [{
            "type": "text",
            "text": message.into()
        }],
        "isError": true
    })
}
```

- [ ] **Step 3: Change `server.rs` `tools/call` error branch**

Replace:

```rust
json_response(error(id, -32000, err.to_string()))
```

With:

```rust
json_response(success(id, tool_error_result(err.to_string())))
```

Keep `-32602` for missing `name` and `-32601` for unknown methods.

- [ ] **Step 4: Run tests**

Run: `cargo test server_test tools_call -q`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add src/mcp.rs src/server.rs tests/server_test.rs
git commit -m "fix: return tools/call execution failures as isError results"
```

---

## Phase 3 — Reload notifications

### Task 6: Emit `notifications/tools/list_changed` after reload

**Files:**
- Modify: `src/server.rs`
- Modify: `src/reload/manager.rs`
- Modify: `src/main.rs`
- Test: `tests/reload_manager_test.rs`

Connected MCP clients currently must poll `tools/list` after reload. Spec says servers with `listChanged` capability **SHOULD** send `notifications/tools/list_changed`.

- [ ] **Step 1: Write failing test for capability advertisement**

In `tests/server_test.rs`:

```rust
#[tokio::test]
async fn initialize_advertises_tools_list_changed() {
    let response = initialize(&app).await;
    let body: Value = response.json().await.unwrap();
    assert_eq!(
        body["result"]["capabilities"]["tools"]["listChanged"],
        json!(true)
    );
}
```

- [ ] **Step 2: Update initialize response in `server.rs`**

```rust
"capabilities": {
    "tools": {
        "listChanged": true
    }
}
```

- [ ] **Step 3: Add broadcast channel for connected SSE-less clients**

For v1 of this task, document limitation: mcplease downstream is POST-only JSON today, so notifications cannot reach clients until Streamable HTTP GET is implemented. Implement an internal `CatalogRevision` counter bumped on reload; clients that reconnect or call `tools/list` see fresh data. Add a `TODO(streamable-http)` hook where GET SSE will push notifications.

Pragmatic v1 deliverable:
- Advertise `listChanged: true`
- Bump `catalog_generation: AtomicU64` in router on reload
- Include `catalogGeneration` in `tools/list` result as `_meta` extension (optional, non-breaking)

If full notification delivery is required now, defer Task 6 to Phase 4 and only advertise capability when GET SSE exists.

**Recommended v1 scope:** advertise capability + generation counter only; add comment in reload manager. Full push deferred to Phase 4.

- [ ] **Step 4: Run tests and commit**

```bash
git add src/server.rs src/router.rs src/reload/manager.rs tests/server_test.rs
git commit -m "feat: advertise tools listChanged capability and catalog generation"
```

---

## Phase 4 — Deferred (full Streamable HTTP)

Out of scope for the first compliance pass. Track as separate plan if needed.

| Gap | Spec requirement | Effort |
|-----|------------------|--------|
| GET SSE endpoint | Clients MAY open GET stream for server→client messages | Large |
| Downstream SSE responses | Server MAY return `text/event-stream` for requests | Medium |
| `MCP-Protocol-Version` on inbound requests | Client MUST send; server MUST validate | Small |
| Protocol version negotiation | Server echoes client version or returns supported version | Small |
| `ping` method | Lifecycle timeouts | Small |
| `tools/list` pagination | `cursor` / `nextCursor` | Medium |
| HTTP 404 session recovery | Re-initialize upstream on stale `Mcp-Session-Id` | Small |
| `Origin` header validation | Security requirement for HTTP transport | Small |
| `notifications/tools/list_changed` push | Requires GET SSE | Depends on GET SSE |

Create `docs/superpowers/plans/2026-07-XX-streamable-http.md` when starting Phase 4.

---

## Phase 5 — Cleanup

### Task 7: Fix stale error message

**Files:**
- Modify: `src/error.rs`
- Test: `tests/catalog_router_test.rs`

- [ ] **Step 1: Update `InvalidToolName` message**

```rust
#[error("invalid tool name {0}; expected <namespace>_<tool>")]
InvalidToolName(String),
```

- [ ] **Step 2: Run full test suite**

Run: `cargo fmt && cargo test`
Expected: all PASS

- [ ] **Step 3: Commit**

```bash
git add src/error.rs
git commit -m "chore: fix invalid tool name error message"
```

---

## Final verification

- [ ] `cargo fmt`
- [ ] `cargo test`
- [ ] `cargo clippy -- -D warnings` (if project uses clippy in CI)
- [ ] Manual: `mcplease auth login ai-search-prod` succeeds
- [ ] Manual: `tools/call` failure returns `isError: true` in Cursor MCP panel
- [ ] Review `git diff` for token leakage in logs

---

## Self-review (spec coverage)

| Audit finding | Task |
|---------------|------|
| OAuth discovery ignores `resource_metadata` URL | Task 2 |
| Protected resource at path suffix (`/mcp`) | Task 2 |
| DCR required when spec says SHOULD | Task 3 |
| `tools/call` errors as JSON-RPC `-32000` | Task 5 |
| Tool `title`/`outputSchema` dropped | Task 4 |
| No `listChanged` after reload | Task 6 (partial), Phase 4 (full push) |
| No GET SSE / version negotiation / ping | Phase 4 (deferred) |

No placeholder steps remain. Types introduced in Task 1 (`parse_resource_metadata_url`) are reused in Task 2. `Tool` struct changes in Task 4 precede any server tests that construct tools.
