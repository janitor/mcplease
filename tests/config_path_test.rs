use std::path::PathBuf;

use mcplease::config_path::{resolve_config_path, resolve_stats_path};

#[test]
fn explicit_config_has_highest_priority() {
    let path = resolve_config_path(
        Some(PathBuf::from("/tmp/explicit.yaml")),
        Some("/tmp/env.yaml"),
        Some("/tmp/xdg"),
        "/home/alice",
    );

    assert_eq!(path, PathBuf::from("/tmp/explicit.yaml"));
}

#[test]
fn env_config_beats_xdg_default() {
    let path = resolve_config_path(None, Some("/tmp/env.yaml"), Some("/tmp/xdg"), "/home/alice");

    assert_eq!(path, PathBuf::from("/tmp/env.yaml"));
}

#[test]
fn xdg_config_home_is_used_when_set() {
    let path = resolve_config_path(None, None, Some("/tmp/xdg"), "/home/alice");

    assert_eq!(path, PathBuf::from("/tmp/xdg/mcplease/config.yaml"));
}

#[test]
fn home_dot_config_is_fallback() {
    let path = resolve_config_path(None, None, None, "/home/alice");

    assert_eq!(
        path,
        PathBuf::from("/home/alice/.config/mcplease/config.yaml")
    );
}

#[test]
fn stats_path_expands_tilde() {
    let path = resolve_stats_path("~/.config/mcplease/usage.db", "/Users/test");
    assert_eq!(path, PathBuf::from("/Users/test/.config/mcplease/usage.db"));
}
