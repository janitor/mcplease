use std::{collections::BTreeMap, sync::Arc};

use async_trait::async_trait;
use reqwest::header::{
    HeaderMap, HeaderName, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE, WWW_AUTHENTICATE,
};
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tokio::time::{timeout, Duration};
use tracing::{debug, warn};
use url::Url;

use crate::{
    error::{McpleaseError, Result},
    logging::redact_url,
    mcp::{JsonRpcId, JsonRpcResponse, Tool, ToolsListResult, PROTOCOL_VERSION},
    oauth::{parse_resource_metadata_url, BearerTokenProvider},
    upstream::UpstreamTransport,
};

const HTTP_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(1);
const HTTP_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug)]
pub struct HttpUpstreamTimeouts {
    pub request: Duration,
    pub shutdown: Duration,
}

impl Default for HttpUpstreamTimeouts {
    fn default() -> Self {
        Self {
            request: HTTP_REQUEST_TIMEOUT,
            shutdown: HTTP_SHUTDOWN_TIMEOUT,
        }
    }
}

struct HttpSession {
    // MCP HTTP servers can assign a session id during initialize. Later requests must echo it.
    session_id: Option<HeaderValue>,
    next_request_id: u64,
}

pub struct HttpUpstream {
    namespace: String,
    url: Url,
    headers: HeaderMap,
    client: reqwest::Client,
    // One shared upstream session cannot safely serve multiple in-flight MCP requests.
    session: Mutex<HttpSession>,
    bearer_token_provider: Option<Arc<dyn BearerTokenProvider>>,
    timeouts: HttpUpstreamTimeouts,
}

impl HttpUpstream {
    pub fn new(namespace: impl Into<String>, url: Url, headers: BTreeMap<String, String>) -> Self {
        Self::new_inner(
            namespace,
            url,
            headers,
            None,
            HttpUpstreamTimeouts::default(),
        )
    }

    pub fn new_with_bearer_token_provider(
        namespace: impl Into<String>,
        url: Url,
        headers: BTreeMap<String, String>,
        bearer_token_provider: impl BearerTokenProvider + 'static,
    ) -> Self {
        Self::new_inner(
            namespace,
            url,
            headers,
            Some(Arc::new(bearer_token_provider)),
            HttpUpstreamTimeouts::default(),
        )
    }

    pub fn new_with_timeouts(
        namespace: impl Into<String>,
        url: Url,
        headers: BTreeMap<String, String>,
        timeouts: HttpUpstreamTimeouts,
    ) -> Self {
        Self::new_inner(namespace, url, headers, None, timeouts)
    }

    pub fn new_with_bearer_token_provider_and_timeouts(
        namespace: impl Into<String>,
        url: Url,
        headers: BTreeMap<String, String>,
        bearer_token_provider: impl BearerTokenProvider + 'static,
        timeouts: HttpUpstreamTimeouts,
    ) -> Self {
        Self::new_inner(
            namespace,
            url,
            headers,
            Some(Arc::new(bearer_token_provider)),
            timeouts,
        )
    }

    fn new_inner(
        namespace: impl Into<String>,
        url: Url,
        headers: BTreeMap<String, String>,
        bearer_token_provider: Option<Arc<dyn BearerTokenProvider>>,
        timeouts: HttpUpstreamTimeouts,
    ) -> Self {
        let mut header_map = HeaderMap::new();
        for (name, value) in headers {
            // Invalid configured headers are ignored here rather than panicking during startup.
            if let (Ok(name), Ok(value)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(&value),
            ) {
                header_map.insert(name, value);
            }
        }

        Self {
            namespace: namespace.into(),
            url,
            headers: header_map,
            client: reqwest::Client::new(),
            session: Mutex::new(HttpSession {
                session_id: None,
                next_request_id: 0,
            }),
            bearer_token_provider,
            timeouts,
        }
    }

    async fn request_headers(&self) -> Result<HeaderMap> {
        let mut headers = self.headers.clone();
        if let Some(provider) = self.bearer_token_provider.clone() {
            let namespace = self.namespace.clone();
            let resource_uri = self.url.to_string();
            // Token storage uses rusqlite, so fetch it on the blocking pool before building the request.
            let token = tokio::task::spawn_blocking(move || {
                provider.bearer_token(&namespace, &resource_uri)
            })
            .await
            .map_err(|source| {
                McpleaseError::InvalidConfig(format!("OAuth token task failed: {source}"))
            })??;

            if let Some(token) = token {
                let value = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|error| {
                    McpleaseError::InvalidConfig(format!(
                        "invalid OAuth access token for {}: {error}",
                        self.namespace
                    ))
                })?;
                headers.insert(AUTHORIZATION, value);
            }
        }
        Ok(headers)
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value> {
        let mut session = self.session.lock().await;
        self.request_locked(&mut session, method, params, true).await
    }

