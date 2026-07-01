# Tool Usage Statistics Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Persist every `tools/call` to a local SQLite database with client name, tool name, namespace, duration, and success — without blocking the MCP response path.

**Architecture:** Add in-memory client session tracking on `initialize` (return `Mcp-Session-Id`), hook `tools/call` in `server.rs` to enqueue events, and drain events in a background task that writes via `rusqlite` on `spawn_blocking`. Configurable via `stats.enabled` and `stats.path`.

**Tech Stack:** Rust 2021, axum 0.7, tokio mpsc, rusqlite (bundled), uuid v4.

**Spec:** `docs/superpowers/specs/2026-07-01-tool-usage-stats-design.md`

---

## File Structure

| File | Change |
|------|--------|
| `Cargo.toml` | Add `rusqlite`, `uuid` |
| `src/lib.rs` | Export `session`, `stats` modules |
| `src/config.rs` | `StatsConfig`, parse `stats` section |
| `src/config_path.rs` | `resolve_stats_path()` |
| `src/session.rs` | **Create** — client session registry |
| `src/stats.rs` | **Create** — schema, recorder, background writer |
| `src/server.rs` | Session on initialize, stats on tools/call |
| `src/main.rs` | Open stats recorder, wire into `app()` |
| `tests/stats_test.rs` | **Create** — unit tests |
| `tests/server_test.rs` | Integration: session header + stats row |
| `tests/config_test.rs` | Stats config parsing |

Constants:

```rust
const STATS_CHANNEL_CAPACITY: usize = 1024;
const UNKNOWN_CLIENT: &str = "unknown";
```

Out of scope: stats query CLI, UI, argument logging, session persistence across restarts.

---

### Task 1: Config — `stats` section

**Files:**
- Modify: `src/config.rs`
- Modify: `tests/config_test.rs`

- [ ] **Step 1: Write failing config test**

Add to `tests/config_test.rs`:

```rust
#[test]
fn stats_config_defaults_to_enabled_with_default_path() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams: {}
"#;
    let config = load_config_from_str(yaml, |_| None).unwrap();
    assert!(config.stats.enabled);
    assert_eq!(
        config.stats.path.to_string_lossy(),
        dirs_or_home_default_stats_path()
    );
}

#[test]
fn stats_config_can_be_disabled_with_custom_path() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
stats:
  enabled: false
  path: /tmp/custom-usage.db
upstreams: {}
"#;
    let config = load_config_from_str(yaml, |_| None).unwrap();
    assert!(!config.stats.enabled);
    assert_eq!(config.stats.path, PathBuf::from("/tmp/custom-usage.db"));
}
```

Helper `dirs_or_home_default_stats_path()` in test file mirrors production default.

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --test config_test stats_config -v`  
Expected: FAIL — `stats` field missing on `AppConfig`

- [ ] **Step 3: Implement `StatsConfig`**

In `src/config.rs`:

```rust
#[derive(Debug, Clone)]
pub struct StatsConfig {
    pub enabled: bool,
    pub path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub version: u32,
    pub server: ServerConfig,
    pub stats: StatsConfig,
    pub upstreams: BTreeMap<String, UpstreamConfig>,
}

#[derive(Debug, Deserialize)]
struct RawAppConfig {
    version: u32,
    server: RawServerConfig,
    #[serde(default)]
    stats: RawStatsConfig,
    upstreams: BTreeMap<String, RawUpstreamConfig>,
}

#[derive(Debug, Deserialize)]
struct RawStatsConfig {
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default = "default_stats_path")]
    path: String,
}

fn default_stats_path() -> String {
    "~/.config/mcplease/usage.db".to_string()
}
```

In `load_config_from_str`, resolve path via new `resolve_stats_path(&raw.stats.path)`.

Update `DEFAULT_CONFIG` to omit `stats` (defaults apply).

- [ ] **Step 4: Run tests**

Run: `cargo test --test config_test -v`  
Expected: PASS

---

### Task 2: Path resolution

**Files:**
- Modify: `src/config_path.rs`
- Modify: `src/config.rs` (use resolver)

- [ ] **Step 1: Write failing path test**

Add `tests/config_path_test.rs`:

```rust
#[test]
fn stats_path_expands_tilde() {
    let home = "/Users/test";
    let path = resolve_stats_path("~/.config/mcplease/usage.db", home);
    assert_eq!(path, PathBuf::from("/Users/test/.config/mcplease/usage.db"));
}
```

- [ ] **Step 2: Run test — expect FAIL**

Run: `cargo test --test config_path_test stats_path -v`

- [ ] **Step 3: Implement**

```rust
pub fn resolve_stats_path(raw: &str, home: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        return PathBuf::from(home).join(rest);
    }
    if raw == "~" {
        return PathBuf::from(home);
    }
    PathBuf::from(raw)
}
```

- [ ] **Step 4: Run tests — expect PASS**

---

### Task 3: Client session registry

**Files:**
- Create: `src/session.rs`
- Modify: `src/lib.rs`

- [ ] **Step 1: Write failing session test**

Create `tests/session_test.rs`:

```rust
use mcplease::session::ClientSessions;

