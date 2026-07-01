use axum::{extract::State, routing::post, Json, Router};
use serde_json::{json, Value};
use tower_http::cors::CorsLayer;
use tracing::{debug, warn};

use crate::{
    mcp::{error, success, JsonRpcId, JsonRpcRequest, JsonRpcResponse, PROTOCOL_VERSION},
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
) -> Json<JsonRpcResponse> {
    let id = request.id.unwrap_or(JsonRpcId::Number(0));
    debug!(method = %request.method, id = ?id, "received mcp request");

    match request.method.as_str() {
        "initialize" => Json(success(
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
        "tools/list" => Json(success(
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
                return Json(error(id, -32602, "tools/call requires params.name"));
            };

            debug!(tool = %name, "routing tools/call");
            match state.router.call(name, arguments).await {
                Ok(result) => Json(success(id, result)),
                Err(err) => {
                    warn!(tool = %name, error = %err, "tools/call failed");
                    Json(error(id, -32000, err.to_string()))
                }
            }
        }
        other => {
            warn!(method = %other, "unknown mcp method");
            Json(error(id, -32601, format!("method not found: {other}")))
        }
    }
}
