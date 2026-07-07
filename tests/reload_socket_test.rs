use std::sync::Arc;

use mcplease::{
    client_events::ClientEventHub,
    config::{
        load_or_create_config, AppConfig, ServerConfig, StatsConfig, StorageConfig,
        ToolSurfaceConfig, ToolSurfaceMode,
    },
    config_path::resolve_data_path,
    reload::{
        manager::UpstreamManager,
        socket::{reload_socket_path, request_reload, serve},
    },
    router::ToolRouter,
};
use tokio::sync::{Mutex, RwLock};

fn empty_config() -> AppConfig {
    AppConfig {
        version: 1,
        server: ServerConfig {
            listen: "127.0.0.1:7331".parse().unwrap(),
        },
        storage: StorageConfig {
            path: resolve_data_path(
                "~/.config/mcplease/mcplease.db",
                &std::env::var("HOME").unwrap_or_else(|_| ".".to_string()),
            ),
        },
        stats: StatsConfig {
            enabled: true,
            path: resolve_data_path(
                "~/.config/mcplease/usage.db",
                &std::env::var("HOME").unwrap_or_else(|_| ".".to_string()),
            ),
        },
        tool_surface: ToolSurfaceConfig {
            mode: ToolSurfaceMode::Static,
        },
        upstreams: Default::default(),
    }
}

#[tokio::test]
async fn reload_client_returns_report_json() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.yaml");
    load_or_create_config(&config_path).unwrap();

    let router = Arc::new(RwLock::new(ToolRouter::new(
        Default::default(),
        Default::default(),
    )));
    let manager = Arc::new(Mutex::new(UpstreamManager::new(
        router,
        config_path.clone(),
        empty_config(),
        ClientEventHub::new(),
        None,
    )));

    let socket_path = reload_socket_path(&config_path);
    let server = tokio::spawn(serve(socket_path.clone(), manager));

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let report = request_reload(&socket_path).await.unwrap();

    assert!(report.stopped.is_empty());
    assert!(report.started.is_empty());
    server.abort();
    let _ = std::fs::remove_file(socket_path);
}
