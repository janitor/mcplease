# Tool Description Rewrite Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** When mcplease namespaces upstream tools (`{namespace}_{original_name}`), rewrite `description` fields so intra-upstream tool references use the exposed names clients actually call.

**Architecture:** Before storing tools in `ToolCatalog`, collect all original tool names for that upstream, then rewrite each tool's `description` by replacing only known tool names (longest-first, with safe delimiters). Cross-namespace references and `inputSchema` are left unchanged.

**Tech Stack:** Rust 2021, existing `regex` crate (already in `Cargo.toml`), existing `Tool` / `ToolCatalog` types.

---

## File Structure

| File | Responsibility |
|------|----------------|
| `src/catalog.rs` | `rewrite_tool_references` helper + two-pass `add_upstream_tools` |
| `tests/catalog_router_test.rs` | Unit tests for rewrite behavior and catalog integration |

Out of scope:
- Cross-namespace rewrites (descriptions mentioning tools from another upstream stay as-is)
- `inputSchema` / nested JSON string rewriting
- README or design doc updates

## Replacement Rules

Given namespace `tablepro` and upstream tools `["list_connections", "query"]`:

1. **Collect names** from the incoming `Vec<Tool>` before any mutation.
2. **Sort names by length descending** so `search_repositories` is handled before `search`.
3. For each known `name`, replace these forms in `description`:
   - Backticks: `` `list_connections` `` → `` `tablepro_list_connections` ``
   - Double quotes: `"list_connections"` → `"tablepro_list_connections"`
   - Single quotes: `'list_connections'` → `'tablepro_list_connections'`
   - Bare identifier: word-boundary match (`\blist_connections\b`) → `tablepro_list_connections`
4. Use `regex::escape` on tool names (names are `[a-zA-Z0-9_]+` in practice).
5. Skip `description: None` unchanged.
6. Only names present in the upstream's own tool list are candidates — arbitrary prose is never touched unless it exactly matches a known tool name with the delimiter rules above.

## Examples

| Input description | Namespace | Tools in upstream | Output |
|---|---|---|---|
| `Call list_connections first, then query` | `tablepro` | `list_connections`, `query` | `Call tablepro_list_connections first, then tablepro_query` |
| `Use \`search_repositories\` or \`search\`` | `github` | `search`, `search_repositories` | `Use \`github_search_repositories\` or \`github_search\`` |
| `Run a query against the database` | `tablepro` | `query` | `Run a tablepro_query against the database` *(acceptable trade-off when a tool is literally named `query`)* |
| `Also see fibery_search for Fibery` | `tablepro` | `query` | unchanged *(cross-namespace, out of scope)* |

---

### Task 1: `rewrite_tool_references` helper

**Files:**
- Modify: `src/catalog.rs`
- Test: `tests/catalog_router_test.rs`

- [ ] **Step 1: Write failing tests for the rewrite helper**

Add at the top of `tests/catalog_router_test.rs`:

```rust
use mcplease::catalog::rewrite_tool_references;
```

Add tests:

```rust
#[test]
fn rewrite_replaces_backtick_quoted_and_bare_tool_names() {
    let names = vec![
        "list_connections".to_string(),
        "query".to_string(),
    ];

    let input = "Call `list_connections` first, then \"query\", then query.";
    let output = rewrite_tool_references(input, "tablepro", &names);

    assert_eq!(
        output,
        "Call `tablepro_list_connections` first, then \"tablepro_query\", then tablepro_query."
    );
}

#[test]
fn rewrite_prefers_longer_tool_names_first() {
    let names = vec![
        "search".to_string(),
        "search_repositories".to_string(),
    ];

    let input = "Use `search_repositories` and `search`.";
    let output = rewrite_tool_references(input, "github", &names);

    assert_eq!(
        output,
        "Use `github_search_repositories` and `github_search`."
    );
}

#[test]
fn rewrite_does_not_touch_unknown_names() {
    let names = vec!["query".to_string()];

    let input = "See fibery_search for cross-upstream usage.";
    let output = rewrite_tool_references(input, "tablepro", &names);

    assert_eq!(output, input);
}

#[test]
fn rewrite_does_not_replace_substring_inside_longer_identifier() {
    let names = vec!["search".to_string()];

    let input = "Use github_search when already prefixed.";
    let output = rewrite_tool_references(input, "github", &names);

    assert_eq!(output, input);
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test rewrite_ -- --nocapture`

Expected: FAIL — `rewrite_tool_references` not found / not public

- [ ] **Step 3: Implement `rewrite_tool_references`**

In `src/catalog.rs`, add:

```rust
use regex::Regex;

pub fn rewrite_tool_references(
    description: &str,
    namespace: &str,
    tool_names: &[String],
) -> String {
    let mut names: Vec<&str> = tool_names.iter().map(String::as_str).collect();
    names.sort_by_key(|name| std::cmp::Reverse(name.len()));

    let mut output = description.to_string();
    for name in names {
        let exposed = format!("{namespace}_{name}");
        let escaped = regex::escape(name);

        output = output.replace(&format!("`{name}`"), &format!("`{exposed}`"));
        output = output.replace(&format!("\"{name}\""), &format!("\"{exposed}\""));
        output = output.replace(&format!("'{name}'"), &format!("'{exposed}'"));

        let bare = Regex::new(&format!(r"\b{escaped}\b")).expect("valid tool-name regex");
        output = bare.replace_all(&output, exposed.as_str()).into_owned();
    }

    output
}
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test rewrite_ -- --nocapture`

