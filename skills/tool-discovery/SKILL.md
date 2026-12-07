---
name: tool-discovery
description: Use when Codex needs a tool, MCP function, connector action, plugin capability, or app action that is not directly visible in the active tool list; when a user mentions tool_search, hidden tools, deferred tools, lazy-loaded tools, "tools for working with tools", or says a tool should exist but is not callable; or before falling back because a named MCP capability appears unavailable.
---

# Tool Discovery

Use discovery before concluding a tool is unavailable. Some sessions expose only a wrapper (`search_tools`, `describe_tools`, `call_tool`) — that is normal. A successful search means the tool is callable via `call_tool`, not missing from the session.

After discovery, continue with the domain skill (e.g. **remote-database**).

## mcplease

| Tool | Purpose |
|------|---------|
| `search_tools` | Find upstream tools by capability query |
| `describe_tools` | Get input schema when arguments are unclear |
| `call_tool` | Execute by exact `exposed_name` from search results |

Flow: `search_tools` → `describe_tools` (if needed) → `call_tool`. Fall back only after `call_tool` fails.

Other wrappers follow the same shape: `*_search_tools` → `*_describe_tools` → `*_call_tool`.

## Query Guidance

- Search by capability and product name together, not only the exact function name.
- Scope discovery to the user's task.

## Guardrails

- Do not claim unavailability without trying the wrapper's `call_tool`.
- Do not install plugins unless the user explicitly requested them and discovery cannot expose the tool.
- For write-impacting tools, follow the domain skill's safety rules after discovery.
