# MCP Resources Design

Date: 2026-07-02

## Summary

`mcplease` should support MCP resources as an aggregator, not only as an empty compatibility response. Clients should be able to list resources exposed by healthy upstream MCP servers, read a selected resource through `mcplease`, and discover upstream resource templates where practical.

This design targets the MCP 2025-06-18 protocol already used by the codebase. The relevant resource methods are `resources/list`, `resources/read`, `resources/templates/list`, `resources/subscribe`, and `resources/unsubscribe`. The v1 implementation should include list, read, and template listing. Subscription support and resource update notifications are explicitly out of scope for v1.

## Protocol Requirements

Resources are server-provided context objects identified by URI. A resource list response returns `resources: Resource[]` and may include `nextCursor`. Each `Resource` has required `uri` and `name` fields, plus optional `title`, `description`, `mimeType`, `annotations`, `size`, and `_meta`.

Resource reads use `resources/read` with `params.uri`. The response returns `contents`, where each content item has a `uri`, optional `mimeType`, and either text content or base64 blob content.

Resource templates use `resources/templates/list`. The result returns `resourceTemplates: ResourceTemplate[]` and may include `nextCursor`. Each template has required `uriTemplate` and `name`, plus optional display and metadata fields.

If a server declares `capabilities.resources.listChanged`, it should send `notifications/resources/list_changed` when its resource list changes. If a server supports subscriptions, clients can use `resources/subscribe` and `resources/unsubscribe`, and the server can later send `notifications/resources/updated`. `mcplease` v1 will not declare either `listChanged` or `subscribe`.

Common failure behavior should use JSON-RPC errors. The MCP spec calls out `-32002` for resource not found and `-32603` for internal errors. Invalid request parameters should continue to use the existing JSON-RPC `-32602` pattern.

Sources:

- https://modelcontextprotocol.io/specification/2025-06-18/server/resources
- https://modelcontextprotocol.io/specification/2025-06-18/schema

## Goals

- Advertise `capabilities.resources` from `initialize` once resource support is implemented.
- Discover resources from healthy upstreams during startup and hot reload.
- Expose upstream resources through stable, collision-free `mcplease` URIs.
- Route `resources/read` back to the original upstream resource URI.
- Aggregate resource templates enough for clients that probe `resources/templates/list`.
- Preserve upstream resource metadata where it remains accurate after aggregation.
- Keep tool routing and stats behavior unchanged.
- Keep partial upstream failure behavior consistent with tools: one broken upstream must not break healthy upstreams.

## Non-Goals

- Resource subscriptions in v1.
- `notifications/resources/updated` forwarding in v1.
- `notifications/resources/list_changed` to clients in v1.
- Client-side completion support for resource template variables.
- Local filesystem resource hosting by `mcplease` itself.
- Rewriting embedded resource links inside text or blob contents.
- Caching resource contents.

## URI Namespacing

`mcplease` cannot safely expose upstream resource URIs directly. Two upstreams may return the same URI, and some URI schemes such as `file://` are semantically tied to the upstream server, not to the local `mcplease` process.

Expose resources with a custom URI scheme:

```text
mcplease://<namespace>/resource/<base64url-no-pad-original-uri>
```

Example:

```text
upstream namespace: github
upstream URI: file:///repo/README.md
client-visible URI: mcplease://github/resource/ZmlsZTovLy9yZXBvL1JFQURNRS5tZA
```

Rules:

- `<namespace>` is the configured upstream namespace.
- The path segment after `/resource/` is unpadded base64url of the exact upstream URI string.
- Decoding must be strict. Invalid base64url or invalid UTF-8 returns `-32602`.
- Unknown namespace returns `-32002`.
- Unknown resource URI returns `-32002`.
- The original upstream URI is never lost; it is stored in the resource catalog mapping.

The encoded URI is less readable than prefixing with a string, but it avoids ambiguous escaping and supports arbitrary valid URI strings without inventing per-scheme rewrite rules.

## Resource Catalog

Add a resource catalog parallel to `ToolCatalog`.

Conceptually:

```text
ResourceCatalog
  exposed: BTreeMap<String, Resource>
  mappings: BTreeMap<String, ResourceMapping>
  templates: BTreeMap<String, ResourceTemplate>
```

`ResourceMapping`:

```text
exposed_uri -> namespace, original_uri
```

The catalog should expose:

- `add_upstream_resources(namespace, resources)`
- `add_upstream_resource_templates(namespace, templates)`
- `list_resources() -> Vec<Resource>`
- `list_resource_templates() -> Vec<ResourceTemplate>`
- `resolve_resource(exposed_uri) -> ResourceMapping`
- `remove_upstream(namespace)`

