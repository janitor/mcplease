use std::collections::BTreeMap;

use regex::Regex;

use crate::{
    error::{McpleaseError, Result},
    mcp::Tool,
};

pub fn rewrite_tool_references(
    description: &str,
    namespace: &str,
    tool_names: &[String],
) -> String {
    let mut names: Vec<&str> = tool_names.iter().map(String::as_str).collect();
    names.sort_by_key(|name| std::cmp::Reverse(name.len()));

    let mut output = description.to_string();
    for name in names {
        let exposed = format!("{namespace}_{name}");
        let escaped = regex::escape(name);

        output = output.replace(&format!("`{name}`"), &format!("`{exposed}`"));
        output = output.replace(&format!("\"{name}\""), &format!("\"{exposed}\""));
        output = output.replace(&format!("'{name}'"), &format!("'{exposed}'"));

        let bare = Regex::new(&format!(r"\b{escaped}\b")).expect("valid tool-name regex");
        output = bare.replace_all(&output, exposed.as_str()).into_owned();
    }

    output
}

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
        let original_names: Vec<String> = tools.iter().map(|tool| tool.name.clone()).collect();

        for mut tool in tools {
            let original_name = tool.name.clone();
            let exposed_name = format!("{namespace}_{original_name}");
            tool.name = exposed_name.clone();

            if let Some(description) = tool.description.take() {
                tool.description = Some(rewrite_tool_references(
                    &description,
                    namespace,
                    &original_names,
                ));
            }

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

    pub fn remove_upstream(&mut self, namespace: &str) -> usize {
        let prefix = format!("{namespace}_");
        let keys: Vec<String> = self
            .mappings
            .keys()
            .filter(|name| name.starts_with(&prefix))
            .cloned()
            .collect();

        for key in &keys {
            self.exposed.remove(key);
            self.mappings.remove(key);
        }

        keys.len()
    }
}
