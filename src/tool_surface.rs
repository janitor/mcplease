use std::sync::Arc;

use serde_json::{json, Value};

use crate::{
    error::{McpleaseError, Result},
    mcp::Tool,
    tool_search::ToolSearchIndex,
};

pub const SEARCH_TOOLS_NAME: &str = "search_tools";
pub const DESCRIBE_TOOLS_NAME: &str = "describe_tools";
pub const CALL_TOOL_NAME: &str = "call_tool";
pub const LIST_UPSTREAMS_NAME: &str = "list_upstreams";

#[derive(Clone)]
pub enum ToolSurface {
    Static,
    Search { index: Arc<dyn ToolSearchIndex> },
}

impl ToolSurface {
    pub fn visible_tools(&self, tools: Vec<Tool>) -> Vec<Tool> {
        match self {
            Self::Static => tools,
            Self::Search { .. } => gateway_tools(),
        }
    }

    pub fn is_search_mode(&self) -> bool {
        matches!(self, Self::Search { .. })
    }

    pub fn search_index(&self) -> Option<Arc<dyn ToolSearchIndex>> {
        match self {
            Self::Static => None,
            Self::Search { index } => Some(index.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchToolsArgs {
    pub query: Option<String>,
    pub upstream: Option<String>,
    pub limit: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DescribeToolsArgs {
    pub names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CallToolArgs {
    pub name: String,
    pub arguments: Value,
}

pub fn gateway_tools() -> Vec<Tool> {
    vec![
        search_tools_definition(),
        describe_tools_definition(),
        call_tool_definition(),
        list_upstreams_definition(),
    ]
}

pub fn parse_search_tools_arguments(value: &Value) -> Result<SearchToolsArgs> {
    let query = value
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|query| !query.is_empty())
        .map(str::to_string);
    let upstream = value
        .get("upstream")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|upstream| !upstream.is_empty())
        .map(str::to_string);
    if query.is_none() && upstream.is_none() {
        return Err(McpleaseError::InvalidConfig(
            "search_tools requires query or upstream".into(),
        ));
    }
    let limit = value
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(8)
        .clamp(1, 25) as usize;
    Ok(SearchToolsArgs {
        query,
        upstream,
        limit,
    })
}

pub fn parse_describe_tools_arguments(value: &Value) -> Result<DescribeToolsArgs> {
    let names = value
        .get("names")
        .and_then(Value::as_array)
        .ok_or_else(|| McpleaseError::InvalidConfig("describe_tools requires names".into()))?
        .iter()
        .map(|value| {
            value.as_str().map(str::to_string).ok_or_else(|| {
                McpleaseError::InvalidConfig("describe_tools names must be strings".into())
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(DescribeToolsArgs { names })
}

pub fn parse_call_tool_arguments(value: &Value) -> Result<CallToolArgs> {
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| McpleaseError::InvalidConfig("call_tool requires name".into()))?
        .to_string();
    let arguments = value.get("arguments").cloned().unwrap_or_else(|| json!({}));
    Ok(CallToolArgs { name, arguments })
}

fn search_tools_definition() -> Tool {
    Tool {
        name: SEARCH_TOOLS_NAME.to_string(),
        title: Some("Search MCP tools".to_string()),
        description: Some("Search the hidden mcplease tool catalog and return compact candidate tools. Use when the needed tool is not already known; otherwise use call_tool.".to_string()),
        input_schema: json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Natural language description of the task or capability needed."
                },
                "upstream": {
                    "type": "string",
                    "description": "Restrict results to one upstream namespace. Can be used without query to list tools from that upstream."
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 25,
                    "description": "Maximum number of tool candidates to return. Defaults to 8."
                }
            },
            "additionalProperties": false
        }),
        output_schema: None,
        annotations: None,
        extra: Default::default(),
    }
}

fn describe_tools_definition() -> Tool {
    Tool {
        name: DESCRIBE_TOOLS_NAME.to_string(),
        title: Some("Describe MCP tools".to_string()),
        description: Some("Return full tool definitions, including input schemas, for specific tool names found with search_tools.".to_string()),
        input_schema: json!({
            "type": "object",
            "properties": {
                "names": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Exact exposed tool names to describe."
                }
            },
            "required": ["names"],
            "additionalProperties": false
        }),
        output_schema: None,
        annotations: None,
        extra: Default::default(),
    }
}

fn call_tool_definition() -> Tool {
    Tool {
        name: CALL_TOOL_NAME.to_string(),
        title: Some("Call MCP tool".to_string()),
        description: Some(
            "Call a tool from this server's catalog by exact name. If you already know the name, use this instead of search_tools."
                .to_string(),
        ),
        input_schema: json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "Exact exposed tool name to call."
                },
                "arguments": {
                    "type": "object",
                    "description": "Arguments for the target tool."
                }
            },
            "required": ["name"],
            "additionalProperties": false
        }),
        output_schema: None,
        annotations: None,
        extra: Default::default(),
    }
}

fn list_upstreams_definition() -> Tool {
    Tool {
        name: LIST_UPSTREAMS_NAME.to_string(),
        title: Some("List MCP upstreams".to_string()),
        description: Some(
            "Return the active upstream namespaces available through this mcplease server."
                .to_string(),
        ),
        input_schema: json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }),
        output_schema: None,
        annotations: None,
        extra: Default::default(),
    }
}