Resource metadata handling:

- `uri` is rewritten to the `mcplease://` URI.
- `name` should be prefixed with `<namespace>_` only when needed to avoid duplicate display names. Unlike tools, resource identity is URI-based, so unconditional name rewriting is not required.
- `title`, `description`, `mimeType`, `annotations`, `size`, and `_meta` should be preserved.
- If `_meta` exists, do not mutate it in v1.

## Resource Templates

For v1, `mcplease` should list templates but avoid pretending it can preserve arbitrary upstream URI template semantics perfectly.

Expose each upstream template as an encoded-template wrapper:

```text
mcplease://<namespace>/template/<base64url-no-pad-original-uri-template>{?vars}
```

Where `vars` is copied from the variable names found in the upstream URI template.

Example:

```text
upstream uriTemplate: file:///{path}
client-visible uriTemplate: mcplease://docs/template/ZmlsZTovLy97cGF0aH0{?path}
```

Read routing for template-derived URIs:

1. Parse `mcplease://<namespace>/template/<encoded-template>?...`.
2. Decode the original upstream URI template.
3. Expand the upstream template with query parameters from the client-visible URI.
4. Send `resources/read` to the upstream with the expanded upstream URI.

Constraints:

- v1 should support simple RFC 6570 variable names in upstream templates.
- If a template uses unsupported RFC 6570 operators or expansion forms, keep it out of `resources/templates/list` and log a debug message with namespace and template name.
- Do not implement `completion/complete` for template variables in v1.

If template wrapping proves too large during implementation, the acceptable fallback is to return `resourceTemplates: []` while still supporting concrete `resources/list` and `resources/read`. That fallback should be explicit in the implementation plan, not accidental.

## Upstream Transport Interface

Extend `UpstreamTransport` with default methods so existing fake upstreams and tests are not forced to implement resources immediately:

```rust
async fn list_resources(&self) -> Result<Vec<Resource>> {
    Ok(vec![])
}

async fn list_resource_templates(&self) -> Result<Vec<ResourceTemplate>> {
    Ok(vec![])
}

async fn read_resource(&self, uri: &str) -> Result<Value> {
    Err(McpleaseError::ResourceNotFound(uri.to_string()))
}
```

The concrete return type for `read_resource` should be a typed `ReadResourceResult` once resource protocol structs are added to `mcp.rs`.

HTTP upstream implementation:

- Reuse the existing JSON-RPC request path.
- Send `resources/list` with `{}` first; pagination can be added later.
- Send `resources/templates/list` with `{}` first; pagination can be added later.
- Send `resources/read` with `{ "uri": original_uri }`.
- Treat upstream `-32601` for list/template methods as "not supported" and return an empty list.
- Treat upstream `-32601` for `resources/read` as resource not found for the aggregated client.

Stdio upstream implementation:

- Reuse the existing initialized session.
- Send the same JSON-RPC methods over the stdio request path.
- Preserve the existing initialized-notification retry behavior for servers that require it before normal requests.

## Startup and Reload Flow

During discovery for each healthy upstream:

1. Initialize upstream.
2. List tools.
3. List resources.
4. List resource templates.
5. Publish all successfully listed capabilities from that upstream.

Failure rules:

- `initialize` failure still marks the upstream unhealthy.
- `tools/list` failure should continue to omit tools from that upstream.
- `resources/list` failure should omit resources from that upstream but should not mark tools unhealthy.
- `resources/templates/list` failure should omit templates from that upstream but should not mark tools or concrete resources unhealthy.
- Unsupported resource methods should be logged at debug level, not warn, to avoid noisy logs for tool-only upstreams.

Hot reload must add and remove resources alongside tools. Removing an upstream must remove its tools, resources, and templates from the active catalogs.

## Client-Facing Server Behavior

`initialize` result:

```json
{
  "protocolVersion": "2025-06-18",
  "capabilities": {
    "tools": {},
    "resources": {}
  },
  "serverInfo": {
    "name": "mcplease",
    "version": "<crate-version>"
  }
}
```

Do not include:

```json
{
  "resources": {
    "subscribe": true,
    "listChanged": true
  }
}
```

until those behaviors exist.

`resources/list`:

- Return `{"resources": [...]}` from the active resource catalog.
- Ignore `params.cursor` in v1 and do not return `nextCursor`.
- Validate that `params`, when present, is an object.

`resources/templates/list`:

