use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use futures_util::stream::{FuturesUnordered, StreamExt};
use tracing::{debug, info, warn};

use crate::{
    catalog::{expose_upstream_tools, ToolCatalog},
    config::{AppConfig, UpstreamConfig},
    error::McpleaseError,
    logging::redact_url,
    mcp::Tool,
    oauth::DatabaseOAuthTokenProvider,
    storage::open_database,
    tool_policy::record_known_tools,
    upstream::{http::HttpUpstream, stdio::StdioUpstream, BoxedUpstream},
};

pub struct Discovery {
    pub catalog: ToolCatalog,
    pub upstreams: BTreeMap<String, BoxedUpstream>,
    pub unhealthy: Vec<String>,
    pub auth_required: Vec<String>,
}

pub struct SingleDiscovery {
    pub upstream: Option<BoxedUpstream>,
    pub tools: Vec<Tool>,
    pub unhealthy: Option<String>,
    pub auth_required: Option<String>,
}

pub fn upstream_from_config(
    namespace: &str,
    upstream: &UpstreamConfig,
    storage_path: PathBuf,
) -> BoxedUpstream {
    match upstream {
        UpstreamConfig::Http(upstream) => Arc::new(HttpUpstream::new_with_bearer_token_provider(
            namespace.to_string(),
            upstream.url.clone(),
            upstream.headers.clone(),
            DatabaseOAuthTokenProvider::new(storage_path),
        )),
        UpstreamConfig::Stdio(upstream) => Arc::new(StdioUpstream::new(
            namespace.to_string(),
            upstream.command.clone(),
            upstream.args.clone(),
            upstream.env.clone(),
        )),
    }
}

pub async fn discover(config: &AppConfig) -> Discovery {
    discover_with_factory(config, |namespace, upstream| {
        upstream_from_config(namespace, upstream, config.storage.path.clone())
    })
    .await
}

pub async fn discover_with_factory<F>(config: &AppConfig, factory: F) -> Discovery
where
    F: Fn(&str, &UpstreamConfig) -> BoxedUpstream,
{
    let mut catalog = ToolCatalog::default();
    let mut upstreams = BTreeMap::new();
    let mut unhealthy = Vec::new();
    let mut auth_required = Vec::new();

    debug!(
        upstream_count = config.upstreams.len(),
        "starting upstream discovery"
    );

    let mut discoveries = FuturesUnordered::new();
    for (namespace, upstream_config) in &config.upstreams {
        if !upstream_config.enabled() {
            debug!(%namespace, "upstream disabled, skipping");
            continue;
        }

        let namespace = namespace.as_str();
        let factory = &factory;
        // Start discovery tasks together so one slow upstream does not delay all others.
        discoveries.push(async move {
            let result = discover_upstream(config, namespace, |ns, cfg| factory(ns, cfg)).await;
            (namespace, result)
        });
    }

    let mut results = Vec::new();
    while let Some(result) = discoveries.next().await {
        results.push(result);
    }
    // Futures complete in arbitrary order; sorting keeps logs/tests/reports deterministic.
    results.sort_by_key(|(namespace, _)| *namespace);

    for (namespace, result) in results {
        merge_single_discovery(
            namespace,
            result,
            &mut catalog,
            &mut upstreams,
            &mut unhealthy,
            &mut auth_required,
        )
        .await;
    }

    Discovery {
        catalog,
        upstreams,
        unhealthy,
        auth_required,
    }
}

