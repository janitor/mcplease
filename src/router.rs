use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

use serde_json::Value;
use tracing::warn;

use crate::{
    catalog::ToolCatalog,
    error::{McpleaseError, Result},
    upstream::BoxedUpstream,
};

#[derive(Clone)]
pub struct ToolRouter {
    catalog: ToolCatalog,
    upstreams: BTreeMap<String, BoxedUpstream>,
    catalog_generation: Arc<AtomicU64>,
}

#[derive(Clone)]
pub struct ToolCallTarget {
    pub original_name: String,
    pub upstream: BoxedUpstream,
}

impl ToolRouter {
    pub fn new(catalog: ToolCatalog, upstreams: BTreeMap<String, BoxedUpstream>) -> Self {
        let catalog_generation = catalog.generation_handle();
        Self {
            catalog,
            upstreams,
            catalog_generation,
        }
    }

    pub fn catalog(&self) -> &ToolCatalog {
        &self.catalog
    }

    pub fn catalog_generation(&self) -> u64 {
        self.catalog_generation.load(Ordering::Relaxed)
    }

    pub fn active_namespaces(&self) -> BTreeSet<String> {
        self.upstreams.keys().cloned().collect()
    }

    pub fn catalog_mut(&mut self) -> &mut ToolCatalog {
        &mut self.catalog
    }

    pub fn insert_upstream(&mut self, namespace: String, upstream: BoxedUpstream) {
        self.upstreams.insert(namespace, upstream);
    }

    pub fn take_upstream(&mut self, namespace: &str) -> Option<BoxedUpstream> {
        // Removing from the router also removes all exposed tool names for that namespace.
        let upstream = self.upstreams.remove(namespace);
        self.catalog.remove_upstream(namespace);
        upstream
    }

    pub async fn remove_upstream(&mut self, namespace: &str) -> usize {
        let upstream = self.upstreams.remove(namespace);
        let removed_count = self.catalog.remove_upstream(namespace);
        if let Some(upstream) = upstream {
            if let Err(error) = upstream.shutdown().await {
                warn!(%namespace, error = %error, "upstream shutdown failed during reload");
            }
        }
        removed_count
    }

    pub fn call_target(&self, exposed_name: &str) -> Result<ToolCallTarget> {
        // Clients call names like "github_search"; upstreams still expect their original tool name.
        let mapping = self.catalog.resolve(exposed_name)?;
        let upstream = self
            .upstreams
            .get(&mapping.namespace)
            .cloned()
            .ok_or_else(|| McpleaseError::UnknownNamespace(mapping.namespace.clone()))?;

        Ok(ToolCallTarget {
            original_name: mapping.original_name,
            upstream,
        })
    }

    pub async fn call(&self, exposed_name: &str, arguments: Value) -> Result<Value> {
        let target = self.call_target(exposed_name)?;
        target
            .upstream
            .call_tool(&target.original_name, arguments)
            .await
    }

    pub async fn shutdown_all(&self) {
        for (namespace, upstream) in &self.upstreams {
            if let Err(error) = upstream.shutdown().await {
                warn!(%namespace, error = %error, "upstream shutdown failed");
            }
        }
    }
}
