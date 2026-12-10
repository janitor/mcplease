use std::{collections::BTreeSet, sync::Arc};

use mcplease::{
    mcp::Tool,
    tool_search::{ToolSearchDocument, ToolSearchHit, ToolSearchIndex},
    tool_surface::{
        gateway_tools, parse_call_tool_arguments, parse_describe_tools_arguments,
        parse_search_tools_arguments, ToolSurface,
    },
};
use serde_json::json;

#[derive(Default)]
struct EmptyIndex;

impl ToolSearchIndex for EmptyIndex {
    fn rebuild(&self, _documents: &[ToolSearchDocument]) -> mcplease::error::Result<()> {
        Ok(())
    }

    fn search(
        &self,
        _query: Option<&str>,
        _upstream: Option<&str>,
        _limit: usize,
    ) -> mcplease::error::Result<Vec<ToolSearchHit>> {
        Ok(Vec::new())
    }
}

#[test]
fn gateway_tools_are_small_and_stable() {
    let tools = gateway_tools(&BTreeSet::new());
    let names: Vec<_> = tools.iter().map(|tool| tool.name.as_str()).collect();

    assert_eq!(
        names,
        vec![
            "search_tools",
            "describe_tools",
            "call_tool",
            "list_upstreams"
        ]
    );
    assert!(tools.iter().all(|tool| tool
        .input_schema
        .get("type")
        .and_then(|value| value.as_str())
        == Some("object")));
}

#[test]
fn static_surface_passes_real_tools_through() {
    let tools = vec![Tool::new("github_search")];

    assert_eq!(
        ToolSurface::Static.visible_tools(tools.clone(), &BTreeSet::new()),
        tools
    );
}

#[test]
fn search_surface_replaces_real_tools_with_gateway_tools() {
    let surface = ToolSurface::Search {
        index: Arc::new(EmptyIndex),
    };

    let visible = surface.visible_tools(vec![Tool::new("github_search")], &BTreeSet::new());

    assert_eq!(visible.len(), 4);
    assert_eq!(visible[0].name, "search_tools");
}

#[test]
fn search_surface_names_the_upstreams() {
    let search = ToolSurface::Search {
        index: Arc::new(EmptyIndex),
    };
    let upstreams = BTreeSet::from(["tavily".to_string(), "github".to_string()]);

    let instructions = search.instructions(&upstreams).unwrap();
    assert!(instructions.contains("github, tavily"), "{instructions}");
    let description = search.visible_tools(Vec::new(), &upstreams)[0]
        .description
        .clone()
        .unwrap();
    assert!(
        description.ends_with("Available upstreams: github, tavily."),
        "{description}"
    );

    assert_eq!(search.instructions(&BTreeSet::new()), None);
    assert_eq!(ToolSurface::Static.instructions(&upstreams), None);
}

#[test]
fn gateway_argument_parsers_accept_valid_arguments() {
    let search = parse_search_tools_arguments(&json!({
        "query": "find github repositories",
        "limit": 3
    }))
    .unwrap();
    assert_eq!(search.query.as_deref(), Some("find github repositories"));
    assert_eq!(search.upstream, None);
    assert_eq!(search.limit, 3);

    let upstream_search = parse_search_tools_arguments(&json!({
        "upstream": "github"
    }))
    .unwrap();
    assert_eq!(upstream_search.query, None);
    assert_eq!(upstream_search.upstream.as_deref(), Some("github"));

    let describe = parse_describe_tools_arguments(&json!({
        "names": ["github_search"]
    }))
    .unwrap();
    assert_eq!(describe.names, vec!["github_search".to_string()]);

    let call = parse_call_tool_arguments(&json!({
        "name": "github_search",
        "arguments": {"query": "mcplease"}
    }))
    .unwrap();
    assert_eq!(call.name, "github_search");
    assert_eq!(call.arguments, json!({"query": "mcplease"}));
}
