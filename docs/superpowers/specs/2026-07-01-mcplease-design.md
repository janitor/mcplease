# mcplease MVP Design

Date: 2026-07-01

## Summary

`mcplease` is a local MCP aggregator daemon. A user configures each agent client with a single MCP endpoint exposed by `mcplease`, then manages all downstream MCP servers in one local configuration file.

The MVP is intentionally narrow: one Rust binary, one local MCP HTTP endpoint, XDG-based configuration, HTTP downstream MCP servers, startup `tools/list` discovery, namespaced tool exposure, and `tools/call` routing.

## Goals

- Provide one local MCP endpoint that agent clients can connect to.
- Keep downstream MCP server configuration in one canonical config file.
- Expose downstream tools with stable namespaced names.
- Continue running when one downstream server is unavailable.
- Structure the code so future transports such as stdio and SSE can be added without rewriting the aggregator core.
- Keep the project suitable for future Homebrew distribution and `brew services` usage.

## Non-Goals

The MVP does not include:

- CLI commands such as `add`, `list`, `remove`, `test`, or `reload`.
- Web UI.
- Importing existing configs from Claude, Codex, Cursor, or other clients.
- stdio or SSE downstream transports.
- MCP resources or prompts.
- Hot reload.
- Authentication.
- A Homebrew formula.

## Runtime Model

`mcplease` is distributed as a single Rust binary:

```bash
mcplease
```

In the MVP, it runs as a foreground daemon process. It starts a local MCP HTTP endpoint, for example:

```text
http://127.0.0.1:7331/mcp
```

The same binary should be suitable for future Homebrew service integration:

```bash
brew install mcplease
brew services start mcplease
```

The Homebrew formula itself is outside the MVP, but the runtime should not require an interactive shell, working directory assumptions, or user prompts.

## Configuration

Configuration is stored using XDG paths on both macOS and Linux.

Config path priority:

```text
--config
MCPLEASE_CONFIG
$XDG_CONFIG_HOME/mcplease/config.yaml
~/.config/mcplease/config.yaml
```

`--config` has the highest priority. `MCPLEASE_CONFIG` overrides the default path. If `XDG_CONFIG_HOME` is unset, the default path is `~/.config/mcplease/config.yaml`.

### Config v1

```yaml
version: 1

server:
  listen: 127.0.0.1:7331

upstreams:
  github:
    transport: http
    url: http://127.0.0.1:3101/mcp
    headers:
      Authorization: "Bearer ${GITHUB_MCP_TOKEN}"

  linear:
    transport: http
    url: http://127.0.0.1:3102/mcp
    headers:
      X-API-Key: "${LINEAR_MCP_API_KEY}"
```

Rules:

- Each key under `upstreams` is the namespace for that downstream server.
- Namespaces must match `^[a-z][a-z0-9_-]*$`.
- In the MVP, `transport` must be `http`.
- `headers` is optional and applies to every request sent to that upstream.
- Header values may contain environment variable references using `${NAME}` syntax.
- Missing environment variables in header values are configuration errors.
- The config structure should leave room for future transport-specific fields.

Sensitive tokens should not be written directly into the config when they can be provided through environment variables. Logs must not include resolved header values.

## Architecture

The code should be organized around clear boundaries:

- `config_path`: resolves the config path from CLI args, environment, and XDG defaults.
- `config`: parses and validates the YAML config.
- `secrets`: resolves environment variable references in config values that may contain secrets.
- `daemon` or `server`: owns the local MCP HTTP endpoint.
- `upstream`: defines the upstream transport interface and implements HTTP upstream clients.
- `registry`: creates and stores configured upstream clients.
- `catalog`: stores discovered tools and exposes namespaced tool definitions.
- `router`: maps external namespaced tool calls back to the original upstream server and tool name.

### Transport Abstraction

The MVP implements only HTTP upstream MCP servers, but the internal interface should not bake HTTP into the catalog or router.

Conceptually:

```text
UpstreamTransport
  list_tools() -> tools
  call_tool(original_name, arguments) -> result
```

