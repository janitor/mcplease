use std::{collections::BTreeMap, path::PathBuf};

use mcplease::config::{load_config_from_str, load_or_create_config, UpstreamConfig};
use mcplease::config_path::resolve_data_path;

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
    let UpstreamConfig::Http(github) = config.upstreams.get("github").unwrap() else {
        panic!("expected http upstream");
    };
    assert_eq!(github.url.as_str(), "http://127.0.0.1:3101/mcp");
    assert_eq!(
        github.headers.get("Authorization").unwrap(),
        "Bearer secret-token"
    );
}

#[test]
fn config_loads_and_expands_onepassword_header_reference() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams:
  github:
    transport: http
    url: http://127.0.0.1:3101/mcp
    headers:
      Authorization: "Bearer op://Private/GitHub MCP/token"
"#;

    let config = mcplease::config::load_config_from_str_with_secret_lookup(
        yaml,
        |_| None,
        |reference| {
            assert_eq!(reference, "op://Private/GitHub MCP/token");
            Ok("secret-token".to_string())
        },
    )
    .unwrap();

    let UpstreamConfig::Http(github) = config.upstreams.get("github").unwrap() else {
        panic!("expected http upstream");
    };
    assert_eq!(
        github.headers.get("Authorization").unwrap(),
        "Bearer secret-token"
    );
}

#[test]
fn config_loads_and_expands_onepassword_stdio_env_reference() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams:
  context7:
    transport: stdio
    command: npx
    env:
      CONTEXT7_API_KEY: "op://Private/Context7/token"
"#;

    let config = mcplease::config::load_config_from_str_with_secret_lookup(
        yaml,
        |_| None,
        |reference| {
            assert_eq!(reference, "op://Private/Context7/token");
            Ok("secret-key".to_string())
        },
    )
    .unwrap();

    let UpstreamConfig::Stdio(context7) = config.upstreams.get("context7").unwrap() else {
        panic!("expected stdio upstream");
    };
    assert_eq!(context7.env.get("CONTEXT7_API_KEY").unwrap(), "secret-key");
}

#[test]
fn onepassword_lookup_error_includes_field_context() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams:
  github:
    transport: http
    url: http://127.0.0.1:3101/mcp
    headers:
      Authorization: "Bearer op://Private/GitHub MCP/token"
"#;

    let err = mcplease::config::load_config_from_str_with_secret_lookup(
        yaml,
        |_| None,
        |_| Err("not signed in".to_string()),
    )
    .unwrap_err()
    .to_string();

    assert!(err.contains("failed to read 1Password reference"));
    assert!(err.contains("upstreams.github.headers.Authorization"));
    assert!(err.contains("not signed in"));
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
    transport: websocket
    url: http://127.0.0.1:3101/mcp
"#;

    let err = load_config_from_str(yaml, |_| None)
        .unwrap_err()
        .to_string();

    assert!(err.contains("unknown variant"));
}

#[test]
fn stdio_config_loads_and_expands_env() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams:
  context7:
    transport: stdio
    command: npx
    args:
      - -y
      - "@upstash/context7-mcp"
    env:
      CONTEXT7_API_KEY: "${CONTEXT7_API_KEY}"
"#;

    let mut env = BTreeMap::new();
    env.insert("CONTEXT7_API_KEY".to_string(), "secret-key".to_string());

    let config = load_config_from_str(yaml, |name| env.get(name).cloned()).unwrap();
    let UpstreamConfig::Stdio(context7) = config.upstreams.get("context7").unwrap() else {
        panic!("expected stdio upstream");
    };

    assert_eq!(context7.command, "npx");
    assert_eq!(
        context7.args,
        vec!["-y".to_string(), "@upstash/context7-mcp".to_string()]
    );
    assert_eq!(context7.env.get("CONTEXT7_API_KEY").unwrap(), "secret-key");
    assert!(context7.enabled);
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

    let UpstreamConfig::Http(github) = config.upstreams.get("github").unwrap() else {
        panic!("expected http upstream");
    };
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

    let UpstreamConfig::Http(github) = config.upstreams.get("github").unwrap() else {
        panic!("expected http upstream");
    };
    assert!(github.enabled);
}

#[test]
fn missing_config_file_is_created_with_empty_defaults() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("mcplease").join("config.yaml");

    let config = load_or_create_config(&path).unwrap();

    assert_eq!(config.version, 1);
    assert_eq!(config.server.listen.to_string(), "127.0.0.1:7331");
    assert!(config.stats.enabled);
    assert!(config.upstreams.is_empty());

    let contents = std::fs::read_to_string(path).unwrap();
    assert!(contents.contains("version: 1"));
    assert!(contents.contains("upstreams: {}"));
}

#[test]
fn stats_config_defaults_to_enabled_with_default_path() {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams: {}
"#;

    let config = load_config_from_str(yaml, |_| None).unwrap();

    assert!(config.stats.enabled);
    assert_eq!(
        config.stats.path,
        resolve_data_path("~/.config/mcplease/usage.db", &home)
    );
    assert_eq!(
        config.storage.path,
        resolve_data_path("~/.config/mcplease/mcplease.db", &home)
    );
}

#[test]
fn storage_path_can_be_configured_independently_from_stats() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
storage:
  path: /tmp/mcplease.db
stats:
  enabled: false
upstreams: {}
"#;

    let config = load_config_from_str(yaml, |_| None).unwrap();

    assert!(!config.stats.enabled);
    assert_eq!(config.storage.path, PathBuf::from("/tmp/mcplease.db"));
}

#[test]
fn legacy_stats_path_is_used_as_storage_path_when_storage_path_is_absent() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
stats:
  enabled: false
  path: /tmp/custom-usage.db
upstreams: {}
"#;

    let config = load_config_from_str(yaml, |_| None).unwrap();

    assert!(!config.stats.enabled);
    assert_eq!(config.stats.path, PathBuf::from("/tmp/custom-usage.db"));
    assert_eq!(config.storage.path, PathBuf::from("/tmp/custom-usage.db"));
}

#[test]
fn set_upstream_enabled_in_str_updates_yaml() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams:
  github:
    transport: http
    url: http://127.0.0.1:3101/mcp
  sentry:
    transport: stdio
    command: npx
"#;

    let updated = mcplease::config::set_upstream_enabled_in_str(yaml, "github", false).unwrap();
    let config = load_config_from_str(&updated, |_| None).unwrap();

    let UpstreamConfig::Http(github) = config.upstreams.get("github").unwrap() else {
        panic!("expected http upstream");
    };
    assert!(!github.enabled);

    let UpstreamConfig::Stdio(sentry) = config.upstreams.get("sentry").unwrap() else {
        panic!("expected stdio upstream");
    };
    assert!(sentry.enabled);
}

#[test]
fn set_upstream_enabled_in_str_rejects_unknown_namespace() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
upstreams: {}
"#;

    let err = mcplease::config::set_upstream_enabled_in_str(yaml, "missing", false)
        .unwrap_err()
        .to_string();

    assert!(err.contains("unknown namespace"));
}

#[test]
fn legacy_tool_surface_section_is_ignored() {
    let yaml = r#"
version: 1
server:
  listen: 127.0.0.1:7331
tool_surface:
  mode: search
upstreams: {}
"#;

    let config = load_config_from_str(yaml, |_| None).unwrap();

    assert_eq!(config.version, 1);
    assert!(config.upstreams.is_empty());
}
