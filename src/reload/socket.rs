use std::{
    io::Write,
    path::{Path, PathBuf},
};

use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Mutex;

use crate::error::{McpleaseError, Result};

use super::manager::{ReloadReport, UpstreamManager};

pub const RELOAD_SOCKET_NAME: &str = "reload.sock";

/// The request that only announces a tool change; an empty one is a reload.
const TOOLS_CHANGED: &str = "tools-changed";

pub fn reload_socket_path(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .map(|dir| dir.join(RELOAD_SOCKET_NAME))
        .unwrap_or_else(|| PathBuf::from(RELOAD_SOCKET_NAME))
}

pub async fn serve(
    socket_path: PathBuf,
    manager: std::sync::Arc<Mutex<UpstreamManager>>,
) -> Result<()> {
    let _ = std::fs::remove_file(&socket_path);
    let listener = tokio::net::UnixListener::bind(&socket_path).map_err(|source| {
        McpleaseError::InvalidConfig(format!(
            "failed to bind reload socket {}: {source}",
            socket_path.display()
        ))
    })?;

    loop {
        let (mut stream, _) = listener.accept().await.map_err(|source| {
            McpleaseError::InvalidConfig(format!("reload socket accept: {source}"))
        })?;
        let manager = manager.clone();

        tokio::spawn(async move {
            let mut request = String::new();
            if stream.read_to_string(&mut request).await.is_err() {
                return;
            }
            if request == TOOLS_CHANGED {
                manager.lock().await.announce_tool_change().await;
                return;
            }
            let response = {
                let mut manager = manager.lock().await;
                match manager.apply_reload().await {
                    Ok(report) => serde_json::to_string(&report).unwrap_or_else(|_| "{}".into()),
                    Err(error) => serde_json::json!({ "error": error.to_string() }).to_string(),
                }
            };

            let _ = stream.write_all(response.as_bytes()).await;
        });
    }
}

pub async fn request_reload(socket_path: &Path) -> Result<ReloadReport> {
    let mut stream = tokio::net::UnixStream::connect(socket_path)
        .await
        .map_err(|_| {
            McpleaseError::InvalidConfig(
                "mcplease daemon is not running or reload socket is unavailable".into(),
            )
        })?;

    stream
        .shutdown()
        .await
        .map_err(|source| McpleaseError::InvalidConfig(format!("reload socket write: {source}")))?;
    let mut body = String::new();
    stream
        .read_to_string(&mut body)
        .await
        .map_err(|source| McpleaseError::InvalidConfig(format!("reload socket read: {source}")))?;

    if let Ok(error) = serde_json::from_str::<ReloadErrorResponse>(&body) {
        if let Some(message) = error.error {
            return Err(McpleaseError::InvalidConfig(message));
        }
    }

    serde_json::from_str(&body).map_err(|source| {
        McpleaseError::InvalidConfig(format!("invalid reload response: {source}; body={body}"))
    })
}

/// Tells a running daemon that tools were disabled or enabled, so it notifies
/// its clients. Without a daemon there is nobody to tell.
pub fn announce_tool_change(socket_path: &Path) {
    if let Ok(mut stream) = std::os::unix::net::UnixStream::connect(socket_path) {
        let _ = stream.write_all(TOOLS_CHANGED.as_bytes());
    }
}

#[derive(Debug, Deserialize)]
struct ReloadErrorResponse {
    error: Option<String>,
}
