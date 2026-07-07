use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

use regex::Regex;

use crate::{
    error::{McpleaseError, Result},
    mcp::Tool,
    tool_search::ToolSearchDocument,
};

pub fn rewrite_tool_references(
    description: &str,
    namespace: &str,
    tool_names: &[String],
) -> String {
    let mut names: Vec<&str> = tool_names.iter().map(String::as_str).collect();
    // Replace longer names first so "search_repositories" is handled before "search".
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

#[derive(Debug, Clone)]
pub struct ToolCatalog {
    exposed: BTreeMap<String, Tool>,
    mappings: BTreeMap<String, ToolMapping>,
    generation: Arc<AtomicU64>,
}

impl Default for ToolCatalog {
    fn default() -> Self {
        Self {
            exposed: BTreeMap::new(),
            mappings: BTreeMap::new(),
            generation: Arc::new(AtomicU64::new(1)),
        }
    }
}

pub fn expose_upstream_tools(namespace: &str, tools: Vec<Tool>) -> Vec<(String, Tool)> {
    let original_names: Vec<String> = tools.iter().map(|tool| tool.name.clone()).collect();

    tools
        .into_iter()
        .map(|mut tool| {
            let original_name = tool.name.clone();
            // Namespacing avoids collisions when multiple upstreams export a tool with the same name.
            tool.name = format!("{namespace}_{original_name}");

            if let Some(description) = tool.description.take() {
                // Tool descriptions may mention sibling tools by name; rewrite those references too.
                tool.description = Some(rewrite_tool_references(
                    &description,
                    namespace,
                    &original_names,
                ));
            }

            (original_name, tool)
        })
        .collect()
}

impl ToolCatalog {
    pub fn generation_handle(&self) -> Arc<AtomicU64> {
        self.generation.clone()
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    fn bump_generation(&self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
    }

    pub fn add_upstream_tools(&mut self, namespace: &str, tools: Vec<Tool>) -> Result<()> {
        for (original_name, tool) in expose_upstream_tools(namespace, tools) {
            let exposed_name = tool.name.clone();
            self.exposed.insert(exposed_name.clone(), tool);
            self.mappings.insert(
                exposed_name,
                ToolMapping {
                    namespace: namespace.to_string(),
                    original_name,
                },
            );
        }

        self.bump_generation();
        Ok(())
    }

    pub fn list_tools(&self) -> Vec<Tool> {
        self.exposed.values().cloned().collect()
    }

    pub fn search_documents(&self) -> Vec<ToolSearchDocument> {
        self.exposed
            .iter()
            .filter_map(|(exposed_name, tool)| {
                let mapping = self.mappings.get(exposed_name)?;
                Some(ToolSearchDocument {
                    exposed_name: exposed_name.clone(),
                    namespace: mapping.namespace.clone(),
                    original_name: mapping.original_name.clone(),
                    title: tool.title.clone(),
                    description: tool.description.clone(),
                    input_schema: tool.input_schema.clone(),
                })
            })
            .collect()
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

        if !keys.is_empty() {
            self.bump_generation();
        }

        keys.len()
    }
}