pub async fn discover_upstream<F>(
    config: &AppConfig,
    namespace: &str,
    factory: F,
) -> SingleDiscovery
where
    F: FnOnce(&str, &UpstreamConfig) -> BoxedUpstream,
{
    let Some(upstream_config) = config.upstreams.get(namespace) else {
        return SingleDiscovery {
            upstream: None,
            tools: Vec::new(),
            unhealthy: Some(namespace.to_string()),
            auth_required: None,
        };
    };

    if !upstream_config.enabled() {
        return SingleDiscovery {
            upstream: None,
            tools: Vec::new(),
            unhealthy: None,
            auth_required: None,
        };
    }

    log_upstream_preparation(namespace, upstream_config);
    let upstream = factory(namespace, upstream_config);

    // MCP servers must be initialized before they are allowed to answer tools/list.
    debug!(%namespace, "initializing upstream");
    if let Err(error) = upstream.initialize().await {
        if is_auth_required(&error) {
            warn!(
                %namespace,
                error = %error,
                login_command = %format!("mcplease auth login {namespace}"),
                "upstream requires OAuth login"
            );
            let _ = upstream.shutdown().await;
            return SingleDiscovery {
                upstream: None,
                tools: Vec::new(),
                unhealthy: None,
                auth_required: Some(namespace.to_string()),
            };
        }
        warn!(%namespace, error = %error, "upstream initialize failed");
        let _ = upstream.shutdown().await;
        return SingleDiscovery {
            upstream: None,
            tools: Vec::new(),
            unhealthy: Some(namespace.to_string()),
            auth_required: None,
        };
    }

    debug!(%namespace, "listing upstream tools");
    match upstream.list_tools().await {
        Ok(tools) => {
            // Known tools are persisted for the TUI, even though live routing uses the in-memory catalog.
            record_known_tools_for_namespace(config, namespace, tools.clone());
            SingleDiscovery {
                upstream: Some(upstream),
                tools,
                unhealthy: None,
                auth_required: None,
            }
        }
        Err(error) => {
            if is_auth_required(&error) {
                warn!(
                    %namespace,
                    error = %error,
                    login_command = %format!("mcplease auth login {namespace}"),
                    "upstream requires OAuth login"
                );
                let _ = upstream.shutdown().await;
                return SingleDiscovery {
                    upstream: None,
                    tools: Vec::new(),
                    unhealthy: None,
                    auth_required: Some(namespace.to_string()),
                };
            }
            warn!(%namespace, error = %error, "upstream tools/list failed");
            let _ = upstream.shutdown().await;
            SingleDiscovery {
                upstream: None,
                tools: Vec::new(),
                unhealthy: Some(namespace.to_string()),
                auth_required: None,
            }
        }
    }
}

fn record_known_tools_for_namespace(config: &AppConfig, namespace: &str, tools: Vec<Tool>) {
    match open_database(&config.storage.path) {
        Ok(connection) => {
            let exposed = expose_upstream_tools(namespace, tools);
            if let Err(error) = record_known_tools(&connection, namespace, exposed) {
                warn!(%namespace, error = %error, "failed to record known tools");
            }
        }
        Err(error) => {
            warn!(%namespace, error = %error, "failed to open storage for known tools");
        }
    }
}

async fn merge_single_discovery(
    namespace: &str,
    result: SingleDiscovery,
    catalog: &mut ToolCatalog,
    upstreams: &mut BTreeMap<String, BoxedUpstream>,
    unhealthy: &mut Vec<String>,
    auth_required: &mut Vec<String>,
) {
    if let Some(auth_required_namespace) = result.auth_required {
        auth_required.push(auth_required_namespace);
        return;
    }

    if let Some(unhealthy_namespace) = result.unhealthy {
        unhealthy.push(unhealthy_namespace);
        return;
    }

    let Some(upstream) = result.upstream else {
        // Disabled upstreams are successful no-ops: they are neither unhealthy nor routable.
        return;
    };

    let tool_count = result.tools.len();
    match catalog.add_upstream_tools(namespace, result.tools) {
        Ok(()) => {
            info!(%namespace, tool_count, "upstream tools discovered");
            upstreams.insert(namespace.to_string(), upstream);
        }
        Err(error) => {
            warn!(%namespace, error = %error, "failed to add upstream tools");
            let _ = upstream.shutdown().await;
            unhealthy.push(namespace.to_string());
        }
    }
}

fn log_upstream_preparation(namespace: &str, upstream_config: &UpstreamConfig) {
    match upstream_config {
        UpstreamConfig::Http(upstream) => {
            let header_names: Vec<_> = upstream.headers.keys().cloned().collect();
            debug!(
                %namespace,
                transport = "http",
                url = %redact_url(&upstream.url),
                header_names = ?header_names,
                "preparing upstream"
            );
        }
        UpstreamConfig::Stdio(upstream) => {
            let env_keys: Vec<_> = upstream.env.keys().cloned().collect();
            debug!(
                %namespace,
                transport = "stdio",
                command = %upstream.command,
                env_keys = ?env_keys,
                "preparing upstream"
            );
        }
    }
}

fn is_auth_required(error: &McpleaseError) -> bool {
    matches!(error, McpleaseError::UpstreamAuthRequired { .. })
}
