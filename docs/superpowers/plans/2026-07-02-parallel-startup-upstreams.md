# Parallel Startup Upstreams Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Start enabled upstream discovery concurrently during daemon startup so one slow upstream does not block all other upstreams.

**Architecture:** Keep per-upstream discovery isolated in `discover_upstream`, run all enabled startup discoveries concurrently in `discover_with_factory`, then merge completed results in deterministic namespace order. Use `FuturesUnordered` for borrowed async concurrency instead of `tokio::spawn`, avoiding `'static` bounds on the test factory and avoiding full `AppConfig` clones per upstream.

**Tech Stack:** Rust 2021, Tokio, `futures-util::stream::FuturesUnordered`, existing `UpstreamTransport` abstraction, existing registry tests.

---

## File Structure

- Modify `Cargo.toml`: add direct `futures-util` dependency because `src/registry.rs` will import it directly.
- Modify `src/registry.rs`: change `discover_with_factory` from sequential `for` + `.await` to concurrent collection + deterministic merge.
- Modify `tests/registry_test.rs`: add a concurrency regression test using `tokio::sync::Barrier` and `tokio::time::timeout`.
- No changes to `src/reload/manager.rs`: hot reload can remain sequential because the request is specifically daemon startup and reload actions intentionally mutate the live router one namespace at a time.

## Design Notes

- Keep `discover_upstream` unchanged as the unit of work. It already handles initialize failure, auth-required classification, tools/list failure, shutdown on failed discovery, and known-tool recording.
- Do not mutate `ToolCatalog` concurrently. Catalog merging stays single-threaded after discovery results complete.
- Preserve deterministic output by sorting completed `(namespace, SingleDiscovery)` pairs by namespace before calling `merge_single_discovery`.
- Remove the duplicate `log_upstream_preparation` call from `discover_with_factory`. `discover_upstream` already logs it, and concurrent startup would make duplicate logs noisier.
- Startup parallelism means all enabled upstreams begin discovery before the first slow upstream finishes. Final catalog insertion remains deterministic.

---

### Task 1: Add Concurrency Regression Test

**Files:**
- Modify: `tests/registry_test.rs`

- [ ] **Step 1: Add imports for barrier and timeout**

Change the imports at the top of `tests/registry_test.rs` from:

```rust
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};
```

to:

```rust
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
```

Add this Tokio import after the existing `serde_json` import block:

```rust
use tokio::{sync::Barrier, time::timeout};
```

- [ ] **Step 2: Extend `FakeUpstream` with an optional initialize barrier**

Change `FakeUpstream` from:

```rust
struct FakeUpstream {
    fail_initialize: bool,
    fail_list: bool,
    auth_required: bool,
    shutdown_calls: Option<Arc<AtomicUsize>>,
}
```

to:

```rust
struct FakeUpstream {
    fail_initialize: bool,
    fail_list: bool,
    auth_required: bool,
    shutdown_calls: Option<Arc<AtomicUsize>>,
    initialize_barrier: Option<Arc<Barrier>>,
}
```

Change `initialize` from:

```rust
async fn initialize(&self) -> Result<()> {
    if self.auth_required {
        return Err(McpleaseError::UpstreamAuthRequired {
            namespace: "github".to_string(),
            metadata: "; metadata: https://example.com/.well-known/oauth-protected-resource"
                .to_string(),
        });
    }
    if self.fail_initialize {
        return Err(McpleaseError::InvalidConfig("init failed".to_string()));
    }
    Ok(())
}
```

to:

```rust
async fn initialize(&self) -> Result<()> {
    if let Some(barrier) = &self.initialize_barrier {
        barrier.wait().await;
    }
    if self.auth_required {
        return Err(McpleaseError::UpstreamAuthRequired {
            namespace: "github".to_string(),
            metadata: "; metadata: https://example.com/.well-known/oauth-protected-resource"
                .to_string(),
        });
    }
    if self.fail_initialize {
        return Err(McpleaseError::InvalidConfig("init failed".to_string()));
    }
    Ok(())
}
```

- [ ] **Step 3: Update existing `FakeUpstream` literals**

For every existing `FakeUpstream { ... }` literal in `tests/registry_test.rs`, add:

```rust
initialize_barrier: None,
```

For example:

```rust
Arc::new(FakeUpstream {
    fail_initialize: false,
    fail_list: false,
    auth_required: false,
    shutdown_calls: None,
    initialize_barrier: None,
})
```

- [ ] **Step 4: Add a failing test that proves startup discovery is concurrent**

Add this test before `fn upstream_config`:

```rust
#[tokio::test]
async fn discovery_initializes_enabled_upstreams_concurrently() {
    let config = AppConfig {
        version: 1,
        server: ServerConfig {
            listen: "127.0.0.1:7331".parse().unwrap(),
        },
        storage: test_storage_config(),
        stats: test_stats_config(),
        upstreams: BTreeMap::from([
            (
                "github".to_string(),
                upstream_config("http://127.0.0.1:1/mcp", true),
            ),
            (
                "linear".to_string(),
                upstream_config("http://127.0.0.1:2/mcp", true),
            ),
        ]),
    };
    let barrier = Arc::new(Barrier::new(2));

    let result = timeout(Duration::from_millis(250), {
        let barrier = barrier.clone();
        discover_with_factory(&config, move |_, _| {
            Arc::new(FakeUpstream {
                fail_initialize: false,
                fail_list: false,
                auth_required: false,
                shutdown_calls: None,
                initialize_barrier: Some(barrier.clone()),
            })
        })
    })
    .await;

    let discovery = result.expect("enabled upstreams should initialize concurrently");
    let names: Vec<_> = discovery
        .catalog
        .list_tools()
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert_eq!(names, vec!["github_search", "linear_search"]);
}
```

- [ ] **Step 5: Run the new test and verify it fails before implementation**

Run:

```bash
cargo test discovery_initializes_enabled_upstreams_concurrently --test registry_test
```

Expected: FAIL by timeout with message:

```text
enabled upstreams should initialize concurrently
```

The failure proves the current sequential startup waits at the first upstream's barrier and never starts the second upstream.

- [ ] **Step 6: Commit the failing test**

```bash
git add tests/registry_test.rs
git commit -m "test: cover concurrent startup upstream discovery"
```

---

### Task 2: Implement Concurrent Startup Discovery

**Files:**
- Modify: `Cargo.toml`
- Modify: `src/registry.rs`

- [ ] **Step 1: Add direct `futures-util` dependency**

Change the dependency section in `Cargo.toml` by adding:

```toml
futures-util = "0.3"
```

The dependency block should include:

```toml
base64 = "0.22"
clap = { version = "4", features = ["derive", "env"] }
crossterm = "0.28"
futures-util = "0.3"
notify = "7"
```

- [ ] **Step 2: Import stream helpers in `src/registry.rs`**

Add this import near the top of `src/registry.rs`:

```rust
use futures_util::stream::{FuturesUnordered, StreamExt};
```

The top imports should start like this:

```rust
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use futures_util::stream::{FuturesUnordered, StreamExt};
use tracing::{debug, info, warn};
```

- [ ] **Step 3: Replace sequential discovery loop with concurrent discovery collection**

Replace the body of `discover_with_factory` from:

```rust
pub async fn discover_with_factory<F>(config: &AppConfig, factory: F) -> Discovery
where
    F: Fn(&str, &UpstreamConfig) -> BoxedUpstream,
{
    let mut catalog = ToolCatalog::default();
    let mut upstreams = BTreeMap::new();
    let mut unhealthy = Vec::new();
    let mut auth_required = Vec::new();

    debug!(
        upstream_count = config.upstreams.len(),
        "starting upstream discovery"
    );

    for (namespace, upstream_config) in &config.upstreams {
        if !upstream_config.enabled() {
            debug!(%namespace, "upstream disabled, skipping");
            continue;
        }

        log_upstream_preparation(namespace, upstream_config);

        let result = discover_upstream(config, namespace, |ns, cfg| factory(ns, cfg)).await;
        merge_single_discovery(
            namespace,
            result,
            &mut catalog,
            &mut upstreams,
            &mut unhealthy,
            &mut auth_required,
        )
        .await;
    }

    Discovery {
        catalog,
        upstreams,
        unhealthy,
        auth_required,
    }
}
```

with:

```rust
pub async fn discover_with_factory<F>(config: &AppConfig, factory: F) -> Discovery
where
    F: Fn(&str, &UpstreamConfig) -> BoxedUpstream,
{
    let mut catalog = ToolCatalog::default();
    let mut upstreams = BTreeMap::new();
    let mut unhealthy = Vec::new();
    let mut auth_required = Vec::new();

    debug!(
        upstream_count = config.upstreams.len(),
        "starting upstream discovery"
    );

    let mut discoveries = FuturesUnordered::new();
    for (namespace, upstream_config) in &config.upstreams {
        if !upstream_config.enabled() {
            debug!(%namespace, "upstream disabled, skipping");
            continue;
        }

        discoveries.push(async {
            let result = discover_upstream(config, namespace, |ns, cfg| factory(ns, cfg)).await;
            (namespace.as_str(), result)
        });
    }

    let mut results = Vec::new();
    while let Some(result) = discoveries.next().await {
        results.push(result);
    }
    results.sort_by(|(left, _), (right, _)| left.cmp(right));

    for (namespace, result) in results {
        merge_single_discovery(
            namespace,
            result,
            &mut catalog,
            &mut upstreams,
            &mut unhealthy,
            &mut auth_required,
        )
        .await;
    }

    Discovery {
        catalog,
        upstreams,
        unhealthy,
        auth_required,
    }
}
```

