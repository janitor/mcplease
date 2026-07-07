use std::{collections::BTreeMap, process::Stdio, time::Duration};

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::Mutex,
    time::timeout,
};
use tracing::debug;

use crate::{
    error::{McpleaseError, Result},
    mcp::{JsonRpcId, JsonRpcResponse, Tool, ToolsListResult, PROTOCOL_VERSION},
    upstream::UpstreamTransport,
};

const STDIO_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);
const STDIO_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const STDIO_INIT_RETRY_DELAY: Duration = Duration::from_millis(100);
const STDIO_INIT_MAX_ATTEMPTS: usize = 5;

#[derive(Clone, Copy, Debug)]
pub struct StdioUpstreamTimeouts {
    pub request: Duration,
    pub shutdown: Duration,
    pub init_retry_delay: Duration,
}

impl Default for StdioUpstreamTimeouts {
    fn default() -> Self {
        Self {
            request: STDIO_REQUEST_TIMEOUT,
            shutdown: STDIO_SHUTDOWN_TIMEOUT,
            init_retry_delay: STDIO_INIT_RETRY_DELAY,
        }
    }
}

pub struct StdioUpstream {
    namespace: String,
    command: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    timeouts: StdioUpstreamTimeouts,
    // Only one request can be in flight because stdin/stdout are a single ordered stream.
    session: Mutex<Option<StdioSession>>,
}

struct StdioSession {
    // Keeping Child in the struct keeps the process alive for as long as the session exists.
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl StdioUpstream {
    pub fn new(
        namespace: impl Into<String>,
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    ) -> Self {
        Self::new_with_timeouts(
            namespace,
            command,
            args,
            env,
            StdioUpstreamTimeouts::default(),
        )
    }

    pub fn new_with_timeouts(
        namespace: impl Into<String>,
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
        timeouts: StdioUpstreamTimeouts,
    ) -> Self {
        Self {
            namespace: namespace.into(),
            command,
            args,
            env,
            timeouts,
            session: Mutex::new(None),
        }
    }

    fn ensure_session<'a>(
        &'a self,
        session: &'a mut Option<StdioSession>,
    ) -> Result<&'a mut StdioSession> {
        if session.is_none() {
            debug!(
                namespace = %self.namespace,
                command = %self.command,
                "spawning stdio upstream"
            );

            let mut command = Command::new(&self.command);
            command
                .args(&self.args)
                .envs(&self.env)
                // MCP stdio speaks newline-delimited JSON-RPC over the child process pipes.
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true);

            let mut child = command
                .spawn()
                .map_err(|source| McpleaseError::UpstreamStdio {
                    namespace: self.namespace.clone(),
                    message: format!("failed to spawn process: {source}"),
                })?;

            let stdin = child
                .stdin
                .take()
                .ok_or_else(|| McpleaseError::UpstreamStdio {
                    namespace: self.namespace.clone(),
                    message: "child process has no stdin".to_string(),
                })?;
            let stdout = child
                .stdout
                .take()
                .ok_or_else(|| McpleaseError::UpstreamStdio {
                    namespace: self.namespace.clone(),
                    message: "child process has no stdout".to_string(),
                })?;

