use std::{
    collections::BTreeSet, convert::Infallible, future, path::PathBuf, sync::mpsc, sync::Arc,
    time::Instant,
};

use axum::{
    extract::{Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode, Uri},
    middleware::{self, Next},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::get,
    Json, Router,
};
use futures_util::{stream, Stream, StreamExt};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use time::OffsetDateTime;
use tokio::sync::{
    broadcast::{error::RecvError, Receiver},
    RwLock,
};
use tokio::task;
use tower_http::cors::CorsLayer;
use tracing::{debug, warn};
use uuid::Uuid;

use crate::{
    client_events::ClientEventHub,
    error::{McpleaseError, Result},
    mcp::{
        error, success, tool_error_result, JsonRpcId, JsonRpcRequest, JsonRpcResponse,
        PROTOCOL_VERSION,
    },
    modern,
    router::ToolRouter,
    session::ClientSessions,
    skills,
    stats::{format_called_at, ToolCallEvent},
    tool_policy::{disabled_tool_names, is_tool_disabled},
    tool_search::ToolSearchIndex,
    tool_surface::{
        parse_call_tool_arguments, parse_describe_tools_arguments, parse_search_tools_arguments,
        ToolSurface, CALL_TOOL_NAME, DESCRIBE_TOOLS_NAME, LIST_UPSTREAMS_NAME, SEARCH_TOOLS_NAME,
    },
};

const UNKNOWN_CLIENT: &str = "unknown";

#[derive(Clone)]
struct AppState {
    router: Arc<RwLock<ToolRouter>>,
    sessions: ClientSessions,
    stats: Option<mpsc::SyncSender<ToolCallEvent>>,
    storage_path: Option<PathBuf>,
    events: ClientEventHub,
    surface: ToolSurface,
}

pub fn app(
    router: Arc<RwLock<ToolRouter>>,
    sessions: ClientSessions,
    stats: Option<mpsc::SyncSender<ToolCallEvent>>,
    storage_path: Option<PathBuf>,
    events: ClientEventHub,
    search_index: Option<Arc<dyn ToolSearchIndex>>,
) -> Router {
    let static_state = AppState {
        router: router.clone(),
        sessions: sessions.clone(),
        stats: stats.clone(),
        storage_path: storage_path.clone(),
        events: events.clone(),
        surface: ToolSurface::Static,
    };
    let search_surface = match search_index {
        Some(index) => ToolSurface::Search { index },
        None => ToolSurface::Static,
    };
    let search_state = AppState {
        router,
        sessions,
        stats,
        storage_path,
        events,
        surface: search_surface,
    };

    let static_routes = Router::new()
        .route("/", get(handle_mcp_get).post(handle_mcp_post))
        .route("/mcp", get(handle_mcp_get).post(handle_mcp_post))
        .with_state(static_state);
    let search_routes = Router::new()
        .route("/mcp/search", get(handle_mcp_get).post(handle_mcp_post))
        .with_state(search_state);

    static_routes
        .merge(search_routes)
        .layer(CorsLayer::permissive())
        // Outermost, so it refuses CORS preflights too.
        .layer(middleware::from_fn(refuse_other_sites))
}

/// Keeps web pages from calling tools with the user's credentials: any page in
/// the user's browser can reach a port on this machine.
async fn refuse_other_sites(request: Request, next: Next) -> Response {
    match request.headers().get(header::ORIGIN) {
        Some(origin) if !is_local_origin(origin) => {
            warn!(?origin, "refused a request from another site");
            StatusCode::FORBIDDEN.into_response()
        }
        _ => next.run(request).await,
    }
}

/// A page served from this machine, such as MCP Inspector, or an app with its
/// own URL scheme, which no web page can claim.
fn is_local_origin(origin: &HeaderValue) -> bool {
    let Ok(origin) = origin.to_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    match origin.split_once("://") {
        Some(("http" | "https", _)) => origin
            .parse::<Uri>()
            .is_ok_and(|uri| matches!(uri.host(), Some("localhost" | "127.0.0.1" | "[::1]"))),
        Some(_) => true,
        None => false,
    }
}

async fn handle_mcp_get(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let accepts_sse = headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("text/event-stream"));
    if !accepts_sse {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }

    let Some(session_id) = headers
        .get("mcp-session-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };

    if state.sessions.client_name(&session_id).is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }

    let closed = state.events.closed();
    sse_response(event_payloads(state.events.subscribe(session_id).await).take_until(closed))
}

