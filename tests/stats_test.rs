use std::time::Duration;

use mcplease::stats::{StatsRecorder, ToolCallEvent};
use tempfile::NamedTempFile;

#[test]
fn recorder_persists_tool_call_event() {
    let file = NamedTempFile::new().unwrap();
    let path = file.path().to_path_buf();

    let recorder = StatsRecorder::open(&path).unwrap();
    recorder.record(ToolCallEvent {
        called_at: "2026-07-01T12:00:00Z".to_string(),
        client_name: "cursor".to_string(),
        tool_name: "github_search".to_string(),
        namespace: "github".to_string(),
        duration: Duration::from_millis(42),
        success: true,
        error_message: None,
    });
    recorder.shutdown();

    let conn = rusqlite::Connection::open(&path).unwrap();
    let (client, tool, namespace, duration_ms, success): (String, String, String, i64, i64) = conn
        .query_row(
            "SELECT client_name, tool_name, namespace, duration_ms, success FROM tool_calls",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .unwrap();

    assert_eq!(client, "cursor");
    assert_eq!(tool, "github_search");
    assert_eq!(namespace, "github");
    assert_eq!(duration_ms, 42);
    assert_eq!(success, 1);
}
