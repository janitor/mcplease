use std::path::{Path, PathBuf};

use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Mutex;

use crate::{
    client_events::ClientEventHub,
    error::{McpleaseError, Result},
};

use super::manager::{ReloadReport, UpstreamManager};

pub const RELOAD_SOCKET_NAME: &str = "reload.sock";

pub fn reload_socket_path(config_path: &Path) -> PathBuf {
    config_path.with_file_name(RELOAD_SOCKET_NAME)
}

fn tool_change_socket_path(config_path: &Path) -> PathBuf {
    config_path.with_file_name("tools-changed.sock")
}

pub async fn serve(
    socket_path: PathBuf,
    manager: std::sync::Arc<Mutex<UpstreamManager>>,
) -> Result<()> {
    let listener = bind(&socket_path)?;

    loop {
        let (mut stream, _) = listener.accept().await.map_err(|source| {
            McpleaseError::InvalidConfig(format!("reload socket accept: {source}"))
        })?;
        let manager = manager.clone();

        tokio::spawn(async move {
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

/// Tells the clients about each connection from `announce_tool_change`. Apart
/// from the reload socket, so that it neither reloads nor waits for a reload.
pub async fn serve_tool_changes(config_path: &Path, events: ClientEventHub) -> Result<()> {
    let listener = bind(&tool_change_socket_path(config_path))?;
    loop {
        listener.accept().await.map_err(|source| {
            McpleaseError::InvalidConfig(format!("tool change socket accept: {source}"))
        })?;
        events.broadcast_tools_list_changed().await;
    }
}

/// Tells a running daemon that tools were disabled or enabled. Without a
/// daemon there is nobody to tell.
pub fn announce_tool_change(config_path: &Path) {
    let _ = std::os::unix::net::UnixStream::connect(tool_change_socket_path(config_path));
}

fn bind(socket_path: &Path) -> Result<tokio::net::UnixListener> {
    let _ = std::fs::remove_file(socket_path);
    tokio::net::UnixListener::bind(socket_path).map_err(|source| {
        McpleaseError::InvalidConfig(format!(
            "failed to bind socket {}: {source}",
            socket_path.display()
        ))
    })
}

#[derive(Debug, Deserialize)]
struct ReloadErrorResponse {
    error: Option<String>,
}
