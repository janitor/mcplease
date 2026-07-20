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
    config::{
        AppConfig, HttpUpstreamConfig, ServerConfig, StatsConfig, StorageConfig, UpstreamConfig,
    },
    config_path::resolve_data_path,
    error::{McpleaseError, Result},
    mcp::Tool,
    registry::{discover_upstream, discover_with_factory},
    router::ToolRouter,
    storage::open_database,
    tool_policy::{list_tool_rows, set_tool_disabled},
    upstream::{BoxedUpstream, UpstreamTransport},
};
use serde_json::{json, Value};
use tempfile::NamedTempFile;
use tokio::{sync::Barrier, time::timeout};
use url::Url;

struct FakeUpstream {
    fail_initialize: bool,
    fail_list: bool,
    auth_required: bool,
    shutdown_calls: Option<Arc<AtomicUsize>>,
    initialize_barrier: Option<Arc<Barrier>>,
}

struct ToolListUpstream {
    tools: Vec<Tool>,
}

#[async_trait]
impl UpstreamTransport for ToolListUpstream {
    async fn initialize(&self) -> Result<()> {
        Ok(())
    }

    async fn list_tools(&self) -> Result<Vec<Tool>> {
        Ok(self.tools.clone())
    }

    async fn call_tool(&self, _original_name: &str, _arguments: Value) -> Result<Value> {
        Ok(json!({}))
    }
}

#[async_trait]
impl UpstreamTransport for FakeUpstream {
    async fn initialize(&self) -> Result<()> {
        if let Some(barrier) = &self.initialize_barrier {
            barrier.wait().await;
        }
        if self.auth_required {
            return Err(McpleaseError::UpstreamAuthRequired {
                namespace: "github".to_string(),
                metadata: "; metadata: https://example.com/.well-known/oauth-protected-resource"
                    .to_string(),
            });
        }
        if self.fail_initialize {
            return Err(McpleaseError::InvalidConfig("init failed".to_string()));
        }
        Ok(())
    }

    async fn list_tools(&self) -> Result<Vec<Tool>> {
        if self.fail_list {
            return Err(McpleaseError::InvalidConfig("list failed".to_string()));
        }
        Ok(vec![Tool::new("search")])
    }

    async fn call_tool(&self, _original_name: &str, _arguments: Value) -> Result<Value> {
        Ok(json!({}))
    }

