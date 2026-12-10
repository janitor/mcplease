//! MCP revision 2026-07-28, served next to `mcp::PROTOCOL_VERSION` on the same
//! endpoints. It has no handshake and no sessions: each request names its
//! version and the client's capabilities in `params._meta`, mirrors some of its
//! fields into HTTP headers, and is checked and answered on its own.

use axum::http::{HeaderMap, StatusCode};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};

use crate::mcp::{JsonRpcError, JsonRpcId, JsonRpcRequest, PROTOCOL_VERSION};

pub const VERSION: &str = "2026-07-28";
/// The older one is for clients that open with `initialize`.
const SUPPORTED_VERSIONS: [&str; 2] = [VERSION, PROTOCOL_VERSION];

const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const CLIENT_INFO_KEY: &str = "io.modelcontextprotocol/clientInfo";
const CLIENT_CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";
const SERVER_INFO_KEY: &str = "io.modelcontextprotocol/serverInfo";
const SUBSCRIPTION_ID_KEY: &str = "io.modelcontextprotocol/subscriptionId";

const INVALID_PARAMS: i64 = -32602;
const HEADER_MISMATCH: i64 = -32020;
const UNSUPPORTED_VERSION: i64 = -32022;

fn meta<'a>(params: &'a Value, key: &str) -> Option<&'a Value> {
    params.get("_meta")?.get(key)
}

/// A header sent exactly once, as text.
fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    match (values.next(), values.next()) {
        (Some(value), None) => value.to_str().ok(),
        _ => None,
    }
}

/// Whether a request is of this revision or a later one, rather than from a
/// client of the older one. Only the body tells.
pub fn is_modern(params: &Value) -> bool {
    meta(params, VERSION_KEY).is_some_and(|version| version != PROTOCOL_VERSION)
}

/// Checks a request's metadata and the headers that mirror its body. Every
/// failure is answered with HTTP 400.
pub fn validate(headers: &HeaderMap, request: &JsonRpcRequest) -> Result<(), JsonRpcError> {
    let Some(version) = meta(&request.params, VERSION_KEY).and_then(Value::as_str) else {
        return Err(missing_meta(VERSION_KEY));
    };
    check_header(headers, "MCP-Protocol-Version", Some(version), false)?;
    if version != VERSION {
        return Err(JsonRpcError {
            code: UNSUPPORTED_VERSION,
            message: "Unsupported protocol version".to_string(),
            data: Some(json!({"supported": SUPPORTED_VERSIONS, "requested": version})),
        });
    }
    if !meta(&request.params, CLIENT_CAPABILITIES_KEY).is_some_and(Value::is_object) {
        return Err(missing_meta(CLIENT_CAPABILITIES_KEY));
    }
    check_header(headers, "Mcp-Method", Some(&request.method), false)?;
    let name_field = match request.method.as_str() {
        "tools/call" => "name",
        "resources/read" => "uri",
        _ => return Ok(()),
    };
    let name = request.params.get(name_field).and_then(Value::as_str);
    check_header(headers, "Mcp-Name", name, true)
}

fn missing_meta(key: &str) -> JsonRpcError {
    JsonRpcError {
        code: INVALID_PARAMS,
        message: format!("Missing or malformed _meta field: {key}"),
        data: None,
    }
}

/// `encodable` headers may carry their value as `=?base64?...?=`.
fn check_header(
    headers: &HeaderMap,
    name: &str,
    body: Option<&str>,
    encodable: bool,
) -> Result<(), JsonRpcError> {
    let raw = header(headers, name);
    let encoded = raw
        .filter(|_| encodable)
        .and_then(|value| value.strip_prefix("=?base64?")?.strip_suffix("?="));
    let matches = match encoded {
        Some(encoded) => {
            let decoded = STANDARD.decode(encoded).ok();
            decoded.is_some() && decoded.as_deref() == body.map(str::as_bytes)
        }
        None => raw.is_some() && raw == body,
    };
    if matches {
        return Ok(());
    }
    Err(JsonRpcError {
        code: HEADER_MISMATCH,
        message: match raw {
            Some(_) => format!("Header mismatch: {name} does not match the request body"),
            None => format!("Header mismatch: {name} is missing, repeated or malformed"),
        },
        data: None,
    })
}

pub fn client_name(params: &Value) -> Option<&str> {
    meta(params, CLIENT_INFO_KEY)?.get("name")?.as_str()
}

