# HTTP Stale Session Recovery — Design Spec

Date: 2026-08-07
Status: Draft

## Goal

When an HTTP MCP upstream restarts (for example uvicorn `--reload`), in-memory Streamable HTTP sessions disappear. mcplease still holds the old `Mcp-Session-Id` and subsequent calls fail with HTTP 404 (`Session not found` / `Invalid or expired session ID`).

Recover transparently: clear the stale session, run a fresh `initialize` handshake, and retry the original request once so callers do not need `mcplease reload` or re-auth.

## Context

- Streamable HTTP: after `initialize`, the server may return `mcp-session-id`; the client must echo it on later requests.
- Sessions live in upstream process memory; reload/restart invalidates them.
- `HttpUpstream` already stores `session_id` in a `Mutex<HttpSession>` and serializes requests.
- Stdio already recovers on JSON-RPC `"Session not found"` via `restart_session` + one retry.
- Spec-compliance plan listed this as deferred: “HTTP 404 session recovery | Re-initialize upstream on stale Mcp-Session-Id”.

## Chosen Approach

Recover inside `HttpUpstream::request` (single JSON-RPC POST path used by `initialize`, `list_tools`, `call_tool`, and any future RPC helpers).

Rejected alternatives:

- Wrapper only on `list_tools` / `call_tool` — easy to miss new methods; `request` stays fragile.
- Mark unhealthy and restart via reload manager — heavier, slower, still needs a retry of the current call.

## Recovery Flow

1. Send the request as today. If `session_id` is set, include `Mcp-Session-Id`.
2. If the response is **HTTP 404** and this request **sent** a `Mcp-Session-Id`, treat the session as stale:
   - Set `session_id` to `None`.
   - Run `initialize` + `notifications/initialized` once (no session header → upstream assigns a new id).
   - Retry the original `method` / `params` once with the new session.
3. If the response is 404 and **no** session header was sent, return the normal HTTP error (do not attempt recovery).
4. If re-init or the single retry fails, propagate the error. Do not loop.
5. Do not apply stale-session recovery to the `initialize` request itself (avoids recursion).
6. Leave `401` / OAuth handling unchanged.

Concurrent calls remain safe: the session `Mutex` serializes access, so the first recovery completes before the next request runs with the new id.

## Detection

Trigger on **HTTP 404 when a session id was sent**. Do not require parsing the response body (`Session not found`, `Invalid or expired session ID`, etc.). Body text may appear in logs later; it is not part of the decision in v1.

## Logging

On recovery start, emit a `debug!` log with namespace and method (for example `stale http session, re-initializing`). Successful recovery is silent to the caller.

## Errors

| Case | Behavior |
|------|----------|
| 404 with session sent | Clear session, re-init, retry once |
| 404 without session | `UpstreamHttp` error, no re-init |
| Re-init fails | Propagate error, no second recovery |
| Retry after re-init fails (including another 404) | Propagate error, no second recovery |
| 401 Unauthorized | Existing OAuth / `UpstreamAuthRequired` path |

## Tests

Extend `tests/http_upstream_test.rs` with wiremock:

1. After a session is established, a call that returns 404 triggers a new `initialize` (without the old session id), then a successful retry that accepts the new `mcp-session-id`.
2. A 404 with no prior session id fails immediately and does not send `initialize`.
3. A 404 followed by successful re-init and a second 404 fails after exactly one recovery attempt (no loop).

## Out of Scope

- Refreshing the tool catalog / emitting `tools/list_changed` after recovery.
- Forcing `mcplease reload` or recreating the whole upstream transport.
- Changing stdio session recovery.
- Downstream (client ↔ mcplease) session recovery.
- Matching recovery on response body text alone without HTTP 404.

## Implementation Touchpoints

- Modify: `src/upstream/http.rs` (`request`, possibly a small helper for “is stale session 404” and “reinitialize once”).
- Test: `tests/http_upstream_test.rs`.
