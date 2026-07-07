use mcplease::storage::open_database;
use tempfile::NamedTempFile;

#[test]
fn open_database_runs_shared_migrations() {
    let file = NamedTempFile::new().unwrap();

    let connection = open_database(file.path()).unwrap();

    let tool_calls_count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'tool_calls'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let oauth_tokens_count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'oauth_tokens'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let known_tools_count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'known_tools'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let disabled_tools_count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'disabled_tools'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let tool_search_fts_count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'tool_search_fts'",
            [],
            |row| row.get(0),
        )
        .unwrap();

    assert_eq!(tool_calls_count, 1);
    assert_eq!(oauth_tokens_count, 1);
    assert_eq!(known_tools_count, 1);
    assert_eq!(disabled_tools_count, 1);
    assert_eq!(tool_search_fts_count, 1);
}
