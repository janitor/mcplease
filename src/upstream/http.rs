use std::collections::BTreeMap;

use async_trait::async_trait;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, CONTENT_TYPE};
use serde_json::{json, Value};
use tracing::debug;
use url::Url;

use crate::{
    error::{McpleaseError, Result},
    mcp::{JsonRpcResponse, Tool, ToolsListResult, PROTOCOL_VERSION},
    upstream::UpstreamTransport,
};

pub struct HttpUpstream {
    namespace: String,
    url: Url,
    headers: HeaderMap,
    client: reqwest::Client,
}

impl HttpUpstream {
    pub fn new(namespace: impl Into<String>, url: Url, headers: BTreeMap<String, String>) -> Self {
        let mut header_map = HeaderMap::new();
        for (name, value) in headers {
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
        }
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value> {
        let header_names: Vec<_> = self
            .headers
            .keys()
            .map(|name| name.as_str().to_string())
            .collect();
        debug!(
            namespace = %self.namespace,
            method,
            url = %self.url,
            header_names = ?header_names,
            "sending upstream request"
        );
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params
        });

        let response = self
            .client
            .post(self.url.clone())
            .headers(self.headers.clone())
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json, text/event-stream")
            .header("MCP-Protocol-Version", PROTOCOL_VERSION)
            .json(&body)
            .send()
            .await
            .map_err(|source| McpleaseError::UpstreamHttp {
                namespace: self.namespace.clone(),
                source,
            })?;

        let status = response.status();
        debug!(
            namespace = %self.namespace,
            method,
            %status,
            "received upstream response"
        );

        let response =
            response
                .error_for_status()
                .map_err(|source| McpleaseError::UpstreamHttp {
                    namespace: self.namespace.clone(),
                    source,
                })?;

        let rpc: JsonRpcResponse =
            response
                .json()
                .await
                .map_err(|source| McpleaseError::UpstreamHttp {
                    namespace: self.namespace.clone(),
                    source,
                })?;

        if let Some(error) = rpc.error {
            return Err(McpleaseError::UpstreamJsonRpc {
                namespace: self.namespace.clone(),
                message: error.message,
            });
        }

        Ok(rpc.result.unwrap_or(Value::Null))
    }
}

#[async_trait]
impl UpstreamTransport for HttpUpstream {
    async fn initialize(&self) -> Result<()> {
        self.request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {
                    "name": "mcplease",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }),
        )
        .await?;
        Ok(())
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
}