    async fn request_locked(
        &self,
        session: &mut HttpSession,
        method: &str,
        params: Value,
        allow_recovery: bool,
    ) -> Result<Value> {
        session.next_request_id += 1;
        let request_id = session.next_request_id;
        let sent_session_id = session.session_id.clone();

        let header_names: Vec<_> = self
            .headers
            .keys()
            .map(|name| name.as_str().to_string())
            .collect();
        debug!(
            namespace = %self.namespace,
            method,
            url = %redact_url(&self.url),
            header_names = ?header_names,
            "sending upstream request"
        );
        let body = json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "method": method,
            "params": params.clone()
        });

        let mut request = self
            .client
            .post(self.url.clone())
            .headers(self.request_headers().await?)
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json, text/event-stream")
            .header("MCP-Protocol-Version", PROTOCOL_VERSION)
            .json(&body);

        if let Some(session_id) = sent_session_id.clone() {
            request = request.header("Mcp-Session-Id", session_id);
        }

        let response = send_with_timeout(&self.namespace, request, self.timeouts.request).await?;

        // Store the latest session id returned by the server for subsequent requests.
        if let Some(session_id) = response.headers().get("mcp-session-id").cloned() {
            session.session_id = Some(session_id);
        }

        let status = response.status();
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_string();
        debug!(
            namespace = %self.namespace,
            method,
            %status,
            content_type,
            "received upstream response"
        );

        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(McpleaseError::UpstreamAuthRequired {
                namespace: self.namespace.clone(),
                metadata: oauth_resource_metadata(response.headers())
                    .map(|metadata_url| format!("; metadata: {metadata_url}"))
                    .unwrap_or_default(),
            });
        }

        // Streamable HTTP sessions live in upstream memory; after a restart the old id 404s.
        if status == reqwest::StatusCode::NOT_FOUND
            && sent_session_id.is_some()
            && allow_recovery
            && method != "initialize"
        {
            debug!(
                namespace = %self.namespace,
                method,
                "stale http session, re-initializing"
            );
            session.session_id = None;
            let _ = response.bytes().await;
            Box::pin(self.handshake_locked(session)).await?;
            return Box::pin(self.request_locked(session, method, params, false)).await;
        }

        let response =
            response
                .error_for_status()
                .map_err(|source| McpleaseError::UpstreamHttp {
                    namespace: self.namespace.clone(),
                    source,
                })?;

        let text = response
            .text()
            .await
            .map_err(|source| McpleaseError::UpstreamHttp {
                namespace: self.namespace.clone(),
                source,
            })?;
        let rpc = parse_json_rpc_response(&text, &content_type, request_id)?;

        if let Some(error) = rpc.error {
            return Err(McpleaseError::UpstreamJsonRpc {
                namespace: self.namespace.clone(),
                message: error.message,
            });
        }

        Ok(rpc.result.unwrap_or(Value::Null))
    }

    async fn notify_locked(&self, session: &mut HttpSession, method: &str) -> Result<()> {
        let session_id = session.session_id.clone();

        let header_names: Vec<_> = self
            .headers
            .keys()
            .map(|name| name.as_str().to_string())
            .collect();
        debug!(
            namespace = %self.namespace,
            method,
            url = %redact_url(&self.url),
            header_names = ?header_names,
            "sending upstream notification"
        );
        let body = json!({
            "jsonrpc": "2.0",
            "method": method,
        });

        let mut request = self
            .client
            .post(self.url.clone())
            .headers(self.request_headers().await?)
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json, text/event-stream")
            .header("MCP-Protocol-Version", PROTOCOL_VERSION)
            .json(&body);

        if let Some(session_id) = session_id {
            request = request.header("Mcp-Session-Id", session_id);
        }

        let response = send_with_timeout(&self.namespace, request, self.timeouts.request).await?;

        if let Some(session_id) = response.headers().get("mcp-session-id").cloned() {
            session.session_id = Some(session_id);
        }

        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(McpleaseError::UpstreamAuthRequired {
                namespace: self.namespace.clone(),
                metadata: oauth_resource_metadata(response.headers())
                    .map(|metadata_url| format!("; metadata: {metadata_url}"))
                    .unwrap_or_default(),
            });
        }
        if status.is_success() || status == reqwest::StatusCode::ACCEPTED {
            return Ok(());
        }

        warn!(
            namespace = %self.namespace,
            method,
            %status,
            "upstream notification returned unexpected status"
        );
        Ok(())
    }

    async fn handshake_locked(&self, session: &mut HttpSession) -> Result<()> {
        Box::pin(self.request_locked(
            session,
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {
                    "name": "mcplease",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }),
            false,
        ))
        .await?;
        self.notify_locked(session, "notifications/initialized").await
    }
}

async fn send_with_timeout(
    namespace: &str,
    request: reqwest::RequestBuilder,
    request_timeout: Duration,
) -> Result<reqwest::Response> {
    match timeout(request_timeout, request.send()).await {
        Ok(Ok(response)) => Ok(response),
        Ok(Err(source)) => Err(McpleaseError::UpstreamHttp {
            namespace: namespace.to_string(),
            source,
        }),
        Err(_) => Err(McpleaseError::InvalidConfig(format!(
            "http request to upstream {namespace} timed out after {}ms",
            request_timeout.as_millis()
        ))),
    }
}

