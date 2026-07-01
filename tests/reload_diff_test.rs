use std::collections::{BTreeMap, BTreeSet};

use mcplease::config::{HttpUpstreamConfig, StdioUpstreamConfig, UpstreamConfig};
use mcplease::reload::diff::{plan_upstream_reload, UpstreamAction};
use url::Url;

#[test]
fn upstream_configs_compare_by_value() {
    let http_a = UpstreamConfig::Http(HttpUpstreamConfig {
        url: Url::parse("http://127.0.0.1:1/mcp").unwrap(),
        headers: BTreeMap::from([("Authorization".into(), "Bearer x".into())]),
        enabled: true,
    });
    let http_b = http_a.clone();
    let http_c = UpstreamConfig::Http(HttpUpstreamConfig {
        url: Url::parse("http://127.0.0.1:2/mcp").unwrap(),
        headers: BTreeMap::new(),
        enabled: true,
    });

    assert_eq!(http_a, http_b);
    assert_ne!(http_a, http_c);
}

fn http(url: &str, enabled: bool) -> UpstreamConfig {
    UpstreamConfig::Http(HttpUpstreamConfig {
        url: Url::parse(url).unwrap(),
        headers: BTreeMap::new(),
        enabled,
    })
}

#[test]
fn disable_active_upstream_plans_stop() {
    let active = BTreeSet::from(["github".to_string()]);
    let old = BTreeMap::from([("github".to_string(), http("http://a/mcp", true))]);
    let new = BTreeMap::from([("github".to_string(), http("http://a/mcp", false))]);

    let actions = plan_upstream_reload(&active, &old, &new);

    assert_eq!(actions, vec![UpstreamAction::Stop("github".into())]);
}

#[test]
fn enable_previously_inactive_upstream_plans_start() {
    let active = BTreeSet::new();
    let old = BTreeMap::from([("github".to_string(), http("http://a/mcp", false))]);
    let new = BTreeMap::from([("github".to_string(), http("http://a/mcp", true))]);

    let actions = plan_upstream_reload(&active, &old, &new);

    assert_eq!(actions, vec![UpstreamAction::Start("github".into())]);
}

#[test]
fn changed_url_plans_restart() {
    let active = BTreeSet::from(["github".to_string()]);
    let old = BTreeMap::from([("github".to_string(), http("http://a/mcp", true))]);
    let new = BTreeMap::from([("github".to_string(), http("http://b/mcp", true))]);

    let actions = plan_upstream_reload(&active, &old, &new);

    assert_eq!(actions, vec![UpstreamAction::Restart("github".into())]);
}

#[test]
fn removed_namespace_plans_stop() {
    let active = BTreeSet::from(["github".to_string()]);
    let old = BTreeMap::from([("github".to_string(), http("http://a/mcp", true))]);
    let new = BTreeMap::new();

    let actions = plan_upstream_reload(&active, &old, &new);

    assert_eq!(actions, vec![UpstreamAction::Stop("github".into())]);
}

#[test]
fn new_enabled_namespace_plans_start() {
    let active = BTreeSet::new();
    let old = BTreeMap::new();
    let new = BTreeMap::from([("github".to_string(), http("http://a/mcp", true))]);

    let actions = plan_upstream_reload(&active, &old, &new);

    assert_eq!(actions, vec![UpstreamAction::Start("github".into())]);
}

#[test]
fn unchanged_upstream_plans_nothing() {
    let active = BTreeSet::from(["github".to_string()]);
    let cfg = BTreeMap::from([("github".to_string(), http("http://a/mcp", true))]);

    let actions = plan_upstream_reload(&active, &cfg, &cfg);

    assert!(actions.is_empty());
}

#[test]
fn stdio_upstream_configs_compare() {
    let a = UpstreamConfig::Stdio(StdioUpstreamConfig {
        command: "npx".into(),
        args: vec!["-y".into(), "pkg".into()],
        env: BTreeMap::new(),
        enabled: true,
    });
    let b = a.clone();

    assert_eq!(a, b);
}
