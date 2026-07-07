use std::path::PathBuf;

use rusqlite::{params, Connection};
use serde_json::Value;

use crate::{
    error::{McpleaseError, Result},
    storage::open_database,
};

#[derive(Debug, Clone, PartialEq)]
pub struct ToolSearchDocument {
    pub exposed_name: String,
    pub namespace: String,
    pub original_name: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub input_schema: Value,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ToolSearchHit {
    pub exposed_name: String,
    pub namespace: String,
    pub original_name: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub score: f64,
}

pub trait ToolSearchIndex: Send + Sync {
    fn rebuild(&self, documents: &[ToolSearchDocument]) -> Result<()>;
    fn search(&self, query: &str, limit: usize) -> Result<Vec<ToolSearchHit>>;
}

#[derive(Debug, Clone)]
pub struct SqliteFtsToolSearchIndex {
    path: PathBuf,
}

impl SqliteFtsToolSearchIndex {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn connection(&self) -> Result<Connection> {
        open_database(&self.path)
    }
}

impl ToolSearchIndex for SqliteFtsToolSearchIndex {
    fn rebuild(&self, documents: &[ToolSearchDocument]) -> Result<()> {
        let mut connection = self.connection()?;
        let transaction = connection.transaction().map_err(storage_query_error)?;
        transaction
            .execute("DELETE FROM tool_search_fts", [])
            .map_err(storage_query_error)?;
        for document in documents {
            let schema_text = schema_search_text(&document.input_schema);
            transaction
                .execute(
                    "INSERT INTO tool_search_fts (
                        exposed_name, namespace, original_name, title, description, schema_text
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        document.exposed_name,
                        document.namespace,
                        document.original_name,
                        document.title,
                        document.description,
                        schema_text
                    ],
                )
                .map_err(storage_query_error)?;
        }
        transaction.commit().map_err(storage_query_error)
    }

    fn search(&self, query: &str, limit: usize) -> Result<Vec<ToolSearchHit>> {
        let query = normalize_fts_query(query);
        if query.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }

        let connection = self.connection()?;
        let mut statement = connection
            .prepare(
                "SELECT
                    exposed_name,
                    namespace,
                    original_name,
                    title,
                    description,
                    bm25(tool_search_fts) AS score
                FROM tool_search_fts
                WHERE tool_search_fts MATCH ?1
                ORDER BY score
                LIMIT ?2",
            )
            .map_err(storage_query_error)?;
        let rows = statement
            .query_map(params![query, limit as i64], |row| {
                Ok(ToolSearchHit {
                    exposed_name: row.get(0)?,
                    namespace: row.get(1)?,
                    original_name: row.get(2)?,
                    title: row.get(3)?,
                    description: row.get(4)?,
                    score: row.get(5)?,
                })
            })
            .map_err(storage_query_error)?;

        let mut hits = Vec::new();
        for row in rows {
            hits.push(row.map_err(storage_query_error)?);
        }
        Ok(hits)
    }
}

pub fn rebuild_tool_search_index(
    index: &dyn ToolSearchIndex,
    documents: &[ToolSearchDocument],
) -> Result<()> {
    index.rebuild(documents)
}

fn normalize_fts_query(query: &str) -> String {
    query
        .split(|character: char| {
            !character.is_alphanumeric() && character != '_' && character != '-'
        })
        .filter(|term| !term.is_empty())
        .map(|term| format!("\"{}\"", term.replace('"', "")))
        .collect::<Vec<_>>()
        .join(" OR ")
}

fn schema_search_text(value: &Value) -> String {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => String::new(),
        Value::String(value) => value.clone(),
        Value::Array(values) => values
            .iter()
            .map(schema_search_text)
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
        Value::Object(map) => map
            .iter()
            .flat_map(|(key, value)| [key.clone(), schema_search_text(value)])
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn storage_query_error(source: rusqlite::Error) -> McpleaseError {
    McpleaseError::StorageQuery {
        message: source.to_string(),
    }
}