- [ ] **Step 4: Run the concurrency test and verify it passes**

Run:

```bash
cargo test discovery_initializes_enabled_upstreams_concurrently --test registry_test
```

Expected: PASS.

- [ ] **Step 5: Run the full registry test file**

Run:

```bash
cargo test --test registry_test
```

Expected: PASS. This verifies existing failure handling, disabled-upstream skipping, auth-required classification, shutdown behavior, and known-tool recording still work.

- [ ] **Step 6: Commit the implementation**

```bash
git add Cargo.toml Cargo.lock src/registry.rs tests/registry_test.rs
git commit -m "feat: discover startup upstreams concurrently"
```

---

### Task 3: Verify Broader Behavior

**Files:**
- No source changes expected.

- [ ] **Step 1: Run formatting**

Run:

```bash
cargo fmt --check
```

Expected: PASS. If it fails, run:

```bash
cargo fmt
```

Then rerun:

```bash
cargo fmt --check
```

- [ ] **Step 2: Run all tests**

Run:

```bash
cargo test
```

Expected: PASS.

- [ ] **Step 3: Manually inspect startup logs with two slow upstreams**

Create a temporary config with two enabled stdio upstreams whose command waits before responding, or use existing local upstream fixtures if available. Run:

```bash
cargo run -- --config /path/to/temp-config.yaml --log-level debug
```

Expected: logs should show both upstreams entering initialization before either slow upstream completes tools/list. The final `upstream tools discovered` logs may appear after both complete and should be deterministic by namespace after merge.

- [ ] **Step 4: Confirm reload behavior is intentionally unchanged**

Run the reload manager tests:

```bash
cargo test --test reload_manager_test
```

Expected: PASS. Startup discovery is parallel; reload remains sequential.

- [ ] **Step 5: Commit verification-only formatting changes if any**

If `cargo fmt` changed files:

```bash
git add Cargo.toml Cargo.lock src/registry.rs tests/registry_test.rs
git commit -m "style: format parallel upstream discovery"
```

If `cargo fmt --check` already passed, do not create a commit.

---

## Risks and Mitigations

- **Risk:** concurrent known-tool recording opens the same SQLite database from multiple futures.
  **Mitigation:** keep `record_known_tools_for_namespace` inside `discover_upstream` for now and rely on separate short-lived connections. If SQLite lock contention appears in tests or logs, move known-tool recording out of `discover_upstream` into the deterministic merge phase as a follow-up.

- **Risk:** tool catalog order changes when upstreams finish in different orders.
  **Mitigation:** sort completed results by namespace before merging into `ToolCatalog`.

- **Risk:** a factory closure used in tests is not thread-safe.
  **Mitigation:** use `FuturesUnordered` in the current task instead of `tokio::spawn`; this gives async concurrency without requiring `Send + Sync + 'static` bounds.

- **Risk:** all upstreams starting at once may create too much load for very large configs.
  **Mitigation:** do not add a concurrency limit in this change. If real configs need it, add a config option later, for example `startup.max_concurrent_upstreams`, defaulting to unbounded or a conservative value.

---

## Acceptance Criteria

- Enabled upstreams begin startup discovery concurrently.
- A slow or hanging enabled upstream no longer prevents other enabled upstreams from beginning startup discovery.
- Disabled upstreams are still skipped.
- Failed upstreams still do not prevent healthy upstreams from being registered.
- Auth-required upstreams are still reported in `auth_required`, not `unhealthy`.
- Catalog merge order remains deterministic by namespace.
- Hot reload behavior remains sequential and existing reload tests pass.
- `cargo fmt --check` and `cargo test` pass.

---

## Self-Review

- Spec coverage: the plan covers daemon startup parallelism in `discover_with_factory`; reload is explicitly out of scope.
- Placeholder scan: no placeholder steps remain; every code-changing step includes exact code.
- Type consistency: the plan uses existing `Discovery`, `SingleDiscovery`, `discover_upstream`, `BoxedUpstream`, and `UpstreamConfig` names from `src/registry.rs`.
