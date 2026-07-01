use std::collections::BTreeMap;

use mcplease::config::{load_config_from_str, load_or_create_config, Transport};

#[test]
fn valid_config_loads_and_expands_header_env() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams:
  github:
    transport: http
    url: http://127.0.0.1:3101/mcp
    headers:
      Authorization: "Bearer ${TOKEN}"
"#;

    let mut env = BTreeMap::new();
    env.insert("TOKEN".to_string(), "secret-token".to_string());

    let config = load_config_from_str(yaml, |name| env.get(name).cloned()).unwrap();

    assert_eq!(config.version, 1);
    assert_eq!(config.server.listen.to_string(), "127.0.0.1:7331");
    let github = config.upstreams.get("github").unwrap();
    assert_eq!(github.transport, Transport::Http);
    assert_eq!(github.url.as_str(), "http://127.0.0.1:3101/mcp");
    assert_eq!(
        github.headers.get("Authorization").unwrap(),
        "Bearer secret-token"
    );
}

#[test]
fn invalid_namespace_is_rejected() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams:
  "Bad Name":
    transport: http
    url: http://127.0.0.1:3101/mcp
"#;

    let err = load_config_from_str(yaml, |_| None)
        .unwrap_err()
        .to_string();

    assert!(err.contains("invalid upstream namespace"));
}

#[test]
fn missing_header_env_is_rejected() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams:
  github:
    transport: http
    url: http://127.0.0.1:3101/mcp
    headers:
      Authorization: "Bearer ${TOKEN}"
"#;

    let err = load_config_from_str(yaml, |_| None)
        .unwrap_err()
        .to_string();

    assert!(err.contains("missing environment variable TOKEN"));
}

#[test]
fn unknown_transport_is_rejected() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams:
  github:
    transport: stdio
    url: http://127.0.0.1:3101/mcp
"#;

    let err = load_config_from_str(yaml, |_| None)
        .unwrap_err()
        .to_string();

    assert!(err.contains("unknown variant"));
}

#[test]
fn disabled_upstream_is_parsed_with_enabled_false() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams:
  github:
    transport: http
    url: http://127.0.0.1:3101/mcp
    enabled: false
"#;

    let config = load_config_from_str(yaml, |_| None).unwrap();

    let github = config.upstreams.get("github").unwrap();
    assert!(!github.enabled);
}

#[test]
fn upstream_enabled_defaults_to_true() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams:
  github:
    transport: http
    url: http://127.0.0.1:3101/mcp
"#;

    let config = load_config_from_str(yaml, |_| None).unwrap();

    assert!(config.upstreams.get("github").unwrap().enabled);
}

#[test]
fn missing_config_file_is_created_with_empty_defaults() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("mcplease").join("config.yaml");

    let config = load_or_create_config(&path).unwrap();

    assert_eq!(config.version, 1);
    assert_eq!(config.server.listen.to_string(), "127.0.0.1:7331");
    assert!(config.upstreams.is_empty());

    let contents = std::fs::read_to_string(path).unwrap();
    assert!(contents.contains("version: 1"));
    assert!(contents.contains("upstreams: {}"));
}
