use std::collections::{BTreeMap, BTreeSet};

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
}

impl ToolRouter {
    pub fn new(catalog: ToolCatalog, upstreams: BTreeMap<String, BoxedUpstream>) -> Self {
        Self { catalog, upstreams }
    }

    pub fn catalog(&self) -> &ToolCatalog {
        &self.catalog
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

    pub async fn remove_upstream(&mut self, namespace: &str) -> usize {
        if let Some(upstream) = self.upstreams.remove(namespace) {
            if let Err(error) = upstream.shutdown().await {
                warn!(%namespace, error = %error, "upstream shutdown failed during reload");
            }
        }
        self.catalog.remove_upstream(namespace)
    }

    pub async fn call(&self, exposed_name: &str, arguments: Value) -> Result<Value> {
        let mapping = self.catalog.resolve(exposed_name)?;
        let upstream = self
            .upstreams
            .get(&mapping.namespace)
            .ok_or_else(|| McpleaseError::UnknownNamespace(mapping.namespace.clone()))?;

        upstream.call_tool(&mapping.original_name, arguments).await
    }

    pub async fn shutdown_all(&self) {
        for (namespace, upstream) in &self.upstreams {
            if let Err(error) = upstream.shutdown().await {
                warn!(%namespace, error = %error, "upstream shutdown failed");
            }
        }
    }
}
