use std::collections::BTreeMap;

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

    pub async fn call(&self, exposed_name: &str, arguments: Value) -> Result<Value> {
        let (namespace, _) = exposed_name
            .split_once('.')
            .ok_or_else(|| McpleaseError::InvalidToolName(exposed_name.to_string()))?;

        let mapping = self.catalog.resolve(exposed_name)?;
        let upstream = self
            .upstreams
            .get(namespace)
            .ok_or_else(|| McpleaseError::UnknownNamespace(namespace.to_string()))?;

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
