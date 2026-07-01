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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolUsageRow {
    pub client_name: String,
    pub tool_name: String,
    pub calls: u64,
    pub successes: u64,
    pub avg_duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageSection {
    pub title: String,
    pub rows: Vec<ToolUsageRow>,
}

pub fn open_readonly(path: &Path) -> Result<Connection> {
    if !path.exists() {
        return Err(McpleaseError::StatsOpen {
            path: path.to_path_buf(),
            message: "stats database does not exist".to_string(),
        });
    }

    let connection = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|source| McpleaseError::StatsOpen {
            path: path.to_path_buf(),
            message: source.to_string(),
        })?;
    Ok(connection)
}

pub fn query_usage(connection: &Connection, since: Option<&str>) -> Result<Vec<ToolUsageRow>> {
    let mut sql = String::from(
        "SELECT client_name, tool_name, COUNT(*) AS calls,
                SUM(CASE WHEN success = 1 THEN 1 ELSE 0 END) AS successes,
                CAST(AVG(duration_ms) AS INTEGER) AS avg_duration_ms
         FROM tool_calls",
    );
    if since.is_some() {
        sql.push_str(" WHERE called_at >= ?1");
    }
    sql.push_str(
        " GROUP BY client_name, tool_name
          ORDER BY calls DESC, client_name ASC, tool_name ASC",
    );

    let mut statement = connection
        .prepare(&sql)
        .map_err(|source| McpleaseError::StatsQuery {
            message: source.to_string(),
        })?;

    let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<ToolUsageRow> {
        Ok(ToolUsageRow {
            client_name: row.get(0)?,
            tool_name: row.get(1)?,
            calls: row.get::<_, i64>(2)? as u64,
            successes: row.get::<_, i64>(3)? as u64,
            avg_duration_ms: row.get::<_, i64>(4)? as u64,
        })
    };

    let rows = if let Some(since) = since {
        statement
            .query_map([since], map_row)
            .map_err(|source| McpleaseError::StatsQuery {
                message: source.to_string(),
            })?
    } else {
        statement
            .query_map([], map_row)
            .map_err(|source| McpleaseError::StatsQuery {
                message: source.to_string(),
            })?
    };

    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|source| McpleaseError::StatsQuery {
            message: source.to_string(),
        })
}

pub fn usage_sections(connection: &Connection) -> Result<Vec<UsageSection>> {
    Ok(vec![
        UsageSection {
            title: format!("Today ({})", local_today_label()),
            rows: query_usage(connection, Some(&period_start_today()))?,
        },
        UsageSection {
            title: "Last 7 days".to_string(),
            rows: query_usage(connection, Some(&period_start_last_7_days()))?,
        },
        UsageSection {
            title: "All time".to_string(),
            rows: query_usage(connection, None)?,
        },
    ])
}

pub fn render_usage_report(sections: &[UsageSection]) -> String {
    let mut output = String::from("Tool usage\n\n");
    for section in sections {
        output.push_str(&section.title);
        output.push('\n');
        output.push_str(&render_table(&section.rows));
        output.push('\n');
    }
    output
}

fn render_table(rows: &[ToolUsageRow]) -> String {
    if rows.is_empty() {
        return "  (no calls)\n".to_string();
    }

    let client_width = rows
        .iter()
        .map(|row| row.client_name.chars().count())
        .max()
        .unwrap_or(6)
        .max("CLIENT".len());
    let tool_width = rows
        .iter()
        .map(|row| row.tool_name.chars().count())
        .max()
        .unwrap_or(4)
        .max("TOOL".len());

    let mut output = format!(
        "  {:client_width$}  {:tool_width$}  {:>5}  {:>5}  {:>6}\n",
        "CLIENT",
        "TOOL",
        "CALLS",
        "OK",
        "AVG MS",
        client_width = client_width,
        tool_width = tool_width,
    );
    for row in rows {
        output.push_str(&format!(
            "  {:client_width$}  {:tool_width$}  {:>5}  {:>5}  {:>6}\n",
            row.client_name,
            row.tool_name,
            row.calls,
            row.successes,
            row.avg_duration_ms,
            client_width = client_width,
            tool_width = tool_width,
        ));
    }
    output
}

fn local_today_label() -> String {
    let date = now_local().date();
    format!(
        "{:04}-{:02}-{:02}",
        date.year(),
        u8::from(date.month()),
        date.day()
    )
}

pub fn period_start_today() -> String {
    period_start_today_at(now_local())
}

pub fn period_start_last_7_days() -> String {
    format_called_at((now_local() - time::Duration::days(7)).to_offset(time::UtcOffset::UTC))
}

pub fn period_start_today_at(now: time::OffsetDateTime) -> String {
    format_called_at(
        now.replace_time(time::Time::MIDNIGHT)
            .to_offset(time::UtcOffset::UTC),
    )
}

fn now_local() -> time::OffsetDateTime {
    time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc())
}
