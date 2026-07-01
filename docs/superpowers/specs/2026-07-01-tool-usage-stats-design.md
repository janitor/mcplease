# Tool Usage Statistics — Design Spec

**Date:** 2026-07-01  
**Status:** Approved

## Goal

Record every `tools/call` handled by mcplease into a local SQLite database for future analytics. No UI or query API in v1 — write path only.

## Recorded Fields

Each row in `tool_calls`:

| Column | Type | Source |
|--------|------|--------|
| `id` | INTEGER PK AUTOINCREMENT | generated |
| `called_at` | TEXT (ISO 8601 UTC) | server clock at call start |
| `client_name` | TEXT | `initialize.params.clientInfo.name` |
| `tool_name` | TEXT | exposed name from `tools/call` (e.g. `tavily.tavily_search`) |
| `namespace` | TEXT | portion before `.` in `tool_name` |
| `duration_ms` | INTEGER | wall time of upstream `call_tool` |
| `success` | INTEGER (0/1) | whether call returned OK |
| `error_message` | TEXT NULL | error string when `success = 0` |

**Not recorded:** tool arguments (may contain secrets).

## Client Identity

mcplease currently treats each HTTP request independently and does not track MCP client sessions.

v1 adds server-side session tracking:

1. On `initialize`, parse `clientInfo.name` (fallback `"unknown"`).
2. Generate a UUID session id.
3. Return `Mcp-Session-Id` response header (streamable HTTP MCP).
4. Store `session_id → client_name` in an in-memory map (`Arc<Mutex<HashMap<...>>>`).
5. On `tools/call`, read `Mcp-Session-Id` request header and resolve `client_name`; fallback `"unknown"`.

Sessions are in-memory only (lost on restart). Sufficient for attributing calls while the daemon runs.

## Configuration

```yaml
stats:
  enabled: true
  path: ~/.config/mcplease/usage.db
```

| Field | Default | Notes |
|-------|---------|-------|
| `enabled` | `true` | when `false`, no DB opened, no recording |
| `path` | `~/.config/mcplease/usage.db` | `~` expanded; parent dirs created on startup |

Path resolution follows the same conventions as `config_path` (XDG-style default under `~/.config/mcplease/`).

## Write Path Architecture

```
tools/call handler
  → resolve client_name from session store
  → time router.call()
  → enqueue ToolCallEvent (mpsc, bounded)
  → return JSON-RPC response to client

background tokio task
  → receive ToolCallEvent
  → INSERT via rusqlite (spawn_blocking)
  → on failure: warn log, drop event (do not fail tool call)
```

Recording is best-effort and must never block or fail the MCP response.

## SQLite Schema

```sql
CREATE TABLE IF NOT EXISTS tool_calls (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    called_at TEXT NOT NULL,
    client_name TEXT NOT NULL,
    tool_name TEXT NOT NULL,
    namespace TEXT NOT NULL,
    duration_ms INTEGER NOT NULL,
    success INTEGER NOT NULL,
    error_message TEXT
);

CREATE INDEX IF NOT EXISTS idx_tool_calls_called_at ON tool_calls(called_at);
CREATE INDEX IF NOT EXISTS idx_tool_calls_client_name ON tool_calls(client_name);
CREATE INDEX IF NOT EXISTS idx_tool_calls_tool_name ON tool_calls(tool_name);
```

## Module Layout

| Module | Responsibility |
|--------|----------------|
| `src/session.rs` | Client session registry (initialize → store, lookup on call) |
| `src/stats.rs` | Config types, schema migration, `StatsRecorder` + background writer |
| `src/config.rs` | `StatsConfig` parsing |
| `src/config_path.rs` | `resolve_stats_path()` with `~` expansion |
| `src/server.rs` | Session headers, stats hook on `tools/call` |
| `src/main.rs` | Open recorder at startup, pass into `app()` |

## Error Handling

| Failure | Behavior |
|---------|----------|
| DB file cannot be opened | `warn` at startup; stats disabled for this run |
| INSERT fails | `warn`; event dropped |
| Channel full | `warn`; event dropped |
| Missing session on `tools/call` | record with `client_name = "unknown"` |

## Testing

- Unit: schema creation, insert + read back from temp file
- Unit: session store register + lookup
- Integration: HTTP `initialize` returns `Mcp-Session-Id`, `tools/call` with header writes expected row

## Out of Scope (v1)

- Query API / CLI for stats
- Dashboard or export
- Persisting client sessions across daemon restarts
- Recording `tools/list` or other methods
- Argument logging
- Retention / pruning policy

## Dependencies

- `rusqlite` with `bundled` feature (SQLite embedded, no system lib required)
- `uuid` v4 for session ids
