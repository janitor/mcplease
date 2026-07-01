use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use serde_json::{json, Value};
use tower_http::cors::CorsLayer;
use tracing::{debug, warn};

use crate::{
    mcp::{error, success, JsonRpcRequest, JsonRpcResponse, PROTOCOL_VERSION},
    router::ToolRouter,
};

#[derive(Clone)]
struct AppState {
    router: ToolRouter,
}

pub fn app(router: ToolRouter) -> Router {
    Router::new()
        .route("/", post(handle_mcp))
        .route("/mcp", post(handle_mcp))
        .with_state(AppState { router })
        .layer(CorsLayer::permissive())
}

async fn handle_mcp(
    State(state): State<AppState>,
    Json(request): Json<JsonRpcRequest>,
) -> Response {
    if request.id.is_none() {
        return handle_notification(&request.method);
    }

    let id = request.id.unwrap();
    debug!(method = %request.method, id = ?id, "received mcp request");

    match request.method.as_str() {
        "initialize" => json_response(success(
            id,
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {
                    "tools": {}
                },
                "serverInfo": {
                    "name": "mcplease",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }),
        )),
        "tools/list" => json_response(success(
            id,
            json!({
                "tools": state.router.catalog().list_tools()
            }),
        )),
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

            debug!(tool = %name, "routing tools/call");
            match state.router.call(name, arguments).await {
                Ok(result) => json_response(success(id, result)),
                Err(err) => {
                    warn!(tool = %name, error = %err, "tools/call failed");
                    json_response(error(id, -32000, err.to_string()))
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
