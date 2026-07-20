use std::path::Path;

use rusqlite::Connection;

use crate::error::{McpleaseError, Result};

pub fn open_database(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        // The database path may live under ~/.config, so create parents before opening SQLite.
        std::fs::create_dir_all(parent).map_err(|source| McpleaseError::StorageOpen {
            path: path.to_path_buf(),
            message: format!("failed to create parent directory: {source}"),
        })?;
    }

    let connection = Connection::open(path).map_err(|source| McpleaseError::StorageOpen {
        path: path.to_path_buf(),
        message: source.to_string(),
    })?;
    migrate(&connection).map_err(|source| McpleaseError::StorageOpen {
        path: path.to_path_buf(),
        message: source.to_string(),
    })?;
    Ok(connection)
}

pub fn migrate(connection: &Connection) -> rusqlite::Result<()> {
    // Migrations are idempotent: startup can safely call this every time.
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS tool_calls (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            called_at TEXT NOT NULL,
            client_name TEXT NOT NULL,
            tool_name TEXT NOT NULL,
            namespace TEXT NOT NULL,
            duration_ms INTEGER NOT NULL,
            success INTEGER NOT NULL,
            error_message TEXT
        );
        CREATE INDEX IF NOT EXISTS idx_tool_calls_called_at ON tool_calls(called_at);
        CREATE INDEX IF NOT EXISTS idx_tool_calls_client_name ON tool_calls(client_name);
        CREATE INDEX IF NOT EXISTS idx_tool_calls_tool_name ON tool_calls(tool_name);

        CREATE TABLE IF NOT EXISTS oauth_clients (
            authorization_server TEXT PRIMARY KEY,
            client_id TEXT NOT NULL,
            client_secret TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS oauth_tokens (
            namespace TEXT NOT NULL,
            resource_uri TEXT NOT NULL,
            authorization_server TEXT NOT NULL,
            access_token TEXT NOT NULL,
            refresh_token TEXT,
            token_type TEXT NOT NULL,
            scope TEXT,
            expires_at TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            PRIMARY KEY(namespace, resource_uri)
        );

        CREATE TABLE IF NOT EXISTS known_tools (
            namespace TEXT NOT NULL,
            original_name TEXT NOT NULL,
            exposed_name TEXT NOT NULL UNIQUE,
            description TEXT,
            input_schema TEXT NOT NULL,
            present INTEGER NOT NULL DEFAULT 1,
            last_seen_at TEXT NOT NULL,
            PRIMARY KEY(namespace, original_name)
        );
        CREATE INDEX IF NOT EXISTS idx_known_tools_exposed_name ON known_tools(exposed_name);
        CREATE INDEX IF NOT EXISTS idx_known_tools_namespace ON known_tools(namespace);

        CREATE TABLE IF NOT EXISTS disabled_tools (
            exposed_name TEXT PRIMARY KEY,
            disabled_at TEXT NOT NULL
        );

        CREATE VIRTUAL TABLE IF NOT EXISTS tool_search_fts USING fts5(
            exposed_name UNINDEXED,
            namespace,
            original_name,
            title,
            description,
            schema_text,
            tokenize = 'unicode61'
        );",
    )?;

    if !table_has_column(connection, "known_tools", "annotations")? {
        connection.execute("ALTER TABLE known_tools ADD COLUMN annotations TEXT", [])?;
    }
    if !table_has_column(connection, "known_tools", "present")? {
        connection.execute(
            "ALTER TABLE known_tools ADD COLUMN present INTEGER NOT NULL DEFAULT 1",
            [],
        )?;
    }

    Ok(())
}

fn table_has_column(
    connection: &Connection,
    table_name: &str,
    column_name: &str,
) -> rusqlite::Result<bool> {
    let mut statement = connection.prepare(&format!("PRAGMA table_info({table_name})"))?;
    let columns = statement.query_map([], |row| row.get::<_, String>(1))?;
    for column in columns {
        if column? == column_name {
            return Ok(true);
        }
    }
    Ok(false)
}
