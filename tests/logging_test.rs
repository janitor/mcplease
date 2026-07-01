use mcplease::logging::{filter_directive, redact_url};

#[test]
fn explicit_log_level_overrides_rust_log() {
    let directive = filter_directive(Some("debug"), Some("warn"));

    assert_eq!(directive, "mcplease=debug");
}

#[test]
fn rust_log_is_used_when_log_level_is_absent() {
    let directive = filter_directive(None, Some("mcplease=trace,tower_http=debug"));

    assert_eq!(directive, "mcplease=trace,tower_http=debug");
}

#[test]
fn default_log_filter_is_info() {
    let directive = filter_directive(None, None);

    assert_eq!(directive, "info");
}

#[test]
fn url_query_and_fragment_are_redacted_for_logs() {
    let url = "https://example.com/mcp/?apiKey=secret#fragment"
        .parse()
        .unwrap();

    assert_eq!(redact_url(&url), "https://example.com/mcp/");
}
