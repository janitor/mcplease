# OAuth-Protected HTTP Upstreams — Design Spec

Date: 2026-07-01
Status: Draft

## Goal

Support HTTP MCP upstreams that require OAuth without requiring users to add per-upstream authentication settings to `config.yaml`.

The upstream config remains about transport and endpoint location:

```yaml
upstreams:
  github:
    transport: http
    url: https://example.com/mcp
```

OAuth is discovered from upstream behavior at runtime. Users should not need to declare that OAuth is supported or required.

## Core Model

`mcplease` treats OAuth as an HTTP upstream capability discovered through standard MCP authorization behavior:

1. Build the HTTP upstream from the existing config.
2. Before the first MCP request, check persistent storage for a valid cached token for the upstream namespace and resource URL.
3. If a token exists, send the first request with `Authorization: Bearer <token>`.
4. If no token exists, send the first request without `Authorization`.
5. If the upstream returns success, continue as an unauthenticated upstream.
6. If the upstream returns `401 Unauthorized` with an OAuth `WWW-Authenticate` challenge, classify the upstream as `auth_required`, not as a broken upstream.
7. If a cached token was sent and the upstream returns `401`, attempt refresh if a refresh token exists; then retry the MCP request once.
8. If no usable token can be obtained non-interactively, omit that upstream from the catalog and log the login command.

This preserves zero-config behavior for both public and OAuth-protected upstreams.

## Discovery Requirements

OAuth discovery follows MCP Authorization for HTTP transports:

- Parse `WWW-Authenticate` on `401 Unauthorized`.
- Read the `resource_metadata` URL from the challenge when present.
- Fetch OAuth Protected Resource Metadata.
- Read `authorization_servers`.
- Fetch OAuth Authorization Server Metadata for the selected authorization server.
- Use Dynamic Client Registration when the authorization server supports it.
- Include the upstream resource URI in authorization and token requests using the OAuth Resource Indicators `resource` parameter.

If the upstream exposes protected resource metadata at a well-known URL but does not include it in `WWW-Authenticate`, this can be considered later as a compatibility fallback. The first implementation should be challenge-driven because that is the strongest signal that OAuth is required for this upstream.

## Persistent Storage

Tokens are stored in the existing SQLite database file, not in separate JSON files.

The database must stop being modeled as "stats storage". It becomes the local mcplease persistent database, with stats as one feature using it.

Target shape:

- Introduce a neutral storage module, for example `src/storage.rs` or `src/db.rs`.
- Move shared SQLite open/create/migration behavior out of `src/stats.rs`.
- Keep `tool_calls` as one table in that database.
- Add OAuth tables in the same database.
- Introduce `storage.path` as the owner of the local SQLite database path.
- Keep `stats.enabled` as the switch for recording tool call stats.
- Keep `stats.path` as a backward-compatible legacy alias for `storage.path` during migration.

Target config:

```yaml
storage:
  path: ~/.config/mcplease/mcplease.db

stats:
  enabled: true
```

Migration rule:

1. If `storage.path` is set, use it.
2. Else if legacy `stats.path` is set, use it as the database path.
3. Else use the neutral default `~/.config/mcplease/mcplease.db`.
4. Existing installations that already use `~/.config/mcplease/usage.db` should keep working. The implementation can either continue using that path when detected or perform an explicit one-time migration to the neutral default.

## Token Schema

Store one token set per upstream namespace and resource URI.

Suggested tables:

```sql
CREATE TABLE IF NOT EXISTS oauth_clients (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    authorization_server TEXT NOT NULL,
    client_id TEXT NOT NULL,
    client_secret TEXT,
    registration_access_token TEXT,
    client_id_issued_at TEXT,
    client_secret_expires_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(authorization_server)
);

CREATE TABLE IF NOT EXISTS oauth_tokens (
    namespace TEXT NOT NULL,
    resource_uri TEXT NOT NULL,
    authorization_server TEXT NOT NULL,
    access_token TEXT NOT NULL,
    refresh_token TEXT,
    token_type TEXT NOT NULL,
    scope TEXT,
    expires_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY(namespace, resource_uri)
);
```

Token values must never be logged. Query APIs and diagnostics should report presence, expiry, namespace, and authorization server, not token material.

## Login UX

When discovery finds an OAuth challenge but no usable token exists, `mcplease` logs:

```text
upstream github requires OAuth login; run: mcplease auth login github
```

`mcplease auth login <namespace>`:

1. Loads the same config.
2. Finds the upstream URL by namespace.
3. Performs OAuth discovery from the upstream challenge.
4. Uses Dynamic Client Registration if needed and supported.
5. Starts a localhost callback listener.
6. Opens the browser for Authorization Code + PKCE.
7. Exchanges the authorization code for tokens.
8. Stores client registration and tokens in the mcplease database.

After login, the daemon can be restarted. A later enhancement can add hot retry/reload.

## Runtime HTTP Flow

`HttpUpstream` should not own static headers only. It should build request headers from two sources:

- configured static headers, preserving existing behavior;
- runtime auth headers from an OAuth token provider.

Before sending a request:

1. Ask the token provider for a token for `(namespace, resource_uri)`.
2. If a non-expired token exists, add `Authorization: Bearer <access_token>`.
3. Add MCP headers and session headers as today.
4. Send the request.
5. If the response is `401` and the token provider has refresh material, refresh and retry once.
6. If the response is `401` with an OAuth challenge and no usable token remains, return an `AuthRequired` upstream error.

`initialize`, `notifications/initialized`, `tools/list`, `tools/call`, and session `DELETE` should all use the same header-building path so protected upstreams receive authorization consistently.

## Discovery State

`registry::discover` needs to distinguish auth-required upstreams from unhealthy upstreams.

Suggested outcome:

```text
healthy: initialized and listed tools
auth_required: OAuth required but no usable token
unhealthy: network/protocol/config failure
disabled: skipped by config
```

Only healthy upstreams contribute tools to the catalog. `auth_required` upstreams are omitted from `tools/list`, but logs and future status commands should make the remediation explicit.

## Non-Goals

- No per-upstream `auth` config.
- No required `client_id`, `client_secret`, or scopes in upstream config.
- No token files outside the SQLite database.
- No token passthrough from downstream MCP clients to upstream MCP servers.
- No attempt to support STDIO OAuth; STDIO continues to get credentials from environment/config.

## Compatibility Limits

Fully zero-config OAuth depends on the upstream and authorization server exposing enough standard metadata:

- OAuth Protected Resource Metadata from the MCP resource server.
- OAuth Authorization Server Metadata from the authorization server.
- Dynamic Client Registration, unless a public client id is otherwise discoverable.

If an authorization server does not support Dynamic Client Registration and requires pre-registered client credentials, truly zero-config login is not possible. That should be handled as a clear unsupported-auth diagnostic first. A later design can add a global credential registry if real upstreams require it, but that should not become part of the normal upstream config.

## Testing

Minimum tests:

- Config test proving no OAuth fields are required for HTTP upstreams.
- HTTP upstream test where no cached token exists, first request receives OAuth `401`, and the upstream returns `AuthRequired`.
- HTTP upstream test where a cached token exists and the first request includes `Authorization`.
- HTTP upstream test where an expired token causes refresh and one retry.
- Registry test proving `auth_required` does not mark the upstream as ordinary unhealthy.
- Storage tests for shared DB migration, `tool_calls` compatibility, OAuth client persistence, and OAuth token persistence.