            *session = Some(StdioSession {
                _child: child,
                stdin,
                stdout: BufReader::new(stdout),
                next_id: 1,
            });
        }

        session
            .as_mut()
            .ok_or_else(|| McpleaseError::UpstreamStdio {
                namespace: self.namespace.clone(),
                message: "stdio session is not started".to_string(),
            })
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value> {
        let mut guard = self.session.lock().await;
        let namespace = self.namespace.clone();
        let session = self.ensure_session(&mut guard)?;
        let request_id = session.next_id;
        session.next_id += 1;

        // Every request gets a unique id so responses can be matched even if notifications appear.
        let body = json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "method": method,
            "params": params,
        });
        write_json_line(&namespace, &mut session.stdin, &body).await?;
        let rpc = read_response(
            &namespace,
            &mut session.stdout,
            request_id,
            self.timeouts.request,
        )
        .await?;

        if let Some(error) = rpc.error {
            return Err(McpleaseError::UpstreamJsonRpc {
                namespace,
                message: error.message,
            });
        }

        Ok(rpc.result.unwrap_or(Value::Null))
    }

    async fn notify(&self, method: &str) -> Result<()> {
        let mut guard = self.session.lock().await;
        let namespace = self.namespace.clone();
        let session = self.ensure_session(&mut guard)?;
        let body = json!({
            "jsonrpc": "2.0",
            "method": method,
        });
        write_json_line(&namespace, &mut session.stdin, &body).await
    }

    async fn complete_handshake(&self) -> Result<()> {
        let mut guard = self.session.lock().await;
        let namespace = self.namespace.clone();
        let session = self.ensure_session(&mut guard)?;
        let request_id = session.next_id;
        session.next_id += 1;

        let body = json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "method": "initialize",
            "params": {
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {
                    "name": "mcplease",
                    "version": env!("CARGO_PKG_VERSION")
                }
            },
        });
        write_json_line(&namespace, &mut session.stdin, &body).await?;
        let rpc = read_response(
            &namespace,
            &mut session.stdout,
            request_id,
            self.timeouts.request,
        )
        .await?;

        if let Some(error) = rpc.error {
            return Err(McpleaseError::UpstreamJsonRpc {
                namespace,
                message: error.message,
            });
        }

        let notification = json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized",
        });
        write_json_line(&namespace, &mut session.stdin, &notification).await?;
        // A few stdio servers need a moment after the notification before tools/list succeeds.
        tokio::time::sleep(self.timeouts.init_retry_delay).await;
        Ok(())
    }

    async fn request_tools_list(&self) -> Result<Vec<Tool>> {
        let value = self.request("tools/list", json!({})).await?;
        let result: ToolsListResult = serde_json::from_value(value).map_err(|error| {
            McpleaseError::InvalidConfig(format!(
                "invalid tools/list response from {}: {error}",
                self.namespace
            ))
        })?;
        Ok(result.tools)
    }

    async fn restart_session(&self) -> Result<()> {
        self.shutdown().await?;
        self.complete_handshake().await
    }
}

async fn write_json_line(namespace: &str, stdin: &mut ChildStdin, value: &Value) -> Result<()> {
    // Stdio MCP frames each JSON-RPC message as one JSON value followed by '\n'.
    stdin
        .write_all(value.to_string().as_bytes())
        .await
        .map_err(|source| McpleaseError::UpstreamStdio {
            namespace: namespace.to_string(),
            message: format!("failed to write to stdin: {source}"),
        })?;
    stdin
        .write_all(b"\n")
        .await
        .map_err(|source| McpleaseError::UpstreamStdio {
            namespace: namespace.to_string(),
            message: format!("failed to write newline: {source}"),
        })?;
    stdin
        .flush()
        .await
        .map_err(|source| McpleaseError::UpstreamStdio {
            namespace: namespace.to_string(),
            message: format!("failed to flush stdin: {source}"),
        })
}

async fn read_response(
    namespace: &str,
    stdout: &mut BufReader<ChildStdout>,
    expected_id: u64,
    request_timeout: Duration,
) -> Result<JsonRpcResponse> {
    let mut line = String::new();

    loop {
        line.clear();
        let bytes = match timeout(request_timeout, stdout.read_line(&mut line)).await {
            Ok(Ok(bytes)) => bytes,
            Ok(Err(source)) => {
                return Err(McpleaseError::UpstreamStdio {
                    namespace: namespace.to_string(),
                    message: format!("failed to read stdout: {source}"),
                });
            }
            Err(_) => {
                return Err(McpleaseError::UpstreamStdio {
                    namespace: namespace.to_string(),
                    message: format!(
                        "stdio request timed out waiting for response id {expected_id} after {}ms",
                        request_timeout.as_millis()
                    ),
                });
            }
        };

        if bytes == 0 {
            return Err(McpleaseError::UpstreamStdio {
                namespace: namespace.to_string(),
                message: "stdio process closed stdout".to_string(),
            });
        }

        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let value: Value =
            serde_json::from_str(trimmed).map_err(|error| McpleaseError::UpstreamStdio {
                namespace: namespace.to_string(),
                message: format!("invalid JSON from stdout: {error}"),
            })?;

        if value.get("id").is_none() {
            // Upstreams may emit notifications/log messages while we are waiting for a response.
            debug!(namespace, message = %trimmed, "ignoring stdio notification");
            continue;
        }

        let rpc: JsonRpcResponse =
            serde_json::from_value(value).map_err(|error| McpleaseError::UpstreamStdio {
                namespace: namespace.to_string(),
                message: format!("invalid JSON-RPC response: {error}"),
            })?;

        if id_matches(&rpc.id, expected_id) {
            return Ok(rpc);
        }

        debug!(
            namespace,
            expected_id,
            actual_id = ?rpc.id,
            "ignoring stdio response with unexpected id"
        );
    }
}