Expected: all four `rewrite_*` tests PASS

- [ ] **Step 5: Commit**

```bash
git add src/catalog.rs tests/catalog_router_test.rs
git commit -m "feat: rewrite intra-upstream tool names in descriptions"
```

---

### Task 2: Integrate rewrite into `add_upstream_tools`

**Files:**
- Modify: `src/catalog.rs:21-37`
- Test: `tests/catalog_router_test.rs`

- [ ] **Step 1: Write failing catalog integration test**

Update the existing `catalog_namespaces_tools_and_preserves_original_name` test helper and add a new test.

Change the helper to accept an optional description, or add a dedicated test:

```rust
#[test]
fn catalog_rewrites_intra_upstream_tool_references_in_description() {
    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools(
            "tablepro",
            vec![
                Tool {
                    name: "list_connections".to_string(),
                    description: Some(
                        "Lists connections. Use query after `list_connections`.".to_string(),
                    ),
                    input_schema: json!({"type": "object"}),
                },
                Tool {
                    name: "query".to_string(),
                    description: Some("Run query once list_connections is ready.".to_string()),
                    input_schema: json!({"type": "object"}),
                },
            ],
        )
        .unwrap();

    let mut tools = catalog.list_tools();
    tools.sort_by(|a, b| a.name.cmp(&b.name));

    assert_eq!(tools[0].name, "tablepro_list_connections");
    assert_eq!(
        tools[0].description.as_deref(),
        Some("Lists connections. Use tablepro_query after `tablepro_list_connections`.")
    );
    assert_eq!(tools[1].name, "tablepro_query");
    assert_eq!(
        tools[1].description.as_deref(),
        Some("Run tablepro_query once tablepro_list_connections is ready.")
    );
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test catalog_rewrites_intra_upstream -- --nocapture`

Expected: FAIL — descriptions still contain unprefixed names

- [ ] **Step 3: Update `add_upstream_tools` to two-pass rewrite**

Replace the body of `add_upstream_tools`:

```rust
pub fn add_upstream_tools(&mut self, namespace: &str, tools: Vec<Tool>) -> Result<()> {
    let original_names: Vec<String> = tools.iter().map(|tool| tool.name.clone()).collect();

    for mut tool in tools {
        let original_name = tool.name.clone();
        let exposed_name = format!("{namespace}_{original_name}");
        tool.name = exposed_name.clone();

        if let Some(description) = tool.description.take() {
            tool.description = Some(rewrite_tool_references(
                &description,
                namespace,
                &original_names,
            ));
        }

        self.exposed.insert(exposed_name.clone(), tool);
        self.mappings.insert(
            exposed_name,
            ToolMapping {
                namespace: namespace.to_string(),
                original_name,
            },
        );
    }

    Ok(())
}
```

- [ ] **Step 4: Run all catalog tests**

Run: `cargo test catalog_ -- --nocapture`

Expected: PASS (including updated `catalog_namespaces_tools_and_preserves_original_name` — its description `"search description"` has no known tool token `search` as a bare word because of the trailing space and word `description`; if it fails, change that test's description to something without a bare `search` token, e.g. `"Search repositories"`)

- [ ] **Step 5: Run full test suite**

Run: `cargo test`

Expected: all tests PASS

- [ ] **Step 6: Commit**

```bash
git add src/catalog.rs tests/catalog_router_test.rs
git commit -m "feat: namespace tool descriptions during catalog discovery"
```

---

### Task 3: Fix pre-existing test that becomes a false positive

**Files:**
- Modify: `tests/catalog_router_test.rs`

The helper `fn tool(name: &str)` sets `description: Some(format!("{name} description"))`. After this change, a tool named `search` gets description `"search description"` where bare `search` is a known tool name and will be rewritten to `github_search description`.

- [ ] **Step 1: Update helper or assertion**

Either change the helper description to avoid bare tool names:

```rust
fn tool(name: &str) -> Tool {
    Tool {
        name: name.to_string(),
        description: Some(format!("Tool: {name}")),
        input_schema: json!({"type": "object"}),
    }
}
```

And update `catalog_namespaces_tools_and_preserves_original_name`:

```rust
assert_eq!(tools[0].description.as_deref(), Some("Tool: search"));
```

Or keep prose without the bare name as first token.

- [ ] **Step 2: Run tests**

Run: `cargo test catalog_namespaces -- --nocapture`

Expected: PASS

- [ ] **Step 3: Commit**

```bash
git add tests/catalog_router_test.rs
git commit -m "test: avoid bare tool names in catalog fixture descriptions"
```

---

## Self-Review

| Spec requirement | Task |
|---|---|
| Collect all upstream tool names before rewriting | Task 2, Step 3 |
| Replace only known tool names | Task 1, rewrite helper |
| Longest-first to avoid partial replacements | Task 1, sort + tests |
| Safe delimiters (backtick, quotes, word boundary) | Task 1, implementation |
| Ignore cross-namespace | Task 1, `rewrite_does_not_touch_unknown_names` |
| Prefix format `{namespace}_{name}` | unchanged from existing catalog |
| `inputSchema` untouched | out of scope |
| No false positives on substrings inside longer ids | Task 1, `rewrite_does_not_replace_substring_inside_longer_identifier` |

## Verification Checklist

- [ ] `cargo test rewrite_` — helper unit tests
- [ ] `cargo test catalog_` — catalog integration
- [ ] `cargo test` — full suite
- [ ] Manual spot-check: upstream whose tool descriptions reference sibling tools shows prefixed names in `tools/list` response
