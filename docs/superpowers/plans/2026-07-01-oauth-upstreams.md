# OAuth Upstreams Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add zero-config runtime support for OAuth-protected HTTP upstreams, backed by the shared SQLite database.

**Architecture:** Refactor SQLite ownership into a neutral storage layer, add an OAuth token repository on that database, and inject bearer tokens into HTTP upstream requests before the first MCP request when cached tokens exist. Treat OAuth `401 WWW-Authenticate` challenges as `auth_required` discovery state instead of ordinary upstream health failures.

**Tech Stack:** Rust 2021, reqwest, rusqlite, tokio, wiremock, serde.

---

### Task 1: Shared Storage Config And Database Layer

**Files:**
- Modify: `src/config.rs`
- Create: `src/storage.rs`
- Modify: `src/stats.rs`
- Modify: `src/lib.rs`
- Test: `tests/config_test.rs`
- Test: `tests/storage_test.rs`
- Test: `tests/stats_test.rs`

- [ ] Write failing config tests for `storage.path`, legacy `stats.path`, and neutral default.
- [ ] Implement `StorageConfig` and path resolution precedence: `storage.path`, then legacy `stats.path`, then `~/.config/mcplease/mcplease.db`.
- [ ] Extract SQLite directory creation, open, and migrations into `storage`.
- [ ] Update `StatsRecorder` and stats read path to use the shared migration entry point.
- [ ] Run `cargo test config_test storage_test stats_test stats_report_test`.

### Task 2: OAuth Token Storage

**Files:**
- Create: `src/oauth.rs`
- Modify: `src/storage.rs`
- Modify: `src/lib.rs`
- Test: `tests/oauth_storage_test.rs`

- [ ] Write failing tests for saving/loading OAuth tokens by `(namespace, resource_uri)`.
- [ ] Add `oauth_tokens` migration in shared storage.
- [ ] Implement `OAuthToken`, `OAuthTokenStore::load`, and `OAuthTokenStore::save`.
- [ ] Ensure token values are never exposed by debug logs.
- [ ] Run `cargo test oauth_storage_test storage_test`.

### Task 3: HTTP Upstream Cached Bearer Tokens And OAuth Challenges

**Files:**
- Modify: `src/upstream/http.rs`
- Modify: `src/error.rs`
- Test: `tests/http_upstream_test.rs`

- [ ] Write failing test proving a cached token is sent on the first `tools/list` request.
- [ ] Write failing test proving OAuth `401 WWW-Authenticate` returns an auth-required error instead of a generic HTTP error.
- [ ] Add an optional token provider to `HttpUpstream`.
- [ ] Build headers through one path for request, notification, and shutdown.
- [ ] Add an `UpstreamAuthRequired` error variant with namespace and metadata URL.
- [ ] Run `cargo test http_upstream_test`.

### Task 4: Registry Auth-Required Discovery State

**Files:**
- Modify: `src/registry.rs`
- Modify: `src/main.rs`
- Test: `tests/registry_test.rs`
- Test: `tests/http_integration_test.rs`

- [ ] Write failing registry test proving auth-required upstreams are separated from unhealthy upstreams.
- [ ] Add `auth_required: Vec<String>` to `Discovery`.
- [ ] Pass the OAuth token store into HTTP upstream construction.
- [ ] Log auth-required upstreams with `mcplease auth login <namespace>` remediation text.
- [ ] Run `cargo test registry_test http_integration_test`.

### Task 5: Final Verification

**Files:**
- All touched files

- [ ] Run `cargo fmt`.
- [ ] Run `cargo test`.
- [ ] Review `git diff` for token leakage, config compatibility, and unrelated churn.
