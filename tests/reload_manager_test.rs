use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

use async_trait::async_trait;
use mcplease::{
    catalog::ToolCatalog,
    config::{load_config, set_upstream_enabled},
    error::Result,
    mcp::Tool,
    reload::manager::UpstreamManager,
    router::ToolRouter,
    upstream::{BoxedUpstream, UpstreamTransport},
};
use serde_json::{json, Value};
use tokio::sync::RwLock;

struct ShutdownCountingUpstream {
    shutdown_calls: Arc<AtomicUsize>,
}

#[async_trait]
impl UpstreamTransport for ShutdownCountingUpstream {
    async fn initialize(&self) -> Result<()> {
        Ok(())
    }

    async fn list_tools(&self) -> Result<Vec<Tool>> {
        Ok(vec![Tool {
            name: "search".into(),
            description: None,
            input_schema: json!({"type": "object"}),
        }])
    }

    async fn call_tool(&self, _original_name: &str, _arguments: Value) -> Result<Value> {
        Ok(json!({}))
    }

    async fn shutdown(&self) -> Result<()> {
        self.shutdown_calls.fetch_add(1, Ordering::SeqCst);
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
        .add_upstream_tools(
            "github",
            vec![Tool {
                name: "search".into(),
                description: None,
                input_schema: json!({"type": "object"}),
            }],
        )
        .unwrap();
    let router = Arc::new(RwLock::new(ToolRouter::new(
        catalog,
        BTreeMap::from([("github".to_string(), upstream)]),
    )));
    let mut manager = UpstreamManager::new(router.clone(), config_path.clone(), config);

    set_upstream_enabled(&config_path, "github", false).unwrap();

    let report = manager.apply_reload().await.unwrap();

    assert_eq!(report.stopped, vec!["github"]);
    assert!(router.read().await.active_namespaces().is_empty());
    assert_eq!(shutdown_calls.load(Ordering::SeqCst), 1);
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
    let mut manager = UpstreamManager::new(router, config_path.clone(), config);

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
