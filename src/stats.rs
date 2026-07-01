use std::{path::Path, sync::mpsc, thread, time::Duration};

use rusqlite::{params, Connection};
use tracing::warn;

use crate::error::{McpleaseError, Result};

const STATS_CHANNEL_CAPACITY: usize = 1024;

#[derive(Debug, Clone)]
pub struct ToolCallEvent {
    pub called_at: String,
    pub client_name: String,
    pub tool_name: String,
    pub namespace: String,
    pub duration: Duration,
    pub success: bool,
    pub error_message: Option<String>,
}

pub struct StatsRecorder {
    sender: mpsc::SyncSender<ToolCallEvent>,
    worker: Option<thread::JoinHandle<()>>,
}

impl StatsRecorder {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| McpleaseError::StatsOpen {
                path: path.to_path_buf(),
                message: format!("failed to create parent directory: {source}"),
            })?;
        }

        let connection = Connection::open(path).map_err(|source| McpleaseError::StatsOpen {
            path: path.to_path_buf(),
            message: source.to_string(),
        })?;
        migrate(&connection).map_err(|source| McpleaseError::StatsOpen {
            path: path.to_path_buf(),
            message: source.to_string(),
        })?;

        let (sender, receiver) = mpsc::sync_channel(STATS_CHANNEL_CAPACITY);
        let db_path = path.to_path_buf();
        let worker = thread::spawn(move || {
            let Ok(connection) = Connection::open(&db_path) else {
                warn!(path = %db_path.display(), "stats worker failed to open database");
                return;
            };
            for event in receiver {
                if let Err(error) = insert_event(&connection, &event) {
                    warn!(%error, "failed to record tool call stats");
                }
            }
        });

        Ok(Self {
            sender,
            worker: Some(worker),
        })
    }

    pub fn sender(&self) -> mpsc::SyncSender<ToolCallEvent> {
        self.sender.clone()
    }

    pub fn record(&self, event: ToolCallEvent) {
        if let Err(error) = self.sender.try_send(event) {
            warn!(%error, "dropping tool call stats event");
        }
    }

    pub fn shutdown(mut self) {
        drop(self.sender);
        if let Some(worker) = self.worker.take() {
            if let Err(error) = worker.join() {
                warn!(?error, "stats worker panicked");
            }
        }
    }
}

fn migrate(connection: &Connection) -> rusqlite::Result<()> {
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
        CREATE INDEX IF NOT EXISTS idx_tool_calls_tool_name ON tool_calls(tool_name);",
    )
}

fn insert_event(connection: &Connection, event: &ToolCallEvent) -> rusqlite::Result<()> {
    connection.execute(
        "INSERT INTO tool_calls (
            called_at,
            client_name,
            tool_name,
            namespace,
            duration_ms,
            success,
            error_message
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            event.called_at,
            event.client_name,
            event.tool_name,
            event.namespace,
            event.duration.as_millis() as i64,
            if event.success { 1 } else { 0 },
            event.error_message,
        ],
    )?;
    Ok(())
}

pub fn format_called_at(timestamp: time::OffsetDateTime) -> String {
    timestamp
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| timestamp.unix_timestamp().to_string())
}
