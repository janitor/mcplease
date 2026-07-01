use std::{collections::BTreeMap, sync::Arc};

use tracing::{debug, info, warn};

use crate::{
    catalog::ToolCatalog,
    config::{AppConfig, UpstreamConfig},
    error::McpleaseError,
    logging::redact_url,
    oauth::DatabaseOAuthTokenProvider,
    upstream::{http::HttpUpstream, stdio::StdioUpstream, BoxedUpstream},
};

pub struct Discovery {
    pub catalog: ToolCatalog,
    pub upstreams: BTreeMap<String, BoxedUpstream>,
    pub unhealthy: Vec<String>,
    pub auth_required: Vec<String>,
}

pub async fn discover(config: &AppConfig) -> Discovery {
    discover_with_factory(config, |namespace, upstream| match upstream {
        UpstreamConfig::Http(upstream) => Arc::new(HttpUpstream::new_with_bearer_token_provider(
            namespace.to_string(),
            upstream.url.clone(),
            upstream.headers.clone(),
            DatabaseOAuthTokenProvider::new(config.storage.path.clone()),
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
    let mut auth_required = Vec::new();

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
            if is_auth_required(&error) {
                warn!(
                    %namespace,
                    error = %error,
                    login_command = %format!("mcplease auth login {namespace}"),
                    "upstream requires OAuth login"
                );
                auth_required.push(namespace.clone());
                continue;
            }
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
                if is_auth_required(&error) {
                    warn!(
                        %namespace,
                        error = %error,
                        login_command = %format!("mcplease auth login {namespace}"),
                        "upstream requires OAuth login"
                    );
                    if let Err(error) = upstream.shutdown().await {
                        warn!(%namespace, error = %error, "upstream shutdown failed after discovery error");
                    }
                    auth_required.push(namespace.clone());
                    continue;
                }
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
        auth_required,
    }
}

fn is_auth_required(error: &McpleaseError) -> bool {
    matches!(error, McpleaseError::UpstreamAuthRequired { .. })
}
