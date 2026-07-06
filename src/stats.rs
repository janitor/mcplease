use std::{path::Path, sync::mpsc, thread, time::Duration};

use rusqlite::{params, Connection};
use tracing::warn;

use crate::{error::Result, storage};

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
        let connection = storage::open_database(path)?;
        drop(connection);

        // A dedicated OS thread is simple here because rusqlite is synchronous.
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
        // Dropping the sender closes the channel, which lets the worker finish its loop.
        drop(self.sender);
        if let Some(worker) = self.worker.take() {
            if let Err(error) = worker.join() {
                warn!(?error, "stats worker panicked");
            }
        }
    }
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