    async fn shutdown(&self) -> Result<()> {
        if let Some(calls) = &self.shutdown_calls {
            calls.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    }
}

fn test_stats_config() -> StatsConfig {
    StatsConfig {
        enabled: true,
        path: resolve_data_path(
            "~/.config/mcplease/usage.db",
            &std::env::var("HOME").unwrap_or_else(|_| ".".to_string()),
        ),
    }
}

fn test_storage_config() -> StorageConfig {
    StorageConfig {
        path: resolve_data_path(
            "~/.config/mcplease/mcplease.db",
            &std::env::var("HOME").unwrap_or_else(|_| ".".to_string()),
        ),
    }
}

#[tokio::test]
async fn discovery_omits_failed_upstreams_but_keeps_healthy_ones() {
    let config = AppConfig {
        version: 1,
        server: ServerConfig {
            listen: "127.0.0.1:7331".parse().unwrap(),
        },
        storage: test_storage_config(),
        stats: test_stats_config(),
        upstreams: BTreeMap::from([
            (
                "github".to_string(),
                upstream_config("http://127.0.0.1:1/mcp", true),
            ),
            (
                "linear".to_string(),
                upstream_config("http://127.0.0.1:2/mcp", true),
            ),
        ]),
    };

    let discovery = discover_with_factory(&config, |namespace, _config| {
        let upstream: BoxedUpstream = Arc::new(FakeUpstream {
            fail_initialize: namespace == "linear",
            fail_list: false,
            auth_required: false,
            shutdown_calls: None,
            initialize_barrier: None,
        });
        upstream
    })
    .await;

    assert_eq!(discovery.catalog.list_tools()[0].name, "github_search");
    assert!(discovery.upstreams.contains_key("github"));
    assert!(!discovery.upstreams.contains_key("linear"));
    assert_eq!(discovery.unhealthy, vec!["linear".to_string()]);
}

#[tokio::test]
async fn discovery_skips_disabled_upstreams() {
    let config = AppConfig {
        version: 1,
        server: ServerConfig {
            listen: "127.0.0.1:7331".parse().unwrap(),
        },
        storage: test_storage_config(),
        stats: test_stats_config(),
        upstreams: BTreeMap::from([
            (
                "github".to_string(),
                upstream_config("http://127.0.0.1:1/mcp", true),
            ),
            (
                "linear".to_string(),
                upstream_config("http://127.0.0.1:2/mcp", false),
            ),
        ]),
    };

    let discovery = discover_with_factory(&config, |namespace, _config| {
        let upstream: BoxedUpstream = Arc::new(FakeUpstream {
            fail_initialize: false,
            fail_list: false,
            auth_required: false,
            shutdown_calls: None,
            initialize_barrier: None,
        });
        let _ = namespace;
        upstream
    })
    .await;

    assert_eq!(discovery.catalog.list_tools()[0].name, "github_search");
    assert!(discovery.upstreams.contains_key("github"));
    assert!(!discovery.upstreams.contains_key("linear"));
    assert!(discovery.unhealthy.is_empty());
}

#[tokio::test]
async fn router_shutdown_all_calls_each_upstream() {
    let shutdown_calls = Arc::new(AtomicUsize::new(0));
    let config = AppConfig {
        version: 1,
        server: ServerConfig {
            listen: "127.0.0.1:7331".parse().unwrap(),
        },
        storage: test_storage_config(),
        stats: test_stats_config(),
        upstreams: BTreeMap::from([(
            "github".to_string(),
            upstream_config("http://127.0.0.1:1/mcp", true),
        )]),
    };

    let calls = shutdown_calls.clone();
    let discovery = discover_with_factory(&config, move |_, _| {
        Arc::new(FakeUpstream {
            fail_initialize: false,
            fail_list: false,
            auth_required: false,
            shutdown_calls: Some(calls.clone()),
            initialize_barrier: None,
        })
    })
    .await;

    let router = ToolRouter::new(discovery.catalog, discovery.upstreams);
    router.shutdown_all().await;

    assert_eq!(shutdown_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn discovery_shuts_down_initialized_upstream_when_list_tools_fails() {
    let shutdown_calls = Arc::new(AtomicUsize::new(0));
    let config = AppConfig {
        version: 1,
        server: ServerConfig {
            listen: "127.0.0.1:7331".parse().unwrap(),
        },
        storage: test_storage_config(),
        stats: test_stats_config(),
        upstreams: BTreeMap::from([(
            "github".to_string(),
            upstream_config("http://127.0.0.1:1/mcp", true),
        )]),
    };

    let calls = shutdown_calls.clone();
    let discovery = discover_with_factory(&config, move |_, _| {
        Arc::new(FakeUpstream {
            fail_initialize: false,
            fail_list: true,
            auth_required: false,
            shutdown_calls: Some(calls.clone()),
            initialize_barrier: None,
        })
    })
    .await;

    assert!(discovery.upstreams.is_empty());
    assert_eq!(discovery.unhealthy, vec!["github".to_string()]);
    assert_eq!(shutdown_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn discovery_separates_auth_required_upstreams_from_unhealthy() {
    let config = AppConfig {
        version: 1,
        server: ServerConfig {
            listen: "127.0.0.1:7331".parse().unwrap(),
        },
        storage: test_storage_config(),
        stats: test_stats_config(),
        upstreams: BTreeMap::from([(
            "github".to_string(),
            upstream_config("http://127.0.0.1:1/mcp", true),
        )]),
    };

    let discovery = discover_with_factory(&config, |_, _| {
        Arc::new(FakeUpstream {
            fail_initialize: false,
            fail_list: false,
            auth_required: true,
            shutdown_calls: None,
            initialize_barrier: None,
        })
    })
    .await;

    assert!(discovery.upstreams.is_empty());
    assert!(discovery.unhealthy.is_empty());
    assert_eq!(discovery.auth_required, vec!["github".to_string()]);
}

#[tokio::test]
async fn discovery_initializes_enabled_upstreams_concurrently() {
    let config = AppConfig {
        version: 1,
        server: ServerConfig {
            listen: "127.0.0.1:7331".parse().unwrap(),
        },
        storage: test_storage_config(),
        stats: test_stats_config(),
        upstreams: BTreeMap::from([
            (
                "github".to_string(),
                upstream_config("http://127.0.0.1:1/mcp", true),
            ),
            (
                "linear".to_string(),
                upstream_config("http://127.0.0.1:2/mcp", true),
            ),
        ]),
    };
    let barrier = Arc::new(Barrier::new(2));

    let result = timeout(Duration::from_millis(250), {
        let barrier = barrier.clone();
        discover_with_factory(&config, move |_, _| {
            Arc::new(FakeUpstream {
                fail_initialize: false,
                fail_list: false,
                auth_required: false,
                shutdown_calls: None,
                initialize_barrier: Some(barrier.clone()),
            })
        })
    })
    .await;

    let discovery = result.expect("enabled upstreams should initialize concurrently");
    let names: Vec<_> = discovery
        .catalog
        .list_tools()
        .iter()
        .map(|tool| tool.name.clone())
        .collect();
    assert_eq!(
        names,
        vec!["github_search".to_string(), "linear_search".to_string()]
    );
}

fn upstream_config(url: &str, enabled: bool) -> UpstreamConfig {
    UpstreamConfig::Http(HttpUpstreamConfig {
        url: Url::parse(url).unwrap(),
        headers: BTreeMap::new(),
        enabled,
    })
}

#[tokio::test]
async fn discover_upstream_returns_tools_for_one_namespace() {
    let config = AppConfig {
        version: 1,
        server: ServerConfig {
            listen: "127.0.0.1:7331".parse().unwrap(),
        },
        storage: test_storage_config(),
        stats: test_stats_config(),
        upstreams: BTreeMap::from([(
            "github".to_string(),
            upstream_config("http://127.0.0.1/mcp", true),
        )]),
    };

    let result = discover_upstream(&config, "github", |_, _| {
        Arc::new(FakeUpstream {
            fail_initialize: false,
            fail_list: false,
            auth_required: false,
            shutdown_calls: None,
            initialize_barrier: None,
        })
    })
    .await;

    assert!(result.upstream.is_some());
    assert_eq!(result.tools.len(), 1);
    assert!(result.auth_required.is_none());
    assert!(result.unhealthy.is_none());
}

#[tokio::test]
async fn discovery_records_known_tools_for_tui() {
    let file = NamedTempFile::new().unwrap();
    let config = AppConfig {
        version: 1,
        server: ServerConfig {
            listen: "127.0.0.1:7331".parse().unwrap(),
        },
        storage: StorageConfig {
            path: file.path().to_path_buf(),
        },
        stats: test_stats_config(),
        upstreams: BTreeMap::from([(
            "github".to_string(),
            upstream_config("http://127.0.0.1:1/mcp", true),
        )]),
    };

    let discovery = discover_with_factory(&config, |_, _| {
        Arc::new(FakeUpstream {
            fail_initialize: false,
            fail_list: false,
            auth_required: false,
            shutdown_calls: None,
            initialize_barrier: None,
        })
    })
    .await;

    assert_eq!(discovery.catalog.list_tools()[0].name, "github_search");

    let connection = open_database(file.path()).unwrap();
    let rows = list_tool_rows(&connection).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].namespace, "github");
    assert_eq!(rows[0].original_name, "search");
    assert_eq!(rows[0].exposed_name, "github_search");
}

#[tokio::test]
async fn discovery_hides_stale_known_tools_but_preserves_disabled_state() {
    let file = NamedTempFile::new().unwrap();
    let config = AppConfig {
        version: 1,
        server: ServerConfig {
            listen: "127.0.0.1:7331".parse().unwrap(),
        },
        storage: StorageConfig {
            path: file.path().to_path_buf(),
        },
        stats: test_stats_config(),
        upstreams: BTreeMap::from([(
            "github".to_string(),
            upstream_config("http://127.0.0.1:1/mcp", true),
        )]),
    };

    discover_with_factory(&config, |_, _| {
        Arc::new(ToolListUpstream {
            tools: vec![Tool::new("search"), Tool::new("create")],
        })
    })
    .await;
    let connection = open_database(file.path()).unwrap();
    set_tool_disabled(&connection, "github_create", true).unwrap();
    drop(connection);

    discover_with_factory(&config, |_, _| {
        Arc::new(ToolListUpstream {
            tools: vec![Tool::new("search")],
        })
    })
    .await;
    let connection = open_database(file.path()).unwrap();
    let rows = list_tool_rows(&connection).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].exposed_name, "github_search");
    drop(connection);

    discover_with_factory(&config, |_, _| {
        Arc::new(ToolListUpstream {
            tools: vec![Tool::new("search"), Tool::new("create")],
        })
    })
    .await;

    let connection = open_database(file.path()).unwrap();
    let rows = list_tool_rows(&connection).unwrap();
    let returned = rows
        .iter()
        .find(|row| row.exposed_name == "github_create")
        .unwrap();
    assert!(returned.disabled);
}
