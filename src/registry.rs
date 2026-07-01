use std::{collections::BTreeMap, sync::Arc};

use tracing::{debug, info, warn};

use crate::{
    catalog::ToolCatalog,
    config::{AppConfig, UpstreamConfig},
    logging::redact_url,
    upstream::{http::HttpUpstream, stdio::StdioUpstream, BoxedUpstream},
};

pub struct Discovery {
    pub catalog: ToolCatalog,
    pub upstreams: BTreeMap<String, BoxedUpstream>,
    pub unhealthy: Vec<String>,
}

pub async fn discover(config: &AppConfig) -> Discovery {
    discover_with_factory(config, |namespace, upstream| match upstream {
        UpstreamConfig::Http(upstream) => Arc::new(HttpUpstream::new(
            namespace.to_string(),
            upstream.url.clone(),
            upstream.headers.clone(),
        )),
        UpstreamConfig::Stdio(upstream) => Arc::new(StdioUpstream::new(
            namespace.to_string(),
            upstream.command.clone(),
            upstream.args.clone(),
            upstream.env.clone(),
        )),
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

    debug!(
        upstream_count = config.upstreams.len(),
        "starting upstream discovery"
    );

    for (namespace, upstream_config) in &config.upstreams {
        if !upstream_config.enabled() {
            debug!(%namespace, "upstream disabled, skipping");
            continue;
        }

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

        let upstream = factory(namespace, upstream_config);

        debug!(%namespace, "initializing upstream");
        if let Err(error) = upstream.initialize().await {
            warn!(%namespace, error = %error, "upstream initialize failed");
            unhealthy.push(namespace.clone());
            continue;
        }

        debug!(%namespace, "listing upstream tools");
        match upstream.list_tools().await {
            Ok(tools) => {
                let tool_count = tools.len();
                if let Err(error) = catalog.add_upstream_tools(namespace, tools) {
                    warn!(%namespace, error = %error, "failed to add upstream tools");
                    if let Err(error) = upstream.shutdown().await {
                        warn!(%namespace, error = %error, "upstream shutdown failed after discovery error");
                    }
                    unhealthy.push(namespace.clone());
                    continue;
                }
                info!(%namespace, tool_count, "upstream tools discovered");
                upstreams.insert(namespace.clone(), upstream);
            }
            Err(error) => {
                warn!(%namespace, error = %error, "upstream tools/list failed");
                if let Err(error) = upstream.shutdown().await {
                    warn!(%namespace, error = %error, "upstream shutdown failed after discovery error");
                }
                unhealthy.push(namespace.clone());
            }
        }
    }

    Discovery {
        catalog,
        upstreams,
        unhealthy,
    }
}