#[test]
fn register_and_lookup_client_name() {
    let sessions = ClientSessions::new();
    let id = sessions.register("cursor".to_string());
    assert_eq!(sessions.client_name(&id), Some("cursor".to_string()));
    assert_eq!(sessions.client_name("missing"), None);
}
```

- [ ] **Step 2: Run — expect FAIL**

Run: `cargo test --test session_test -v`

- [ ] **Step 3: Implement `src/session.rs`**

```rust
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use uuid::Uuid;

#[derive(Clone, Default)]
pub struct ClientSessions {
    inner: Arc<Mutex<HashMap<String, String>>>,
}

impl ClientSessions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self, client_name: String) -> String {
        let session_id = Uuid::new_v4().to_string();
        self.inner
            .lock()
            .expect("client sessions lock")
            .insert(session_id.clone(), client_name);
        session_id
    }

    pub fn client_name(&self, session_id: &str) -> Option<String> {
        self.inner
            .lock()
            .expect("client sessions lock")
            .get(session_id)
            .cloned()
    }
}
```

Add `pub mod session;` to `src/lib.rs`.

- [ ] **Step 4: Run — expect PASS**

---

### Task 4: Stats recorder + SQLite schema

**Files:**
- Create: `src/stats.rs`
- Modify: `src/lib.rs`
- Modify: `Cargo.toml`
- Create: `tests/stats_test.rs`

- [ ] **Step 1: Add dependencies**

```toml
rusqlite = { version = "0.32", features = ["bundled"] }
uuid = { version = "1", features = ["v4"] }
```

- [ ] **Step 2: Write failing stats test**

Create `tests/stats_test.rs`:

```rust
use std::time::Duration;

use mcplease::stats::{StatsRecorder, ToolCallEvent};
use tempfile::NamedTempFile;

#[tokio::test]
async fn recorder_persists_tool_call_event() {
    let file = NamedTempFile::new().unwrap();
    let path = file.path().to_path_buf();

    let recorder = StatsRecorder::open(&path).unwrap();
    recorder
        .record(ToolCallEvent {
            called_at: "2026-07-01T12:00:00Z".to_string(),
            client_name: "cursor".to_string(),
            tool_name: "github.search".to_string(),
            namespace: "github".to_string(),
            duration: Duration::from_millis(42),
            success: true,
            error_message: None,
        })
        .await;
    recorder.shutdown().await;

    let conn = rusqlite::Connection::open(&path).unwrap();
    let (client, tool, ns, ms, success): (String, String, String, i64, i64) = conn
        .query_row(
            "SELECT client_name, tool_name, namespace, duration_ms, success FROM tool_calls",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )
        .unwrap();

    assert_eq!(client, "cursor");
    assert_eq!(tool, "github.search");
    assert_eq!(ns, "github");
    assert_eq!(ms, 42);
    assert_eq!(success, 1);
}
```

- [ ] **Step 3: Run — expect FAIL**

Run: `cargo test --test stats_test -v`

- [ ] **Step 4: Implement `src/stats.rs`**

Key types:

```rust
#[derive(Debug, Clone)]
pub struct ToolCallEvent {
    pub called_at: String,
    pub client_name: String,
    pub tool_name: String,
    pub namespace: String,
    pub duration: Duration,
    pub success: bool,
    pub error_message: Option<String>,
}

pub struct StatsRecorder {
    sender: mpsc::Sender<ToolCallEvent>,
    worker: Option<JoinHandle<()>>,
}

impl StatsRecorder {
    pub fn open(path: &Path) -> Result<Self> { /* create parent dirs, migrate schema, spawn worker */ }
    pub async fn record(&self, event: ToolCallEvent) { /* try_send, warn on full */ }
    pub async fn shutdown(self) { /* drop sender, await worker */ }
}

fn migrate(conn: &Connection) -> rusqlite::Result<()> { /* CREATE TABLE + indexes from spec */ }

