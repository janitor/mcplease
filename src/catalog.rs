use std::collections::BTreeMap;

use crate::{
    error::{McpleaseError, Result},
    mcp::Tool,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolMapping {
    pub namespace: String,
    pub original_name: String,
}

#[derive(Debug, Default, Clone)]
pub struct ToolCatalog {
    exposed: BTreeMap<String, Tool>,
    mappings: BTreeMap<String, ToolMapping>,
}

impl ToolCatalog {
    pub fn add_upstream_tools(&mut self, namespace: &str, tools: Vec<Tool>) -> Result<()> {
        for mut tool in tools {
            let original_name = tool.name.clone();
            let exposed_name = format!("{namespace}_{original_name}");
            tool.name = exposed_name.clone();

            self.exposed.insert(exposed_name.clone(), tool);
            self.mappings.insert(
                exposed_name,
                ToolMapping {
                    namespace: namespace.to_string(),
                    original_name,
                },
            );
        }

        Ok(())
    }

    pub fn list_tools(&self) -> Vec<Tool> {
        self.exposed.values().cloned().collect()
    }

    pub fn resolve(&self, exposed_name: &str) -> Result<ToolMapping> {
        self.mappings
            .get(exposed_name)
            .cloned()
            .ok_or_else(|| McpleaseError::UnknownTool(exposed_name.to_string()))
    }
}
