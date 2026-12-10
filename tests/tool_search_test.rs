use mcplease::{
    storage::open_database,
    tool_policy::set_tool_disabled,
    tool_search::{
        rebuild_tool_search_index, SqliteFtsToolSearchIndex, ToolSearchDocument, ToolSearchIndex,
    },
};
use serde_json::json;
use tempfile::NamedTempFile;

fn doc(name: &str, description: &str) -> ToolSearchDocument {
    ToolSearchDocument {
        exposed_name: name.to_string(),
        namespace: name.split_once('_').unwrap().0.to_string(),
        original_name: name.split_once('_').unwrap().1.to_string(),
        title: None,
        description: Some(description.to_string()),
        input_schema: json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Search query text"
                }
            }
        }),
    }
}

#[test]
fn sqlite_fts_index_returns_bm25_ranked_tools() {
    let file = NamedTempFile::new().unwrap();
    let connection = open_database(file.path()).unwrap();
    drop(connection);

    let index = SqliteFtsToolSearchIndex::new(file.path().to_path_buf());
    index
        .rebuild(&[
            doc(
                "github_search_repositories",
                "Search GitHub repositories by query",
            ),
            doc("slack_send_message", "Send a message to a Slack channel"),
        ])
        .unwrap();

    let hits = index
        .search(Some("github repository search"), None, 5)
        .unwrap();

    assert_eq!(hits[0].exposed_name, "github_search_repositories");
    assert_eq!(hits[0].namespace, "github");
    assert!(hits[0].score.is_finite());
}

#[test]
fn rebuild_tool_search_index_replaces_old_documents() {
    let file = NamedTempFile::new().unwrap();
    let connection = open_database(file.path()).unwrap();
    drop(connection);

    let index = SqliteFtsToolSearchIndex::new(file.path().to_path_buf());
    rebuild_tool_search_index(
        &index,
        &[doc(
            "github_search_repositories",
            "Search GitHub repositories",
        )],
    )
    .unwrap();
    rebuild_tool_search_index(&index, &[doc("slack_send_message", "Send Slack messages")]).unwrap();

    assert!(index.search(Some("github"), None, 5).unwrap().is_empty());
    assert_eq!(
        index.search(Some("slack"), None, 5).unwrap()[0].exposed_name,
        "slack_send_message"
    );
}

#[test]
fn sqlite_fts_index_filters_by_upstream_without_query() {
    let file = NamedTempFile::new().unwrap();
    let connection = open_database(file.path()).unwrap();
    drop(connection);

    let index = SqliteFtsToolSearchIndex::new(file.path().to_path_buf());
    index
        .rebuild(&[
            doc(
                "github_search_repositories",
                "Search GitHub repositories by query",
            ),
            doc("github_create_issue", "Create a GitHub issue"),
            doc("slack_send_message", "Send a message to a Slack channel"),
        ])
        .unwrap();

    let hits = index.search(None, Some("github"), 5).unwrap();

    assert_eq!(
        hits.iter()
            .map(|hit| hit.exposed_name.as_str())
            .collect::<Vec<_>>(),
        vec!["github_create_issue", "github_search_repositories"]
    );
}

#[test]
fn sqlite_fts_index_filters_query_by_upstream() {
    let file = NamedTempFile::new().unwrap();
    let connection = open_database(file.path()).unwrap();
    drop(connection);

    let index = SqliteFtsToolSearchIndex::new(file.path().to_path_buf());
    index
        .rebuild(&[
            doc("github_send_message", "Send a GitHub issue message"),
            doc("slack_send_message", "Send a Slack channel message"),
        ])
        .unwrap();

    let hits = index
        .search(Some("send message"), Some("slack"), 5)
        .unwrap();

    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].exposed_name, "slack_send_message");
}

#[test]
fn disabled_tools_are_not_found_and_take_no_place_in_the_limit() {
    let file = NamedTempFile::new().unwrap();
    let index = SqliteFtsToolSearchIndex::new(file.path().to_path_buf());
    index
        .rebuild(&[
            doc("github_a", "Search repositories"),
            doc("github_b", "Search repositories"),
        ])
        .unwrap();
    let connection = open_database(file.path()).unwrap();
    let find = |query, upstream| -> Vec<String> {
        let hits = index.search(query, upstream, 1).unwrap();
        hits.into_iter().map(|hit| hit.exposed_name).collect()
    };
    let searches = [
        (Some("repositories"), None),
        (Some("repositories"), Some("github")),
        (None, Some("github")),
    ];

    set_tool_disabled(&connection, "github_a", true).unwrap();
    for (query, upstream) in searches {
        assert_eq!(
            find(query, upstream),
            ["github_b"],
            "{query:?} {upstream:?}"
        );
    }

    // Both without a rebuild of the index.
    set_tool_disabled(&connection, "github_a", false).unwrap();
    set_tool_disabled(&connection, "github_b", true).unwrap();
    for (query, upstream) in searches {
        assert_eq!(
            find(query, upstream),
            ["github_a"],
            "{query:?} {upstream:?}"
        );
    }
}