fn parse_json_rpc_response(
    body: &str,
    content_type: &str,
    expected_id: u64,
) -> Result<JsonRpcResponse> {
    if content_type.starts_with("text/event-stream") {
        return parse_sse_response(body, expected_id);
    }

    match serde_json::from_str(body) {
        Ok(response) => validate_response_id(response, expected_id),
        Err(error) => {
            // Some servers omit the SSE content-type, so try the SSE parser before failing.
            parse_sse_response(body, expected_id).map_err(|_| {
                McpleaseError::InvalidConfig(format!("invalid JSON-RPC response: {error}"))
            })
        }
    }
}

fn parse_sse_response(body: &str, expected_id: u64) -> Result<JsonRpcResponse> {
    let mut data_lines = Vec::new();
    let mut matched = None;
    let mut saw_response = false;

    for line in body.lines().chain(std::iter::once("")) {
        if line.is_empty() {
            if data_lines.is_empty() {
                continue;
            }
            let payload = data_lines.join("\n");
            data_lines.clear();
            let Ok(response) = serde_json::from_str::<JsonRpcResponse>(&payload) else {
                continue;
            };
            if response.result.is_none() && response.error.is_none() {
                continue;
            }
            saw_response = true;
            if json_rpc_ids_match(expected_id, &response.id) {
                matched = Some(response);
                break;
            }
            continue;
        }

        if let Some(data) = line.trim_start().strip_prefix("data:") {
            data_lines.push(data.trim_start().to_string());
        }
    }

    if let Some(response) = matched {
        return Ok(response);
    }

    if saw_response {
        return Err(McpleaseError::InvalidConfig(format!(
            "SSE response did not contain JSON-RPC response for id {expected_id}"
        )));
    }

    Err(McpleaseError::InvalidConfig(
        "SSE response did not contain JSON-RPC responses".to_string(),
    ))
}

fn validate_response_id(response: JsonRpcResponse, expected_id: u64) -> Result<JsonRpcResponse> {
    if json_rpc_ids_match(expected_id, &response.id) {
        return Ok(response);
    }

    Err(McpleaseError::InvalidConfig(format!(
        "JSON-RPC response id {:?} did not match request id {expected_id}",
        response.id
    )))
}

fn json_rpc_ids_match(expected: u64, actual: &JsonRpcId) -> bool {
    match actual {
        JsonRpcId::Number(value) => *value == expected as i64,
        JsonRpcId::String(value) => value.parse::<u64>().ok() == Some(expected),
    }
}

#[async_trait]
impl UpstreamTransport for HttpUpstream {
    async fn initialize(&self) -> Result<()> {
        let mut session = self.session.lock().await;
        self.handshake_locked(&mut session).await
    }

    async fn list_tools(&self) -> Result<Vec<Tool>> {
        let value = self.request("tools/list", json!({})).await?;
        let result: ToolsListResult = serde_json::from_value(value).map_err(|error| {
            McpleaseError::InvalidConfig(format!(
                "invalid tools/list response from {}: {error}",
                self.namespace
            ))
        })?;
        Ok(result.tools)
    }

    async fn call_tool(&self, original_name: &str, arguments: Value) -> Result<Value> {
        self.request(
            "tools/call",
            json!({
                "name": original_name,
                "arguments": arguments
            }),
        )
        .await
    }

    async fn shutdown(&self) -> Result<()> {
        let mut session = self.session.lock().await;
        let Some(session_id) = session.session_id.take() else {
            return Ok(());
        };

        // The HTTP transport uses DELETE to ask the upstream to release this session.
        debug!(namespace = %self.namespace, "terminating http upstream session");
        let request = self
            .client
            .delete(self.url.clone())
            .headers(self.request_headers().await?)
            .header("Mcp-Session-Id", session_id)
            .header("MCP-Protocol-Version", PROTOCOL_VERSION);

        let response = match timeout(self.timeouts.shutdown, request.send()).await {
            Ok(Ok(response)) => response,
            Ok(Err(source)) => {
                return Err(McpleaseError::UpstreamHttp {
                    namespace: self.namespace.clone(),
                    source,
                });
            }
            Err(_) => {
                warn!(
                    namespace = %self.namespace,
                    timeout_ms = self.timeouts.shutdown.as_millis(),
                    "http upstream session delete timed out"
                );
                return Ok(());
            }
        };

        let status = response.status();
        if status.is_success() || status == reqwest::StatusCode::METHOD_NOT_ALLOWED {
            Ok(())
        } else {
            warn!(
                namespace = %self.namespace,
                %status,
                "http upstream session delete returned unexpected status"
            );
            Ok(())
        }
    }
}

fn oauth_resource_metadata(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(WWW_AUTHENTICATE)?.to_str().ok()?;
    parse_resource_metadata_url(value)
}
