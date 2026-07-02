# Tool Disable TUI Design

## Goal

Add per-tool disabling controlled from the TUI. Disabled tools should disappear from `tools/list` immediately and should be rejected on `tools/call` without requiring daemon reload or restart.

This state is local user preference, so it belongs in the shared SQLite database rather than `config.yaml`.

## Non-Goals

- Do not add config-file syntax for disabled tools.
- Do not require reload after toggling a tool in the TUI.
- Do not automatically delete stale tools from the database when an upstream stops advertising them.
- Do not redesign the existing upstream enable/disable screen.

## Architecture

Keep live discovery and local policy separate:

- `ToolCatalog` remains the in-memory catalog of tools actually discovered from healthy upstreams.
- SQLite stores two tool-policy tables:
  - `known_tools`: the last tools seen during successful daemon discovery/reload.
  - `disabled_tools`: exposed tool names the user disabled in the TUI.
- Discovery/reload upserts discovered tools into `known_tools`.
- `tools/list` dynamically filters the live `ToolCatalog` against `disabled_tools`.
- `tools/call` checks `disabled_tools` before routing to the upstream.
- TUI reads `known_tools` and `disabled_tools`, and toggles rows in `disabled_tools`.

This makes TUI changes visible to the running daemon on the next MCP request, without mutating the live catalog or restarting upstreams.

## Storage

Add migrations in `src/storage.rs`:

```sql
CREATE TABLE IF NOT EXISTS known_tools (
    namespace TEXT NOT NULL,
    original_name TEXT NOT NULL,
    exposed_name TEXT NOT NULL UNIQUE,
    description TEXT,
    input_schema TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    PRIMARY KEY(namespace, original_name)
);

CREATE TABLE IF NOT EXISTS disabled_tools (
    exposed_name TEXT PRIMARY KEY,
    disabled_at TEXT NOT NULL
);
```

`known_tools.input_schema` is stored as JSON text. Storing the rewritten exposed tool shape is acceptable because this table is for TUI display and policy selection, not for routing.

Stale rows are intentionally retained. If an upstream later stops advertising a tool, the row may remain visible in the TUI. Runtime behavior is still correct because only the live catalog is exposed to MCP clients.

## Tool Policy Module

Add a focused SQLite helper module, likely `src/tool_policy.rs`, with functions equivalent to:

- `record_known_tools(connection, namespace, tools)`: upsert discovered tools for one namespace.
- `disabled_tool_names(connection) -> BTreeSet<String>`: return exposed names disabled by the user.
- `is_tool_disabled(connection, exposed_name) -> bool`: check one exposed tool.
- `set_tool_disabled(connection, exposed_name, disabled)`: insert or delete from `disabled_tools`.
- `list_tool_rows(connection) -> Vec<ToolRow>`: return TUI rows from `known_tools` left-joined with `disabled_tools`.

The module owns SQL details. `registry`, `server`, and `tui` should call these helpers instead of writing SQL inline.

## Discovery and Reload

After a successful upstream `tools/list`, upsert tools into `known_tools`.

Failures while recording known tools should be logged as warnings and must not make the upstream unhealthy. A database write failure should not remove tools from the live catalog.

This applies to both initial discovery and hot reload. If a namespace is disabled or unhealthy, discovery does not update its known tools.

## MCP Runtime Behavior

For `tools/list`:

1. Read the live catalog from `ToolRouter`.
2. Read disabled exposed names from SQLite.
3. Return only tools whose exposed name is not disabled.
4. If SQLite cannot be read, log a warning and return the unfiltered live catalog.

For `tools/call`:

1. Read `params.name`.
2. Check whether that exposed name is disabled in SQLite.
3. If disabled, return a JSON-RPC error before calling `ToolRouter`.
4. If SQLite cannot be read, log a warning and allow normal routing.

Use JSON-RPC code `-32000` for disabled tool calls, with a message such as `tool disabled: github_create_issue`. This matches the existing runtime-error path for `tools/call`.

SQLite reads can use a fresh read-only connection inside `spawn_blocking` per request. That is simple and adequate for local MCP usage. A cache can be added later if this becomes a hot path.

## TUI

Keep the current upstream toggle screen and add a second screen:

- `Tab`: switch between `Upstreams` and `Tools`.
- `Upstreams`: existing namespace enable/disable behavior.
- `Tools`: list known exposed tools with a checkbox.
- `Space` or `Enter`: toggle the selected tool in `disabled_tools`.
- `j/k` and arrow keys: move within the active screen.
- Footer shows active screen, key help, and latest status.

The Tools screen reads from SQLite only. It should not contact upstreams and should not require the daemon to be running.

If `known_tools` is empty, show an empty list and footer status indicating that no tools have been discovered yet. The TUI should not try to discover tools itself.

Opening the database is required for tool management. If the TUI cannot open storage, it should return an error rather than silently pretending no tools exist.

## Error Handling

- `known_tools` write failure during discovery: warning only; discovery continues.
- `disabled_tools` read failure during `tools/list`: warning; return unfiltered live catalog.
- `disabled_tools` read failure during `tools/call`: warning; allow normal routing.
- TUI storage open or toggle failure: surface the error to the user.
- Stale disabled entries are allowed and harmless.

## Testing

Add focused tests:

- Storage migration creates `known_tools` and `disabled_tools`.
- Tool policy helper records known tools and toggles disabled state.
- `tools/list` hides disabled tools.
- `tools/call` rejects disabled tools before reaching the upstream.
- Discovery records known tools after successful `tools/list`.
- Discovery still returns a healthy upstream when known-tool recording fails, if this can be simulated cleanly.
- TUI state helpers cover Tab switching and tool-row toggling without launching the terminal UI.

## Open Decisions

None. The accepted tradeoff is one SQLite policy read per relevant MCP request in exchange for immediate TUI effect without reload.
