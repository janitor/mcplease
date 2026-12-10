use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use async_trait::async_trait;
use mcplease::{
    catalog::ToolCatalog,
    client_events::ClientEventHub,
    config::{load_config, set_upstream_enabled},
    error::Result,
    mcp::Tool,
    reload::manager::UpstreamManager,
    router::ToolRouter,
    tool_search::{SqliteFtsToolSearchIndex, ToolSearchIndex},
    upstream::{BoxedUpstream, UpstreamTransport},
};
use serde_json::{json, Value};
use tokio::sync::{oneshot, Mutex, RwLock};

struct ShutdownCountingUpstream {
    shutdown_calls: Arc<AtomicUsize>,
}

#[async_trait]
impl UpstreamTransport for ShutdownCountingUpstream {
    async fn initialize(&self) -> Result<()> {
        Ok(())
    }

    async fn list_tools(&self) -> Result<Vec<Tool>> {
        Ok(vec![Tool::new("search")])
    }

    async fn call_tool(&self, _original_name: &str, _arguments: Value) -> Result<Value> {
        Ok(json!({}))
    }

    async fn shutdown(&self) -> Result<()> {
        self.shutdown_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

struct DelayedShutdownUpstream {
    entered_shutdown: Mutex<Option<oneshot::Sender<()>>>,
    release_shutdown: Mutex<Option<oneshot::Receiver<()>>>,
}

#[async_trait]
impl UpstreamTransport for DelayedShutdownUpstream {
    async fn initialize(&self) -> Result<()> {
        Ok(())
    }

    async fn list_tools(&self) -> Result<Vec<Tool>> {
        Ok(vec![Tool::new("search")])
    }

    async fn call_tool(&self, _original_name: &str, _arguments: Value) -> Result<Value> {
        Ok(json!({}))
    }

    async fn shutdown(&self) -> Result<()> {
        if let Some(sender) = self.entered_shutdown.lock().await.take() {
            let _ = sender.send(());
        }
        if let Some(receiver) = self.release_shutdown.lock().await.take() {
            let _ = receiver.await;
        }
        Ok(())
    }
}

// Reload start uses registry::discover_upstream, so known-tool recording is covered
// by registry_test::discovery_records_known_tools_for_tui. This test keeps the
// complementary stop path covered without requiring a real upstream server.
#[tokio::test]
async fn apply_reload_stops_disabled_upstream() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.yaml");
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams:
  github:
    transport: http
    url: http://127.0.0.1:3101/mcp
"#;
    std::fs::write(&config_path, yaml).unwrap();

    let config = load_config(&config_path).unwrap();
    let shutdown_calls = Arc::new(AtomicUsize::new(0));
    let upstream: BoxedUpstream = Arc::new(ShutdownCountingUpstream {
        shutdown_calls: shutdown_calls.clone(),
    });
    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("github", vec![Tool::new("search")])
        .unwrap();
    let router = Arc::new(RwLock::new(ToolRouter::new(
        catalog,
        BTreeMap::from([("github".to_string(), upstream)]),
    )));
    let mut manager = UpstreamManager::new(
        router.clone(),
        config_path.clone(),
        config,
        ClientEventHub::new(),
        None,
    );

    set_upstream_enabled(&config_path, "github", false).unwrap();

    let report = manager.apply_reload().await.unwrap();

    assert_eq!(report.stopped, vec!["github"]);
    assert!(router.read().await.active_namespaces().is_empty());
    assert_eq!(shutdown_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn apply_reload_releases_router_lock_while_stopping_upstream() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.yaml");
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams:
  github:
    transport: http
    url: http://127.0.0.1:3101/mcp
"#;
    std::fs::write(&config_path, yaml).unwrap();

    let config = load_config(&config_path).unwrap();
    let (entered_tx, entered_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    let upstream: BoxedUpstream = Arc::new(DelayedShutdownUpstream {
        entered_shutdown: Mutex::new(Some(entered_tx)),
        release_shutdown: Mutex::new(Some(release_rx)),
    });
    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("github", vec![Tool::new("search")])
        .unwrap();
    let router = Arc::new(RwLock::new(ToolRouter::new(
        catalog,
        BTreeMap::from([("github".to_string(), upstream)]),
    )));
    let mut manager = UpstreamManager::new(
        router.clone(),
        config_path.clone(),
        config,
        ClientEventHub::new(),
        None,
    );

    set_upstream_enabled(&config_path, "github", false).unwrap();

    let reload = tokio::spawn(async move { manager.apply_reload().await.unwrap() });
    entered_rx.await.unwrap();

    let read_guard = tokio::time::timeout(Duration::from_millis(100), router.read()).await;
    assert!(
        read_guard.is_ok(),
        "router read lock should be available while upstream shutdown is pending"
    );
    drop(read_guard);

    release_tx.send(()).unwrap();
    let report = reload.await.unwrap();

    assert_eq!(report.stopped, vec!["github"]);
}

#[tokio::test]
async fn apply_reload_reports_restart_required_for_listen_change() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.yaml");
    std::fs::write(
        &config_path,
        r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams: {}
"#,
    )
    .unwrap();

    let config = load_config(&config_path).unwrap();
    let router = Arc::new(RwLock::new(ToolRouter::new(
        ToolCatalog::default(),
        BTreeMap::new(),
    )));
    let mut manager = UpstreamManager::new(
        router,
        config_path.clone(),
        config,
        ClientEventHub::new(),
        None,
    );

    std::fs::write(
        &config_path,
        r#"
version: 1
server:
  listen: 127.0.0.1:7332
upstreams: {}
"#,
    )
    .unwrap();

    let report = manager.apply_reload().await.unwrap();

    assert_eq!(report.restart_required, vec!["server.listen"]);
}

#[tokio::test]
async fn apply_reload_broadcasts_tools_list_changed_when_catalog_changes() {
    let events = ClientEventHub::new();
    let mut rx = events.subscribe("session-1".to_string()).await;

    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.yaml");
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams:
  github:
    transport: http
    url: http://127.0.0.1:3101/mcp
"#;
    std::fs::write(&config_path, yaml).unwrap();

    let config = load_config(&config_path).unwrap();
    let shutdown_calls = Arc::new(AtomicUsize::new(0));
    let upstream: BoxedUpstream = Arc::new(ShutdownCountingUpstream {
        shutdown_calls: shutdown_calls.clone(),
    });
    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("github", vec![Tool::new("search")])
        .unwrap();
    let router = Arc::new(RwLock::new(ToolRouter::new(
        catalog,
        BTreeMap::from([("github".to_string(), upstream)]),
    )));
    let mut manager = UpstreamManager::new(
        router.clone(),
        config_path.clone(),
        config,
        events.clone(),
        None,
    );

    set_upstream_enabled(&config_path, "github", false).unwrap();

    let report = manager.apply_reload().await.unwrap();
    assert_eq!(report.stopped, vec!["github"]);

    let message: serde_json::Value =
        serde_json::from_str(&rx.recv().await.expect("notification")).unwrap();
    assert_eq!(message["method"], "notifications/tools/list_changed");
}

#[tokio::test]
async fn reload_rebuilds_tool_search_index_after_catalog_change() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.yaml");
    let storage_path = temp.path().join("mcplease.db");
    let yaml = format!(
        r#"
version: 1
server:
  listen: 127.0.0.1:7331
storage:
  path: {}
upstreams:
  github:
    transport: http
    url: http://127.0.0.1:3101/mcp
"#,
        storage_path.display()
    );
    std::fs::write(&config_path, yaml).unwrap();

    let config = load_config(&config_path).unwrap();
    let upstream: BoxedUpstream = Arc::new(ShutdownCountingUpstream {
        shutdown_calls: Arc::new(AtomicUsize::new(0)),
    });
    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("github", vec![Tool::new("search")])
        .unwrap();
    let router = Arc::new(RwLock::new(ToolRouter::new(
        catalog,
        BTreeMap::from([("github".to_string(), upstream)]),
    )));
    let index = SqliteFtsToolSearchIndex::new(storage_path);
    index
        .rebuild(&router.read().await.catalog().search_documents())
        .unwrap();
    assert_eq!(
        index.search(Some("github search"), None, 5).unwrap()[0].exposed_name,
        "github_search"
    );

    let mut manager = UpstreamManager::new(
        router,
        config_path.clone(),
        config,
        ClientEventHub::new(),
        Some(Arc::new(index.clone())),
    );

    set_upstream_enabled(&config_path, "github", false).unwrap();
    manager.apply_reload().await.unwrap();

    assert!(index
        .search(Some("github search"), None, 5)
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn a_failed_restart_leaves_search_and_tells_clients() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.yaml");
    // Port 1 refuses connections, so the replacement does not start.
    let yaml = |path: &str| {
        format!(
            r#"
version: 1
server:
  listen: 127.0.0.1:7331
storage:
  path: {}
upstreams:
  github:
    transport: http
    url: http://127.0.0.1:1/{path}
"#,
            temp.path().join("mcplease.db").display()
        )
    };
    std::fs::write(&config_path, yaml("old")).unwrap();
    let config = load_config(&config_path).unwrap();
    let upstream: BoxedUpstream = Arc::new(ShutdownCountingUpstream {
        shutdown_calls: Arc::new(AtomicUsize::new(0)),
    });
    let mut catalog = ToolCatalog::default();
    catalog
        .add_upstream_tools("github", vec![Tool::new("search")])
        .unwrap();
    let index = Arc::new(SqliteFtsToolSearchIndex::new(
        temp.path().join("mcplease.db"),
    ));
    index.rebuild(&catalog.search_documents()).unwrap();
    let router = Arc::new(RwLock::new(ToolRouter::new(
        catalog,
        BTreeMap::from([("github".to_string(), upstream)]),
    )));
    let events = ClientEventHub::new();
    let mut client = events.subscribe("client".to_string()).await;
    let mut manager = UpstreamManager::new(
        router,
        config_path.clone(),
        config,
        events,
        Some(index.clone()),
    );
    assert_eq!(index.search(None, Some("github"), 5).unwrap().len(), 1);

    std::fs::write(&config_path, yaml("new")).unwrap();
    let report = manager.apply_reload().await.unwrap();

    assert_eq!(report.unhealthy, ["github"]);
    assert!(index.search(None, Some("github"), 5).unwrap().is_empty());
    let event = tokio::time::timeout(Duration::from_secs(2), client.recv()).await;
    assert!(event.unwrap().is_ok());
}