Future stdio or SSE transports should be added by implementing the same upstream interface.

## Startup Discovery

On startup, `mcplease`:

1. Reads and validates the config.
2. Resolves configured upstream headers, including environment variable references.
3. Creates an HTTP upstream client for each configured namespace.
4. Performs MCP `initialize` with each configured HTTP upstream.
5. Calls MCP `tools/list` on each initialized HTTP upstream.
6. Publishes tools from healthy upstreams to connected clients.
7. Omits tools from unhealthy upstreams.

Tools are exposed with namespaced names:

```text
<namespace>.<original_tool_name>
```

Example:

```text
github.search_repositories
linear.create_issue
```

Internally, `mcplease` stores a mapping:

```text
github.search_repositories -> server: github, original tool: search_repositories
```

The term "capability discovery" should not be used for the MVP behavior unless it is immediately clarified as `tools/list`. The MVP discovers tools only.

## Request Routing

For client `tools/list`, `mcplease` returns the catalog of discovered tools using namespaced names.

For client `tools/call`, `mcplease`:

1. Parses the tool name as `<namespace>.<tool>` by splitting on the first `.`.
2. Finds the matching upstream by namespace.
3. Looks up the original tool name.
4. Calls `tools/call` on that upstream with the original tool name and original arguments.
5. Returns the upstream result to the client.

The upstream server should not see the namespaced tool name. It receives the original tool name.

## Error Behavior

Startup should tolerate partial downstream failure.

If one upstream is unavailable or its `tools/list` request fails:

- `mcplease` still starts.
- The upstream is marked unhealthy.
- Tools from that upstream are not included in `tools/list`.
- The failure is logged with the namespace and cause.

If upstream `initialize` fails, the upstream is treated the same way as a failed `tools/list`: unhealthy, omitted from the tool catalog, and logged.

For `tools/call`:

- Unknown namespace returns an MCP error.
- Unknown tool returns an MCP error.
- Upstream timeout or network error returns an MCP error that includes the namespace.
- Upstream MCP errors are returned as call errors while preserving namespace context.

One broken downstream MCP server must not prevent other healthy servers from working.

## Logging

The daemon should use structured logging through Rust `tracing`.

Logs should include:

- config path used;
- listen address;
- upstream namespace;
- upstream URL;
- configured header names, but never header values;
- startup `tools/list` success or failure;
- routed `tools/call` namespace and tool;
- upstream errors with enough context for diagnosis.

Logs should go to stdout/stderr in the MVP. Future CLI/UI diagnostics can build on the same structured events.

## Testing Strategy

Minimum tests:

- Config path resolution:
  - `--config` has priority.
  - `MCPLEASE_CONFIG` has priority over default.
  - default uses `$XDG_CONFIG_HOME` or `~/.config`.
- Config parsing and validation:
  - valid config loads.
  - unknown transport is rejected.
  - invalid namespace is rejected.
  - missing environment variable references in headers are rejected.
- Header handling:
  - configured headers are sent to upstream `tools/list`.
  - configured headers are sent to upstream `tools/call`.
  - resolved header values are not emitted in logs.
- Namespacing:
  - `search` from `github` becomes `github.search`.
  - original tool name is retained for upstream calls.
- Routing:
  - `github.search` calls `search` on upstream `github`.
  - unknown namespace returns an MCP error.
  - unknown tool returns an MCP error.
- Partial failure:
  - one upstream fails during `tools/list`.
  - daemon still starts.
  - failed upstream tools are omitted.
- Integration test:
  - fake HTTP MCP upstream returns `tools/list`.
  - fake HTTP MCP upstream accepts `tools/call`.
  - `mcplease` proxies request and response correctly.

## Future Extensions

The following should be treated as follow-up work after the MVP:

- CLI commands for config management and diagnostics.
- Local web UI.
- Hot reload.
- stdio downstream transport.
- SSE or streamable HTTP downstream transport if needed by current MCP practice.
- MCP resources and prompts.
- Importers for Claude, Codex, Cursor, and other agent client configs.
- Homebrew formula and service definition.
