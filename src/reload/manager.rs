use std::{path::PathBuf, sync::Arc};

use serde::Serialize;
use tokio::sync::RwLock;
use tracing::warn;

use crate::{
    client_events::ClientEventHub,
    config::{load_config, AppConfig},
    error::Result,
    registry::{discover_upstream, upstream_from_config},
    reload::diff::{plan_upstream_reload, UpstreamAction},
    router::ToolRouter,
    tool_search::{rebuild_tool_search_index, ToolSearchIndex},
};

#[derive(Debug, Clone, Default, Serialize, serde::Deserialize)]
pub struct ReloadReport {
    pub started: Vec<String>,
    pub stopped: Vec<String>,
    pub restarted: Vec<String>,
    pub unhealthy: Vec<String>,
    pub auth_required: Vec<String>,
    pub restart_required: Vec<String>,
}

pub struct UpstreamManager {
    router: Arc<RwLock<ToolRouter>>,
    config_path: PathBuf,
    applied_config: AppConfig,
    events: ClientEventHub,
    tool_search_index: Option<Arc<dyn ToolSearchIndex>>,
}

impl UpstreamManager {
    pub fn new(
        router: Arc<RwLock<ToolRouter>>,
        config_path: PathBuf,
        applied_config: AppConfig,
        events: ClientEventHub,
        tool_search_index: Option<Arc<dyn ToolSearchIndex>>,
    ) -> Self {
        Self {
            router,
            config_path,
            applied_config,
            events,
            tool_search_index,
        }
    }

    /// For a change of the disabled tools, which the daemon reads from storage
    /// on each request and so has nothing to reload.
    pub async fn announce_tool_change(&self) {
        self.events.broadcast_tools_list_changed().await;
    }

    pub async fn apply_reload(&mut self) -> Result<ReloadReport> {
        let new_config = load_config(&self.config_path)?;
        let mut report = ReloadReport::default();

        // These settings affect global process state, so hot reload reports them but does not apply them.
        if new_config.server != self.applied_config.server {
            report.restart_required.push("server.listen".into());
        }
        if new_config.storage != self.applied_config.storage {
            report.restart_required.push("storage.path".into());
        }
        if new_config.stats != self.applied_config.stats {
            report.restart_required.push("stats".into());
        }

        let active = {
            let router = self.router.read().await;
            // The router is the source of truth for which upstreams are actually running.
            router.active_namespaces()
        };

        let actions = plan_upstream_reload(
            &active,
            &self.applied_config.upstreams,
            &new_config.upstreams,
        );

        let storage_path = new_config.storage.path.clone();

        for action in actions {
            // Each action is applied sequentially so the shared router stays easy to reason about.
            match action {
                UpstreamAction::Stop(namespace) => {
                    self.stop_upstream(&namespace).await;
                    report.stopped.push(namespace);
                }
                UpstreamAction::Start(namespace) => {
                    self.start_upstream(&new_config, &namespace, storage_path.clone(), &mut report)
                        .await;
                }
                UpstreamAction::Restart(namespace) => {
                    self.stop_upstream(&namespace).await;
                    self.start_upstream(&new_config, &namespace, storage_path.clone(), &mut report)
                        .await;
                    if let Some(pos) = report.started.iter().position(|name| name == &namespace) {
                        report.started.remove(pos);
                        report.restarted.push(namespace);
                    }
                }
            }
        }

        self.applied_config = new_config;

        let catalog_changed = !report.started.is_empty()
            || !report.stopped.is_empty()
            || !report.restarted.is_empty();
        if catalog_changed {
            if let Some(index) = &self.tool_search_index {
                let documents = {
                    let router = self.router.read().await;
                    router.catalog().search_documents()
                };
                if let Err(error) = rebuild_tool_search_index(index.as_ref(), &documents) {
                    warn!(error = %error, "failed to rebuild tool search index after reload");
                }
            }
            self.events.broadcast_tools_list_changed().await;
        }

        Ok(report)
    }

    async fn stop_upstream(&self, namespace: &str) {
        let upstream = {
            let mut router = self.router.write().await;
            // Remove from routing before shutdown so new requests stop seeing this upstream.
            router.take_upstream(namespace)
        };

        if let Some(upstream) = upstream {
            if let Err(error) = upstream.shutdown().await {
                warn!(%namespace, error = %error, "upstream shutdown failed during reload");
            }
        }
    }

    async fn start_upstream(
        &self,
        config: &AppConfig,
        namespace: &str,
        storage_path: PathBuf,
        report: &mut ReloadReport,
    ) {
        let discovery = discover_upstream(config, namespace, |ns, upstream| {
            upstream_from_config(ns, upstream, storage_path)
        })
        .await;

        if let Some(auth_required) = discovery.auth_required {
            report.auth_required.push(auth_required);
            return;
        }

        if let Some(unhealthy) = discovery.unhealthy {
            report.unhealthy.push(unhealthy);
            return;
        }

        let Some(upstream) = discovery.upstream else {
            return;
        };

        let mut router = self.router.write().await;
        // Add tools before inserting the upstream so no client can route to a half-registered server.
        if let Err(error) = router
            .catalog_mut()
            .add_upstream_tools(namespace, discovery.tools)
        {
            warn!(%namespace, error = %error, "failed to add upstream tools during reload");
            drop(router);
            let _ = upstream.shutdown().await;
            report.unhealthy.push(namespace.to_string());
            return;
        }

        router.insert_upstream(namespace.to_string(), upstream);
        report.started.push(namespace.to_string());
    }
}
