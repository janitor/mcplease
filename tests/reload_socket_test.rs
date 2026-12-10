use std::sync::Arc;

use mcplease::{
    client_events::ClientEventHub,
    config::{load_or_create_config, AppConfig, ServerConfig, StatsConfig, StorageConfig},
    config_path::resolve_data_path,
    reload::{
        manager::UpstreamManager,
        socket::{announce_tool_change, reload_socket_path, request_reload, serve},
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

#[tokio::test]
async fn a_tool_change_is_announced_without_a_reload() {
    let temp = tempfile::tempdir().unwrap();
    // No config file: a reload would fail, and would announce nothing.
    let config_path = temp.path().join("config.yaml");
    let events = ClientEventHub::new();
    let mut client = events.subscribe("client".to_string()).await;
    let manager = Arc::new(Mutex::new(UpstreamManager::new(
        Arc::new(RwLock::new(ToolRouter::new(
            Default::default(),
            Default::default(),
        ))),
        config_path.clone(),
        empty_config(),
        events,
        None,
    )));
    let socket_path = reload_socket_path(&config_path);
    announce_tool_change(&socket_path); // nobody listens yet, and that is fine
    let server = tokio::spawn(serve(socket_path.clone(), manager));
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    announce_tool_change(&socket_path);

    let event = tokio::time::timeout(std::time::Duration::from_secs(2), client.recv()).await;
    assert!(event
        .unwrap()
        .unwrap()
        .contains("notifications/tools/list_changed"));
    server.abort();
}