async fn handle_mcp_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<JsonRpcRequest>,
) -> Response {
    let Some(id) = request.id.clone() else {
        return handle_notification(&request.method);
    };
    debug!(method = %request.method, id = ?id, "received mcp request");

    if modern::is_modern(&request.params) {
        return handle_modern_request(id, &headers, request, &state).await;
    }
    if request.method == "initialize" {
        return handle_initialize(id, &request.params, &state).await;
    }
    let client_name = resolve_client_name(&headers, &state.sessions);
    json_response(dispatch(id, &request.method, &request.params, &client_name, &state).await)
}

async fn handle_initialize(id: JsonRpcId, params: &Value, state: &AppState) -> Response {
    let client_name = client_name_from_initialize(params);
    let session_id = state.sessions.register(client_name.to_string());
    debug!(client_name, %session_id, "registered mcp client session");
    let mut result = json!({
        "protocolVersion": PROTOCOL_VERSION,
        "capabilities": capabilities(),
        "serverInfo": server_info()
    });
    add_instructions(&mut result, state).await;
    let mut response = json_response(success(id, result));
    if let Ok(header_value) = HeaderValue::from_str(&session_id) {
        response
            .headers_mut()
            .insert("mcp-session-id", header_value);
    }
    response
}

/// A request of revision 2026-07-28 (see `modern`).
async fn handle_modern_request(
    id: JsonRpcId,
    headers: &HeaderMap,
    request: JsonRpcRequest,
    state: &AppState,
) -> Response {
    if let Err(rejection) = modern::validate(headers, &request) {
        warn!(method = %request.method, error = %rejection.message, "rejected mcp request");
        let response = JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id,
            result: None,
            error: Some(rejection),
        };
        return (StatusCode::BAD_REQUEST, Json(response)).into_response();
    }

    let client_name = modern::client_name(&request.params).unwrap_or(UNKNOWN_CLIENT);
    let mut response = match request.method.as_str() {
        "server/discover" => {
            let mut result = modern::discover(capabilities());
            add_instructions(&mut result, state).await;
            if state.surface.is_search_mode() {
                // The instructions name the upstreams, and a reload changes those.
                result["ttlMs"] = json!(0);
            }
            success(id, result)
        }
        "subscriptions/listen" => match modern::wants_tool_changes(&request.params) {
            Some(tool_changes) => return listen(id, tool_changes, state).await,
            None => error(
                id,
                -32602,
                "subscriptions/listen requires a valid params.notifications",
            ),
        },
        "tools/call" if !is_object_or_absent(request.params.get("arguments")) => {
            error(id, -32602, "tools/call arguments must be an object")
        }
        "tools/call" => {
            let call = call_tool(id.clone(), &request.params, client_name, state).await;
            match call.unknown_tool {
                Some(message) => error(id, -32602, message),
                None => call.response,
            }
        }
        method => dispatch(id, method, &request.params, client_name, state).await,
    };
    response.result = response
        .result
        .map(|result| modern::complete(&request.method, result, server_info()));
    (modern::status(response.error.as_ref()), Json(response)).into_response()
}

fn is_object_or_absent(value: Option<&Value>) -> bool {
    value.is_none_or(Value::is_object)
}

/// The `subscriptions/listen` stream: an acknowledgment, a notification for
/// each tool list change if the client asked for them, and a result when the
/// daemon stops.
async fn listen(id: JsonRpcId, tool_changes: bool, state: &AppState) -> Response {
    let changes = if tool_changes {
        // Subscribed before the acknowledgment goes out, so no change is missed.
        let changes = state.events.subscribe(Uuid::new_v4().to_string()).await;
        let changed = modern::tools_list_changed(&id);
        event_payloads(changes)
            .map(move |_| changed.clone())
            .boxed()
    } else {
        stream::pending().boxed()
    };
    let messages = stream::once(future::ready(modern::acknowledged(&id, tool_changes)))
        .chain(changes.take_until(state.events.closed()))
        .chain(stream::once(future::ready(modern::subscription_closed(
            &id,
        ))));
    ([("x-accel-buffering", "no")], sse_response(messages)).into_response()
}

fn event_payloads(rx: Receiver<String>) -> impl Stream<Item = String> + Send {
    stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(payload) => return Some((payload, rx)),
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => return None,
            }
        }
    })
}

fn sse_response(messages: impl Stream<Item = String> + Send + 'static) -> Response {
    Sse::new(messages.map(|message| Ok::<_, Infallible>(Event::default().data(message))))
        .keep_alive(KeepAlive::default())
        .into_response()
}

async fn add_instructions(result: &mut Value, state: &AppState) {
    let upstreams = state.router.read().await.active_namespaces();
    if let Some(instructions) = state.surface.instructions(&upstreams) {
        result["instructions"] = json!(instructions);
    }
}

