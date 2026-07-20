use std::process::Command;

use mcplease::{
    storage::open_database,
    tool_search::{SqliteFtsToolSearchIndex, ToolSearchDocument, ToolSearchIndex},
};
use serde_json::{json, Value};

#[test]
fn stats_is_not_a_cli_subcommand() {
    let output = Command::new(env!("CARGO_BIN_EXE_mcplease"))
        .arg("stats")
        .arg("--help")
        .output()
        .expect("failed to run mcplease");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("unrecognized subcommand 'stats'"));
}

#[test]
fn call_tool_search_prints_index_hits_as_json() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.yaml");
    let storage_path = temp.path().join("mcplease.db");
    std::fs::write(
        &config_path,
        format!(
            r#"
version: 1
server:
  listen: 127.0.0.1:7331
storage:
  path: {}
upstreams: {{}}
"#,
            storage_path.display()
        ),
    )
    .unwrap();

    let connection = open_database(&storage_path).unwrap();
    drop(connection);
    let index = SqliteFtsToolSearchIndex::new(storage_path);
    index
        .rebuild(&[
            ToolSearchDocument {
                exposed_name: "github_search_repositories".to_string(),
                namespace: "github".to_string(),
                original_name: "search_repositories".to_string(),
                title: None,
                description: Some("Search GitHub repositories".to_string()),
                input_schema: json!({"type": "object"}),
            },
            ToolSearchDocument {
                exposed_name: "slack_send_message".to_string(),
                namespace: "slack".to_string(),
                original_name: "send_message".to_string(),
                title: None,
                description: Some("Send Slack messages".to_string()),
                input_schema: json!({"type": "object"}),
            },
        ])
        .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_mcplease"))
        .arg("call")
        .arg("tool-search")
        .arg("--config")
        .arg(&config_path)
        .arg("--query")
        .arg("github repository")
        .output()
        .expect("failed to run mcplease");

    assert!(output.status.success());
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value[0]["exposed_name"], "github_search_repositories");
    assert_eq!(value[0]["namespace"], "github");
}

#[test]
fn call_tool_search_filters_by_upstream_without_query() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.yaml");
    let storage_path = temp.path().join("mcplease.db");
    std::fs::write(
        &config_path,
        format!(
            r#"
version: 1
server:
  listen: 127.0.0.1:7331
storage:
  path: {}
upstreams: {{}}
"#,
            storage_path.display()
        ),
    )
    .unwrap();

    let connection = open_database(&storage_path).unwrap();
    drop(connection);
    let index = SqliteFtsToolSearchIndex::new(storage_path);
    index
        .rebuild(&[
            ToolSearchDocument {
                exposed_name: "github_search_repositories".to_string(),
                namespace: "github".to_string(),
                original_name: "search_repositories".to_string(),
                title: None,
                description: Some("Search GitHub repositories".to_string()),
                input_schema: json!({"type": "object"}),
            },
            ToolSearchDocument {
                exposed_name: "slack_send_message".to_string(),
                namespace: "slack".to_string(),
                original_name: "send_message".to_string(),
                title: None,
                description: Some("Send Slack messages".to_string()),
                input_schema: json!({"type": "object"}),
            },
        ])
        .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_mcplease"))
        .arg("call")
        .arg("tool-search")
        .arg("--config")
        .arg(&config_path)
        .arg("--upstream")
        .arg("github")
        .output()
        .expect("failed to run mcplease");

    assert!(output.status.success());
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value.as_array().unwrap().len(), 1);
    assert_eq!(value[0]["namespace"], "github");
}