- Return `{"resourceTemplates": [...]}` from the active resource catalog.
- Ignore `params.cursor` in v1 and do not return `nextCursor`.
- Validate that `params`, when present, is an object.

`resources/read`:

- Require `params.uri` as a string.
- Resolve the `mcplease://` URI to namespace and upstream URI.
- Call the selected upstream's `resources/read`.
- Return the upstream read result.
- Rewrite each returned content item `uri` back to the client-visible `mcplease://` URI when it exactly matches the original requested upstream URI.

`resources/subscribe` and `resources/unsubscribe`:

- Return method-not-found until subscription support is designed.
- Do not advertise subscription support.

## Error Behavior

Client-facing errors:

- Missing or non-string `params.uri`: `-32602`.
- URI is not a valid `mcplease://` resource or template URI: `-32602`.
- Namespace is unknown: `-32002`.
- Resource is not in the catalog and is not a valid template-derived URI: `-32002`.
- Upstream read returns not found: `-32002`.
- Upstream transport failure while reading: `-32000` with namespace context, matching current `tools/call` behavior.
- Invalid upstream response shape: `-32603`.

The error response should include `data.uri` where practical after `JsonRpcError` supports optional `data`.

## Protocol Types

Add typed MCP structs in `mcp.rs`:

- `Resource`
- `ResourceTemplate`
- `ListResourcesResult`
- `ListResourceTemplatesResult`
- `TextResourceContents`
- `BlobResourceContents`
- `ResourceContents`
- `ReadResourceResult`

Use serde field names matching the spec:

- `mimeType`
- `uriTemplate`
- `_meta`

Do not model every annotation field in v1; `annotations` can remain `serde_json::Value` to preserve upstream data.

## Observability

Logs should include:

- upstream namespace;
- method name;
- count of listed resources;
- count of listed resource templates;
- unsupported resource capability at debug level;
- failed resource read at warn level with namespace and exposed URI.

Logs must not include resource contents or bearer tokens. Resource URIs can reveal local paths or document names, so read logs should use debug level for URI detail and warn logs should prefer namespace plus error class.

## Testing Strategy

Unit tests:

- Resource URI encoding and decoding round-trips `file://`, `https://`, and custom schemes.
- Invalid `mcplease://` URIs return invalid-params.
- Resource catalog rewrites URIs and resolves mappings.
- Removing an upstream removes its resources and templates.
- Template variable extraction supports simple `{var}` cases and rejects unsupported forms.

HTTP upstream tests:

- `list_resources` parses a valid upstream `resources/list`.
- Upstream `-32601` on `resources/list` returns an empty list.
- `read_resource` sends the original upstream URI.
- `read_resource` parses text and blob contents.
- Invalid upstream read response is reported as invalid config or internal error.

Stdio upstream tests:

- `list_resources` and `read_resource` use the existing initialized stdio session.
- Unsupported method from fake stdio server returns empty list for listing.

Server tests:

- `initialize` advertises `resources: {}`.
- `resources/list` returns aggregated `mcplease://` URIs.
- `resources/templates/list` returns wrapped templates or an empty array if template support is deferred.
- `resources/read` routes to the correct upstream and returns contents.
- Missing `params.uri` returns `-32602`.
- Unknown resource returns `-32002`.
- `resources/subscribe` remains method-not-found.

Integration tests:

- Fake HTTP upstream exposes one tool and one resource; `mcplease` lists and reads both.
- One upstream supports tools only; another supports resources; both remain usable.
- Hot reload removes resources from a disabled upstream.

## Implementation Boundaries

Expected files:

- `src/mcp.rs`: resource protocol structs.
- `src/resource_catalog.rs`: resource catalog and URI mapping.
- `src/upstream/mod.rs`: resource methods on `UpstreamTransport`.
- `src/upstream/http.rs`: HTTP resource requests.
- `src/upstream/stdio.rs`: stdio resource requests.
- `src/registry.rs`: resource discovery during startup.
- `src/reload/manager.rs`: resource discovery during reload.
- `src/router.rs`: resource read routing, or a new `McpRouter` if the tool-only name becomes misleading.
- `src/server.rs`: MCP method handlers.
- `tests/*`: focused unit and integration coverage.

Do not combine this work with prompts, completion, subscriptions, or UI changes.

## Open Decisions

There are no required product decisions before implementation. The implementation plan should choose whether to include template wrapping in v1 or explicitly defer it to return an empty `resourceTemplates` list.

The recommended implementation path is:

1. Concrete resources first: list, URI mapping, read.
2. Empty `resourceTemplates` response to remove probe warnings.
3. Template wrapping only if the first two steps remain small after tests are in place.