fn capabilities() -> Value {
    json!({
        "tools": {
            "listChanged": true
        },
        "resources": {},
        "extensions": {
            (skills::EXTENSION): {}
        }
    })
}

fn server_info() -> Value {
    json!({
        "name": "mcplease",
        "version": env!("CARGO_PKG_VERSION")
    })
}

/// The methods both protocol revisions have.
async fn dispatch(
    id: JsonRpcId,
    method: &str,
    params: &Value,
    client_name: &str,
    state: &AppState,
) -> JsonRpcResponse {
    match method {
        "tools/list" => {
            let (tools, catalog_generation, upstreams) = {
                let router = state.router.read().await;
                (
                    router.catalog().list_tools(),
                    router.catalog_generation(),
                    router.active_namespaces(),
                )
            };
            let disabled = disabled_names_from_storage(state.storage_path.clone()).await;
            let tools: Vec<_> = match disabled {
                Some(disabled) => tools
                    .into_iter()
                    .filter(|tool| !disabled.contains(&tool.name))
                    .collect(),
                None => tools,
            };
            let tools = state.surface.visible_tools(tools, &upstreams);
            success(
                id,
                json!({
                    "tools": tools,
                    "_meta": {
                        "catalogGeneration": catalog_generation
                    }
                }),
            )
        }
        "tools/call" => call_tool(id, params, client_name, state).await.response,
        "skills/list" => success(id, skills::list()),
        "skills/get" => match skills::get(params) {
            Ok(result) => success(id, result),
            Err(message) => error(id, -32602, message),
        },
        "resources/list" => success(id, skills::resources()),
        "resources/read" => match skills::read(params) {
            Ok(result) => success(id, result),
            Err(message) => error(id, -32602, message),
        },
        other => {
            warn!(method = %other, "unknown mcp method");
            error(id, -32601, format!("method not found: {other}"))
        }
    }
}

async fn call_tool(id: JsonRpcId, params: &Value, client_name: &str, state: &AppState) -> ToolCall {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        warn!("tools/call missing params.name");
        return error(id, -32602, "tools/call requires params.name").into();
    };
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    if state.surface.is_search_mode() {
        if let Some(response) =
            handle_gateway_tool_call(id.clone(), name, arguments.clone(), client_name, state).await
        {
            return response.into();
        }
    }

    let outcome = call_real_tool(id, name.to_string(), arguments, client_name, state).await;
    ToolCall {
        unknown_tool: outcome.error_message.filter(|_| outcome.unknown_tool),
        response: outcome.response,
    }
}

/// The answer to a `tools/call`. An unknown tool is a tool error result to
/// older clients and a protocol error, with this message, in 2026-07-28.
struct ToolCall {
    response: JsonRpcResponse,
    unknown_tool: Option<String>,
}

impl From<JsonRpcResponse> for ToolCall {
    fn from(response: JsonRpcResponse) -> Self {
        Self {
            response,
            unknown_tool: None,
        }
    }
}

fn handle_notification(method: &str) -> Response {
    if method == "notifications/initialized" || method.starts_with("notifications/") {
        debug!(method, "received mcp notification");
        return StatusCode::ACCEPTED.into_response();
    }

    warn!(method, "unknown mcp notification");
    StatusCode::ACCEPTED.into_response()
}

fn json_response(response: JsonRpcResponse) -> Response {
    Json(response).into_response()
}

