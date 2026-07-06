use std::collections::BTreeSet;

use rusqlite::{params, Connection, OptionalExtension};
use time::OffsetDateTime;

use crate::{
    error::{McpleaseError, Result},
    mcp::Tool,
    stats::format_called_at,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolRow {
    pub namespace: String,
    pub original_name: String,
    pub exposed_name: String,
    pub description: Option<String>,
    pub disabled: bool,
}

pub fn record_known_tools<I>(connection: &Connection, namespace: &str, tools: I) -> Result<()>
where
    I: IntoIterator<Item = (String, Tool)>,
{
    let now = format_called_at(OffsetDateTime::now_utc());
    for (original_name, tool) in tools {
        // Store the schema as JSON text so SQLite can keep the original MCP shape.
        let input_schema = serde_json::to_string(&tool.input_schema)
            .map_err(|source| McpleaseError::InvalidConfig(source.to_string()))?;
        connection
            .execute(
                "INSERT INTO known_tools (
                    namespace, original_name, exposed_name, description, input_schema, last_seen_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                ON CONFLICT(namespace, original_name) DO UPDATE SET
                    exposed_name = excluded.exposed_name,
                    description = excluded.description,
                    input_schema = excluded.input_schema,
                    last_seen_at = excluded.last_seen_at",
                params![
                    namespace,
                    original_name,
                    tool.name,
                    tool.description,
                    input_schema,
                    now
                ],
            )
            .map_err(storage_query_error)?;
    }
    Ok(())
}

pub fn disabled_tool_names(connection: &Connection) -> Result<BTreeSet<String>> {
    let mut statement = connection
        .prepare("SELECT exposed_name FROM disabled_tools ORDER BY exposed_name")
        .map_err(storage_query_error)?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(storage_query_error)?;

    let mut names = BTreeSet::new();
    for row in rows {
        names.insert(row.map_err(storage_query_error)?);
    }
    Ok(names)
}

pub fn is_tool_disabled(connection: &Connection, exposed_name: &str) -> Result<bool> {
    let value: Option<i64> = connection
        .query_row(
            "SELECT 1 FROM disabled_tools WHERE exposed_name = ?1",
            [exposed_name],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_query_error)?;
    Ok(value.is_some())
}

pub fn set_tool_disabled(
    connection: &Connection,
    exposed_name: &str,
    disabled: bool,
) -> Result<()> {
    if disabled {
        // Disabled tools are tracked by exposed name because that is what clients call.
        let now = format_called_at(OffsetDateTime::now_utc());
        connection
            .execute(
                "INSERT OR REPLACE INTO disabled_tools (exposed_name, disabled_at)
                VALUES (?1, ?2)",
                params![exposed_name, now],
            )
            .map_err(storage_query_error)?;
    } else {
        connection
            .execute(
                "DELETE FROM disabled_tools WHERE exposed_name = ?1",
                [exposed_name],
            )
            .map_err(storage_query_error)?;
    }
    Ok(())
}

pub fn list_tool_rows(connection: &Connection) -> Result<Vec<ToolRow>> {
    let mut statement = connection
        .prepare(
            // LEFT JOIN keeps enabled tools in the result while marking disabled ones.
            "SELECT
                known_tools.namespace,
                known_tools.original_name,
                known_tools.exposed_name,
                known_tools.description,
                disabled_tools.exposed_name IS NOT NULL AS disabled
            FROM known_tools
            LEFT JOIN disabled_tools
                ON disabled_tools.exposed_name = known_tools.exposed_name
            ORDER BY known_tools.namespace, known_tools.exposed_name",
        )
        .map_err(storage_query_error)?;

    let rows = statement
        .query_map([], |row| {
            Ok(ToolRow {
                namespace: row.get(0)?,
                original_name: row.get(1)?,
                exposed_name: row.get(2)?,
                description: row.get(3)?,
                disabled: row.get::<_, i64>(4)? != 0,
            })
        })
        .map_err(storage_query_error)?;

    let mut output = Vec::new();
    for row in rows {
        output.push(row.map_err(storage_query_error)?);
    }
    Ok(output)
}

fn storage_query_error(source: rusqlite::Error) -> McpleaseError {
    McpleaseError::StorageQuery {
        message: source.to_string(),
    }
}
