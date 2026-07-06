use std::{collections::BTreeSet, path::PathBuf, sync::mpsc, sync::Arc, time::Instant};

use axum::{
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use time::OffsetDateTime;
use tokio::sync::RwLock;
use tokio::task;
use tower_http::cors::CorsLayer;
use tracing::{debug, warn};

use crate::{
    error::{McpleaseError, Result},
    mcp::{error, success, tool_error_result, JsonRpcRequest, JsonRpcResponse, PROTOCOL_VERSION},
    router::ToolRouter,
    session::ClientSessions,
    stats::{format_called_at, ToolCallEvent},
    tool_policy::{disabled_tool_names, is_tool_disabled},
};

const UNKNOWN_CLIENT: &str = "unknown";

#[derive(Clone)]
struct AppState {
    // Arc lets every request handler share the same router; RwLock lets many readers in at once.
    router: Arc<RwLock<ToolRouter>>,
    sessions: ClientSessions,
    // Stats are sent through a channel so request handling does not wait on SQLite writes.
    stats: Option<mpsc::SyncSender<ToolCallEvent>>,
    storage_path: Option<PathBuf>,
}

pub fn app(
    router: Arc<RwLock<ToolRouter>>,
    sessions: ClientSessions,
    stats: Option<mpsc::SyncSender<ToolCallEvent>>,
    storage_path: Option<PathBuf>,
) -> Router {
    Router::new()
        .route("/", post(handle_mcp))
        .route("/mcp", post(handle_mcp))
        .with_state(AppState {
            router,
            sessions,
            stats,
            storage_path,
        })
        .layer(CorsLayer::permissive())
}

async fn handle_mcp(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<JsonRpcRequest>,
) -> Response {
    // JSON-RPC notifications have no id. They should not receive a JSON-RPC response.
    if request.id.is_none() {
        return handle_notification(&request.method);
    }

    let id = request.id.unwrap();
    debug!(method = %request.method, id = ?id, "received mcp request");

    match request.method.as_str() {
        "initialize" => {
            let client_name = client_name_from_initialize(&request.params);
            let session_id = state.sessions.register(client_name.to_string());
            debug!(client_name, %session_id, "registered mcp client session");
            let mut response = json_response(success(
                id,
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {
                        "tools": {
                            "listChanged": true
                        }
                    },
                    "serverInfo": {
                        "name": "mcplease",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            ));
            if let Ok(header_value) = HeaderValue::from_str(&session_id) {
                response
                    .headers_mut()
                    .insert("mcp-session-id", header_value);
            }
            response
        }
        "tools/list" => {
            let (tools, catalog_generation) = {
                let router = state.router.read().await;
                (router.catalog().list_tools(), router.catalog_generation())
            };
            let disabled = disabled_names_from_storage(state.storage_path.clone()).await;
            let tools: Vec<_> = match disabled {
                Some(disabled) => tools
                    .into_iter()
                    .filter(|tool| !disabled.contains(&tool.name))
                    .collect(),
                None => tools,
            };
            json_response(success(
                id,
                json!({
                    "tools": tools,
                    "_meta": {
                        "catalogGeneration": catalog_generation
                    }
                }),
            ))
        }
        "tools/call" => {
            let name = request.params.get("name").and_then(Value::as_str);
            let arguments = request
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));

            let Some(name) = name else {
                warn!("tools/call missing params.name");
                return json_response(error(id, -32602, "tools/call requires params.name"));
            };

            if tool_disabled_in_storage(state.storage_path.clone(), name.to_string()).await {
                warn!(tool = %name, "disabled tool call rejected");
                return json_response(error(id, -32000, format!("tool disabled: {name}")));
            }

            let client_name = resolve_client_name(&headers, &state.sessions);
            let namespace = tool_namespace(name);
            debug!(tool = %name, client = %client_name, "routing tools/call");
            let started = Instant::now();
            let call_result = async {
                let target = {
                    let router = state.router.read().await;
                    // Resolve while holding the read lock, then drop it before awaiting upstream IO.
                    // Holding an async lock across network/process work would block reloads.
                    router.call_target(name)?
                };

                target
                    .upstream
                    .call_tool(&target.original_name, arguments)
                    .await
            }
            .await;
            match call_result {
                Ok(result) => {
                    record_tool_call(
                        &state.stats,
                        &client_name,
                        name,
                        &namespace,
                        started.elapsed(),
                        true,
                        None,
                    );
                    json_response(success(id, result))
                }
                Err(err) => {
                    warn!(tool = %name, error = %err, "tools/call failed");
                    record_tool_call(
                        &state.stats,
                        &client_name,
                        name,
                        &namespace,
                        started.elapsed(),
                        false,
                        Some(err.to_string()),
                    );
                    json_response(success(id, tool_error_result(err.to_string())))
                }
            }
        }
        other => {
            warn!(method = %other, "unknown mcp method");
            json_response(error(id, -32601, format!("method not found: {other}")))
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
    // rusqlite is synchronous. spawn_blocking keeps SQLite work off Tokio's async worker threads.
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
    // Policy checks happen on every tools/call, so failures are logged and treated as permissive.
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

    // try_send avoids backpressure from stats recording affecting user-facing tool latency.
    if let Err(error) = sender.try_send(event) {
        warn!(%error, "dropping tool call stats event");
    }
}