fn insert_event(conn: &Connection, event: &ToolCallEvent) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO tool_calls (called_at, client_name, tool_name, namespace, duration_ms, success, error_message)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            event.called_at,
            event.client_name,
            event.tool_name,
            event.namespace,
            event.duration.as_millis() as i64,
            if event.success { 1 } else { 0 },
            event.error_message,
        ],
    )?;
    Ok(())
}
```

Worker loop: `recv` → `spawn_blocking` insert.

Add `pub mod stats;` to `src/lib.rs`.

- [ ] **Step 5: Run — expect PASS**

Run: `cargo test --test stats_test -v`

---

### Task 5: Server — sessions + recording hook

**Files:**
- Modify: `src/server.rs`
- Modify: `tests/server_test.rs`

- [ ] **Step 1: Write failing integration test**

Add to `tests/server_test.rs`:

```rust
#[tokio::test]
async fn initialize_returns_session_id_header() {
    let router = ToolRouter::new(ToolCatalog::default(), BTreeMap::new());
    let sessions = ClientSessions::new();
    let file = NamedTempFile::new().unwrap();
    let recorder = StatsRecorder::open(file.path()).unwrap();

    let response = app(router, sessions.clone(), Some(recorder))
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .body(Body::from(json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "initialize",
                    "params": {
                        "protocolVersion": "2025-06-18",
                        "capabilities": {},
                        "clientInfo": {"name": "cursor", "version": "1.0"}
                    }
                }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();

    let session_id = response
        .headers()
        .get("mcp-session-id")
        .expect("session header")
        .to_str()
        .unwrap()
        .to_string();
    assert_eq!(sessions.client_name(&session_id), Some("cursor".to_string()));
}
```

Second test: mock upstream + `tools/call` with session header → row in DB (use fake upstream from existing catalog_router patterns).

- [ ] **Step 2: Run — expect FAIL**

Run: `cargo test --test server_test initialize_returns_session -v`

- [ ] **Step 3: Update `server.rs`**

Change `AppState`:

```rust
#[derive(Clone)]
struct AppState {
    router: ToolRouter,
    sessions: ClientSessions,
    stats: Option<StatsRecorder>,
}
```

Change `app` signature:

```rust
pub fn app(
    router: ToolRouter,
    sessions: ClientSessions,
    stats: Option<StatsRecorder>,
) -> Router
```

`initialize` handler:
- Extract `clientInfo.name` from params (fallback `UNKNOWN_CLIENT`)
- `let session_id = sessions.register(client_name)`
- Return JSON response with header `Mcp-Session-Id: {session_id}`

`tools/call` handler:
- Read optional header `mcp-session-id` via `HeaderMap` extractor
- Resolve `client_name`
- `let started = Instant::now()`
- `let result = state.router.call(name, arguments).await`
- Build `ToolCallEvent` and `stats.record(event).await` if recorder present
- Return response as today

Use `chrono` for ISO timestamps OR format with manual UTC — prefer adding `chrono` with `clock` feature or use:

```rust
time::OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339)
```

Add `time = "0.3"` dependency (lighter than chrono) OR use `chrono = "0.4"`.

Recommendation: `time` crate with RFC3339.

- [ ] **Step 4: Fix all `app()` call sites in tests**

Grep `app(` across `tests/` and pass `ClientSessions::new()`, `None` for stats unless testing recording.

- [ ] **Step 5: Run server tests — expect PASS**

Run: `cargo test --test server_test -v`

---

### Task 6: Wire into `main.rs`

**Files:**
- Modify: `src/main.rs`

- [ ] **Step 1: Open stats at startup**

```rust
let sessions = ClientSessions::new();
let stats = if config.stats.enabled {
    match StatsRecorder::open(&config.stats.path) {
        Ok(recorder) => {
            info!(path = %config.stats.path.display(), "usage stats enabled");
            Some(recorder)
        }
        Err(error) => {
            warn!(path = %config.stats.path.display(), %error, "failed to open usage stats db");
            None
        }
    }
} else {
    debug!("usage stats disabled");
    None
};

serve(listener, app(router, sessions, stats.clone()))
    .with_graceful_shutdown(shutdown_signal())
    .await?;

if let Some(recorder) = stats {
    recorder.shutdown().await;
}
```

- [ ] **Step 2: Run full test suite**

Run: `cargo test`  
Expected: all PASS

- [ ] **Step 3: Manual smoke**

```bash
cargo run -- --config config.yaml &
sleep 1
curl -s -D - -X POST http://127.0.0.1:7331/mcp \
  -H 'content-type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"curl","version":"0"}}}'
# note Mcp-Session-Id header
sqlite3 ~/.config/mcplease/usage.db 'SELECT * FROM tool_calls;'
```

---

## Spec Coverage Checklist

| Spec requirement | Task |
|------------------|------|
| SQLite schema | Task 4 |
| Fields: client, tool, namespace, duration, success, error | Task 4, 5 |
| No arguments | Task 5 (not passed to event) |
| clientInfo.name from initialize | Task 3, 5 |
| Mcp-Session-Id header | Task 5 |
| stats.enabled / stats.path config | Task 1, 2 |
| Background writer, non-blocking | Task 4 |
| Best-effort errors | Task 4, 6 |
| Tests | Tasks 1–6 |

## Execution Handoff

Plan complete and saved to `docs/superpowers/plans/2026-07-01-tool-usage-stats.md`.

**1. Subagent-Driven (recommended)** — fresh subagent per task, review between tasks  
**2. Inline Execution** — implement in this session with checkpoints

Which approach?