async fn handle_gateway_tool_call(
    id: JsonRpcId,
    name: &str,
    arguments: Value,
    client_name: &str,
    state: &AppState,
) -> Option<JsonRpcResponse> {
    match name {
        SEARCH_TOOLS_NAME => {
            let started = Instant::now();
            let namespace = tool_namespace(SEARCH_TOOLS_NAME);
            let args = match parse_search_tools_arguments(&arguments) {
                Ok(args) => args,
                Err(error) => {
                    record_tool_call(
                        &state.stats,
                        client_name,
                        SEARCH_TOOLS_NAME,
                        &namespace,
                        started.elapsed(),
                        false,
                        Some(error.to_string()),
                    );
                    return Some(crate::mcp::error(id, -32602, error.to_string()));
                }
            };
            let Some(index) = state.surface.search_index() else {
                record_tool_call(
                    &state.stats,
                    client_name,
                    SEARCH_TOOLS_NAME,
                    &namespace,
                    started.elapsed(),
                    false,
                    Some("tool search is not enabled".to_string()),
                );
                return Some(crate::mcp::error(id, -32000, "tool search is not enabled"));
            };
            let (result, stats_success, error_message) =
                match tokio::task::spawn_blocking(move || {
                    index.search(args.query.as_deref(), args.upstream.as_deref(), args.limit)
                })
                .await
                {
                    Ok(Ok(hits)) => {
                        let text = serde_json::to_string_pretty(&hits)
                            .unwrap_or_else(|_| "[]".to_string());
                        (
                            json!({
                                "content": [{
                                    "type": "text",
                                    "text": text
                                }],
                                "structuredContent": {"tools": hits},
                                "isError": false
                            }),
                            true,
                            None,
                        )
                    }
                    Ok(Err(error)) => {
                        let message = error.to_string();
                        (tool_error_result(message.clone()), false, Some(message))
                    }
                    Err(error) => {
                        let message = format!("tool search task failed: {error}");
                        (tool_error_result(message.clone()), false, Some(message))
                    }
                };
            record_tool_call(
                &state.stats,
                client_name,
                SEARCH_TOOLS_NAME,
                &namespace,
                started.elapsed(),
                stats_success,
                error_message,
            );
            Some(success(id, result))
        }
        DESCRIBE_TOOLS_NAME => {
            let started = Instant::now();
            let namespace = tool_namespace(DESCRIBE_TOOLS_NAME);
            let args = match parse_describe_tools_arguments(&arguments) {
                Ok(args) => args,
                Err(error) => {
                    record_tool_call(
                        &state.stats,
                        client_name,
                        DESCRIBE_TOOLS_NAME,
                        &namespace,
                        started.elapsed(),
                        false,
                        Some(error.to_string()),
                    );
                    return Some(crate::mcp::error(id, -32602, error.to_string()));
                }
            };
            let disabled = disabled_names_from_storage(state.storage_path.clone())
                .await
                .unwrap_or_default();
            let tools = {
                let router = state.router.read().await;
                router
                    .catalog()
                    .list_tools()
                    .into_iter()
                    .filter(|tool| args.names.contains(&tool.name))
                    .filter(|tool| !disabled.contains(&tool.name))
                    .collect::<Vec<_>>()
            };
            record_tool_call(
                &state.stats,
                client_name,
                DESCRIBE_TOOLS_NAME,
                &namespace,
                started.elapsed(),
                true,
                None,
            );
            let text = serde_json::to_string_pretty(&tools).unwrap_or_else(|_| "[]".to_string());
            Some(success(
                id,
                json!({
                    "content": [{
                        "type": "text",
                        "text": text
                    }],
                    "structuredContent": {"tools": tools},
                    "isError": false
                }),
            ))
        }
        CALL_TOOL_NAME => {
            let started = Instant::now();
            let namespace = tool_namespace(CALL_TOOL_NAME);
            let args = match parse_call_tool_arguments(&arguments) {
                Ok(args) => args,
                Err(error) => {
                    record_tool_call(
                        &state.stats,
                        client_name,
                        CALL_TOOL_NAME,
                        &namespace,
                        started.elapsed(),
                        false,
                        Some(error.to_string()),
                    );
                    return Some(crate::mcp::error(id, -32602, error.to_string()));
                }
            };
            let outcome = call_real_tool(id, args.name, args.arguments, client_name, state).await;
            record_tool_call(
                &state.stats,
                client_name,
                CALL_TOOL_NAME,
                &namespace,
                started.elapsed(),
                outcome.success,
                outcome.error_message.clone(),
            );
            Some(outcome.response)
        }
        LIST_UPSTREAMS_NAME => {
            let started = Instant::now();
            let namespace = tool_namespace(LIST_UPSTREAMS_NAME);
            let upstreams = {
                let router = state.router.read().await;
                router.active_namespaces().into_iter().collect::<Vec<_>>()
            };
            record_tool_call(
                &state.stats,
                client_name,
                LIST_UPSTREAMS_NAME,
                &namespace,
                started.elapsed(),
                true,
                None,
            );
            let text =
                serde_json::to_string_pretty(&upstreams).unwrap_or_else(|_| "[]".to_string());
            Some(success(
                id,
                json!({
                    "content": [{
                        "type": "text",
                        "text": text
                    }],
                    "structuredContent": {"upstreams": upstreams},
                    "isError": false
                }),
            ))
        }
        _ => None,
    }
}

struct ToolCallResponse {
    response: JsonRpcResponse,
    success: bool,
    error_message: Option<String>,
    unknown_tool: bool,
}

