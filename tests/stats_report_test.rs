use std::time::Duration;

use mcplease::stats::{
    open_readonly, period_start_last_7_days, period_start_today, period_start_today_at,
    query_usage, render_usage_report, usage_sections, StatsRecorder, ToolCallEvent,
};
use tempfile::NamedTempFile;
use time::{Date, Month, PrimitiveDateTime, Time, UtcOffset};

fn seed_events(path: &std::path::Path) {
    let recorder = StatsRecorder::open(path).unwrap();
    let today = period_start_today();
    let three_days_ago = mcplease::stats::format_called_at(
        time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc())
            - time::Duration::days(3),
    );
    let ten_days_ago = mcplease::stats::format_called_at(
        time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc())
            - time::Duration::days(10),
    );

    for (called_at, client, tool) in [
        (today.as_str(), "cursor", "github_search"),
        (today.as_str(), "cursor", "tavily_search"),
        (three_days_ago.as_str(), "claude", "github_search"),
        (ten_days_ago.as_str(), "cursor", "github_search"),
    ] {
        recorder.record(ToolCallEvent {
            called_at: called_at.to_string(),
            client_name: client.to_string(),
            tool_name: tool.to_string(),
            namespace: tool.split_once('_').unwrap_or(("", tool)).0.to_string(),
            duration: Duration::from_millis(10),
            success: true,
            error_message: None,
        });
    }
    recorder.shutdown();
}

#[test]
fn query_usage_filters_by_period() {
    let file = NamedTempFile::new().unwrap();
    seed_events(file.path());

    let connection = open_readonly(file.path()).unwrap();
    let all_time = query_usage(&connection, None).unwrap();
    let today = query_usage(&connection, Some(&period_start_today())).unwrap();
    let last_week = query_usage(&connection, Some(&period_start_last_7_days())).unwrap();

    assert_eq!(all_time.iter().map(|row| row.calls).sum::<u64>(), 4);
    assert_eq!(today.iter().map(|row| row.calls).sum::<u64>(), 2);
    assert_eq!(last_week.iter().map(|row| row.calls).sum::<u64>(), 3);
}

#[test]
fn render_usage_report_includes_all_sections() {
    let file = NamedTempFile::new().unwrap();
    seed_events(file.path());

    let connection = open_readonly(file.path()).unwrap();
    let report = render_usage_report(&usage_sections(&connection).unwrap());

    assert!(report.contains("Today ("));
    assert!(report.contains("Last 7 days"));
    assert!(report.contains("All time"));
    assert!(report.contains("CLIENT"));
    assert!(report.contains("github_search"));
}

#[test]
fn today_period_uses_local_midnight_in_utc_for_stored_utc_timestamps() {
    let file = NamedTempFile::new().unwrap();
    let recorder = StatsRecorder::open(file.path()).unwrap();
    recorder.record(ToolCallEvent {
        called_at: "2026-06-30T22:30:00Z".to_string(),
        client_name: "cursor".to_string(),
        tool_name: "github_search".to_string(),
        namespace: "github".to_string(),
        duration: Duration::from_millis(10),
        success: true,
        error_message: None,
    });
    recorder.shutdown();

    let warsaw_noon = PrimitiveDateTime::new(
        Date::from_calendar_date(2026, Month::July, 1).unwrap(),
        Time::from_hms(12, 0, 0).unwrap(),
    )
    .assume_offset(UtcOffset::from_hms(2, 0, 0).unwrap());
    let connection = open_readonly(file.path()).unwrap();
    let today = query_usage(&connection, Some(&period_start_today_at(warsaw_noon))).unwrap();

    assert_eq!(today.iter().map(|row| row.calls).sum::<u64>(), 1);
}

#[test]
fn open_readonly_does_not_try_to_migrate_existing_stats_database() {
    let file = NamedTempFile::new().unwrap();
    let connection = rusqlite::Connection::open(file.path()).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE tool_calls (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                called_at TEXT NOT NULL,
                client_name TEXT NOT NULL,
                tool_name TEXT NOT NULL,
                namespace TEXT NOT NULL,
                duration_ms INTEGER NOT NULL,
                success INTEGER NOT NULL,
                error_message TEXT
            );
            INSERT INTO tool_calls (
                called_at,
                client_name,
                tool_name,
                namespace,
                duration_ms,
                success,
                error_message
            ) VALUES (
                '2026-07-01T12:00:00Z',
                'cursor',
                'github_search',
                'github',
                10,
                1,
                NULL
            );",
        )
        .unwrap();
    drop(connection);

    let readonly = open_readonly(file.path()).unwrap();
    let rows = query_usage(&readonly, None).unwrap();

    assert_eq!(rows.iter().map(|row| row.calls).sum::<u64>(), 1);
}
