use std::{collections::BTreeMap, sync::Arc};

use async_trait::async_trait;
use mcplease::{
    config::{AppConfig, HttpUpstreamConfig, ServerConfig, Transport},
    error::{McpleaseError, Result},
    mcp::Tool,
    registry::discover_with_factory,
    upstream::{BoxedUpstream, UpstreamTransport},
};
use serde_json::{json, Value};
use url::Url;

struct FakeUpstream {
    fail_initialize: bool,
    fail_list: bool,
}

#[async_trait]
impl UpstreamTransport for FakeUpstream {
    async fn initialize(&self) -> Result<()> {
        if self.fail_initialize {
            return Err(McpleaseError::InvalidConfig("init failed".to_string()));
        }
        Ok(())
    }

    async fn list_tools(&self) -> Result<Vec<Tool>> {
        if self.fail_list {
            return Err(McpleaseError::InvalidConfig("list failed".to_string()));
        }
        Ok(vec![Tool {
            name: "search".to_string(),
            description: None,
            input_schema: json!({"type": "object"}),
        }])
    }

    async fn call_tool(&self, _original_name: &str, _arguments: Value) -> Result<Value> {
        Ok(json!({}))
    }
}

#[tokio::test]
async fn discovery_omits_failed_upstreams_but_keeps_healthy_ones() {
    let config = AppConfig {
        version: 1,
        server: ServerConfig {
            listen: "127.0.0.1:7331".parse().unwrap(),
        },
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
        });
        upstream
    })
    .await;

    assert_eq!(discovery.catalog.list_tools()[0].name, "github.search");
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
        });
        let _ = namespace;
        upstream
    })
    .await;

    assert_eq!(discovery.catalog.list_tools()[0].name, "github.search");
    assert!(discovery.upstreams.contains_key("github"));
    assert!(!discovery.upstreams.contains_key("linear"));
    assert!(discovery.unhealthy.is_empty());
}

fn upstream_config(url: &str, enabled: bool) -> HttpUpstreamConfig {
    HttpUpstreamConfig {
        transport: Transport::Http,
        url: Url::parse(url).unwrap(),
        headers: BTreeMap::new(),
        enabled,
    }
}