fn id_matches(id: &JsonRpcId, expected: u64) -> bool {
    // JSON-RPC ids can be numbers or strings; tolerate either representation from upstreams.
    match id {
        JsonRpcId::Number(value) => *value == expected as i64,
        JsonRpcId::String(value) => value == &expected.to_string(),
    }
}

#[async_trait]
impl UpstreamTransport for StdioUpstream {
    async fn initialize(&self) -> Result<()> {
        self.complete_handshake().await
    }

    async fn list_tools(&self) -> Result<Vec<Tool>> {
        for attempt in 0..STDIO_INIT_MAX_ATTEMPTS {
            match self.request_tools_list().await {
                Ok(tools) => return Ok(tools),
                Err(McpleaseError::UpstreamJsonRpc { namespace, message })
                    if message.contains("Session not initialized") =>
                {
                    // Some servers accept initialize but are not ready until the notification lands.
                    if attempt + 1 == STDIO_INIT_MAX_ATTEMPTS {
                        return Err(McpleaseError::UpstreamJsonRpc { namespace, message });
                    }
                    debug!(
                        namespace = %namespace,
                        attempt = attempt + 1,
                        "stdio upstream session not ready, resending initialized notification"
                    );
                    self.notify("notifications/initialized").await?;
                    tokio::time::sleep(self.timeouts.init_retry_delay).await;
                }
                Err(error) => return Err(error),
            }
        }

        unreachable!("list_tools retry loop exits via return")
    }

    async fn call_tool(&self, original_name: &str, arguments: Value) -> Result<Value> {
        let first_attempt = self
            .request(
                "tools/call",
                json!({
                    "name": original_name,
                    "arguments": arguments.clone()
                }),
            )
            .await;

        if let Err(McpleaseError::UpstreamJsonRpc { namespace, message }) = &first_attempt {
            if message.contains("Session not found") {
                // If the child forgot its session state, recreate the handshake and retry once.
                debug!(
                    namespace = %namespace,
                    "stdio upstream session disappeared, restarting and retrying tool call"
                );
                self.restart_session().await?;
                return self
                    .request(
                        "tools/call",
                        json!({
                            "name": original_name,
                            "arguments": arguments
                        }),
                    )
                    .await;
            }
        }

        first_attempt
    }

    async fn shutdown(&self) -> Result<()> {
        let mut guard = self.session.lock().await;
        let Some(mut session) = guard.take() else {
            return Ok(());
        };

        let namespace = self.namespace.clone();
        drop(session.stdin);
        // Closing stdin is the polite shutdown signal for most stdio MCP servers.
        debug!(namespace = %namespace, "closed stdio upstream stdin");

        match timeout(self.timeouts.shutdown, session._child.wait()).await {
            Ok(Ok(status)) => {
                debug!(namespace = %namespace, ?status, "stdio upstream exited");
                Ok(())
            }
            Ok(Err(source)) => Err(McpleaseError::UpstreamStdio {
                namespace,
                message: format!("failed waiting for process exit: {source}"),
            }),
            Err(_) => {
                debug!(namespace = %namespace, "stdio upstream shutdown timed out, killing");
                session
                    ._child
                    .kill()
                    .await
                    .map_err(|source| McpleaseError::UpstreamStdio {
                        namespace: namespace.clone(),
                        message: format!("failed to kill process: {source}"),
                    })?;
                let _ = session._child.wait().await;
                Ok(())
            }
        }
    }
}