/// Adds what a result of this revision carries and an older one doesn't.
pub fn complete(method: &str, mut result: Value, server_info: Value) -> Value {
    if let Some(fields) = result.as_object_mut() {
        fields.insert("resultType".to_string(), json!("complete"));
        if method == "tools/list" {
            // Never fresh: reloads and tool toggles change the list at any time.
            fields.insert("ttlMs".to_string(), json!(0));
            fields.insert("cacheScope".to_string(), json!("private"));
            let tools = fields.get_mut("tools").and_then(Value::as_array_mut);
            for tool in tools.into_iter().flatten() {
                if let Some(schema) = tool.get_mut("inputSchema") {
                    remove_parameter_headers(schema);
                }
            }
        }
        if method == "tools/call" {
            // Required here; some upstreams send structuredContent alone.
            fields.entry("content").or_insert_with(|| json!([]));
        }
        let meta = fields.entry("_meta").or_insert_with(|| json!({}));
        if let Some(meta) = meta.as_object_mut() {
            meta.insert(SERVER_INFO_KEY.to_string(), server_info);
        }
    }
    result
}

/// Drops the `x-mcp-header` annotations of an input schema: they promise that
/// the server checks an `Mcp-Param-*` header against the argument, and mcplease
/// doesn't. Misplaced ones go too, as clients must hide a tool that has any.
fn remove_parameter_headers(schema: &mut Value) {
    match schema {
        Value::Object(keywords) => {
            keywords.remove("x-mcp-header");
            for (keyword, value) in keywords {
                match keyword.as_str() {
                    // Literal data and property names, not schemas.
                    "const" | "enum" | "default" | "examples" | "dependentRequired" => {}
                    // Schemas by name, and any name is allowed.
                    "properties" | "patternProperties" | "dependentSchemas" | "dependencies"
                    | "$defs" | "definitions" => {
                        if let Some(schemas) = value.as_object_mut() {
                            schemas.values_mut().for_each(remove_parameter_headers);
                        }
                    }
                    _ => remove_parameter_headers(value),
                }
            }
        }
        Value::Array(schemas) => schemas.iter_mut().for_each(remove_parameter_headers),
        _ => {}
    }
}

/// The `server/discover` result.
pub fn discover(capabilities: Value) -> Value {
    json!({
        "supportedVersions": SUPPORTED_VERSIONS,
        "capabilities": capabilities,
        "ttlMs": 0, // the instructions name the upstreams, and a reload changes those
        "cacheScope": "public"
    })
}

/// Whether a `subscriptions/listen` request asks for tool list changes, the
/// only notifications mcplease has; None without a well-formed filter.
pub fn wants_tool_changes(params: &Value) -> Option<bool> {
    let filter = params.get("notifications")?.as_object()?;
    let flag = |name| filter.get(name).map_or(Some(false), Value::as_bool);
    flag("promptsListChanged")?;
    flag("resourcesListChanged")?;
    if let Some(uris) = filter.get("resourceSubscriptions") {
        uris.as_array()?
            .iter()
            .all(Value::is_string)
            .then_some(())?;
    }
    flag("toolsListChanged")
}

/// The first message of a `subscriptions/listen` stream: what it will deliver.
pub fn acknowledged(id: &JsonRpcId, tool_changes: bool) -> String {
    let notifications = if tool_changes {
        json!({"toolsListChanged": true})
    } else {
        json!({})
    };
    json!({
        "jsonrpc": "2.0",
        "method": "notifications/subscriptions/acknowledged",
        "params": {"_meta": {SUBSCRIPTION_ID_KEY: id}, "notifications": notifications}
    })
    .to_string()
}

pub fn tools_list_changed(id: &JsonRpcId) -> String {
    json!({
        "jsonrpc": "2.0",
        "method": "notifications/tools/list_changed",
        "params": {"_meta": {SUBSCRIPTION_ID_KEY: id}}
    })
    .to_string()
}

/// The last message of a `subscriptions/listen` stream that the server ends.
pub fn subscription_closed(id: &JsonRpcId) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {"resultType": "complete", "_meta": {SUBSCRIPTION_ID_KEY: id}}
    })
    .to_string()
}

/// The HTTP status of an answer: an unknown method is 404, anything else that
/// got past `validate` is 200.
pub fn status(error: Option<&JsonRpcError>) -> StatusCode {
    match error {
        Some(error) if error.code == -32601 => StatusCode::NOT_FOUND,
        _ => StatusCode::OK,
    }
}