async fn call_real_tool(
    id: JsonRpcId,
    name: String,
    arguments: Value,
    client_name: &str,
    state: &AppState,
) -> ToolCallResponse {
    let target = state.router.read().await.call_target(&name);
    let unknown_tool = target.is_err();
    // A removed tool can still be marked disabled; it is unknown all the same.
    if !unknown_tool && tool_disabled_in_storage(state.storage_path.clone(), name.clone()).await {
        warn!(tool = %name, "disabled tool call rejected");
        let error_message = format!("tool disabled: {name}");
        return ToolCallResponse {
            response: error(id, -32000, error_message.clone()),
            success: false,
            error_message: Some(error_message),
            unknown_tool: false,
        };
    }

    let namespace = tool_namespace(&name);
    debug!(tool = %name, client = %client_name, "routing tools/call");
    let started = Instant::now();
    let call_result = match target {
        Ok(target) => target
            .upstream
            .call_tool(&target.original_name, arguments)
            .await
            .map_err(|error| error.to_string())
            .and_then(check_tool_result),
        Err(error) => Err(error.to_string()),
    };
    match call_result {
        Ok(result) => {
            record_tool_call(
                &state.stats,
                client_name,
                &name,
                &namespace,
                started.elapsed(),
                true,
                None,
            );
            ToolCallResponse {
                response: success(id, result),
                success: true,
                error_message: None,
                unknown_tool,
            }
        }
        Err(error_message) => {
            warn!(tool = %name, error = %error_message, "tools/call failed");
            record_tool_call(
                &state.stats,
                client_name,
                &name,
                &namespace,
                started.elapsed(),
                false,
                Some(error_message.clone()),
            );
            ToolCallResponse {
                response: success(id, tool_error_result(error_message.clone())),
                success: false,
                error_message: Some(error_message),
                unknown_tool,
            }
        }
    }
}

/// Catches an upstream answer that no client could read as a tool result.
fn check_tool_result(result: Value) -> std::result::Result<Value, String> {
    let content_is_list = result.get("content").is_none_or(Value::is_array);
    if result.is_object() && content_is_list {
        Ok(result)
    } else {
        Err("upstream returned a malformed tool result".to_string())
    }
}

fn client_name_from_initialize(params: &Value) -> &str {
    params
        .get("clientInfo")
        .and_then(|value| value.get("name"))
        .and_then(Value::as_str)
        .unwrap_or(UNKNOWN_CLIENT)
}

fn resolve_client_name(headers: &HeaderMap, sessions: &ClientSessions) -> String {
    headers
        .get("mcp-session-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|session_id| sessions.client_name(session_id))
        .unwrap_or_else(|| UNKNOWN_CLIENT.to_string())
}

fn tool_namespace(tool_name: &str) -> String {
    tool_name
        .split_once('_')
        .map(|(namespace, _)| namespace.to_string())
        .unwrap_or_else(|| UNKNOWN_CLIENT.to_string())
}

async fn disabled_names_from_storage(storage_path: Option<PathBuf>) -> Option<BTreeSet<String>> {
    let path = storage_path?;
    match task::spawn_blocking(move || {
        let connection = readonly_connection(path)?;
        disabled_tool_names(&connection)
    })
    .await
    {
        Ok(Ok(names)) => Some(names),
        Ok(Err(error)) => {
            warn!(%error, "failed to read disabled tools");
            None
        }
        Err(error) => {
            warn!(%error, "disabled tools read task failed");
            None
        }
    }
}

async fn tool_disabled_in_storage(storage_path: Option<PathBuf>, tool_name: String) -> bool {
    let Some(path) = storage_path else {
        return false;
    };
    match task::spawn_blocking(move || {
        let connection = readonly_connection(path)?;
        is_tool_disabled(&connection, &tool_name)
    })
    .await
    {
        Ok(Ok(disabled)) => disabled,
        Ok(Err(error)) => {
            warn!(%error, "failed to check disabled tool");
            false
        }
        Err(error) => {
            warn!(%error, "disabled tool check task failed");
            false
        }
    }
}

fn readonly_connection(path: PathBuf) -> Result<Connection> {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|source| {
        McpleaseError::StorageQuery {
            message: source.to_string(),
        }
    })
}

fn record_tool_call(
    stats: &Option<mpsc::SyncSender<ToolCallEvent>>,
    client_name: &str,
    tool_name: &str,
    namespace: &str,
    duration: std::time::Duration,
    success: bool,
    error_message: Option<String>,
) {
    let Some(sender) = stats else {
        return;
    };

    let event = ToolCallEvent {
        called_at: format_called_at(OffsetDateTime::now_utc()),
        client_name: client_name.to_string(),
        tool_name: tool_name.to_string(),
        namespace: namespace.to_string(),
        duration,
        success,
        error_message,
    };

    if let Err(error) = sender.try_send(event) {
        warn!(%error, "dropping tool call stats event");
    }
}
