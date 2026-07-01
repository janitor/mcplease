use tracing_subscriber::{fmt, EnvFilter};
use url::Url;

pub fn filter_directive(log_level: Option<&str>, rust_log: Option<&str>) -> String {
    if let Some(level) = log_level {
        return format!("mcplease={level}");
    }

    rust_log.unwrap_or("info").to_string()
}

pub fn init(json_logs: bool, log_level: Option<&str>) {
    let rust_log = std::env::var("RUST_LOG").ok();
    let directive = filter_directive(log_level, rust_log.as_deref());
    let filter = EnvFilter::new(directive);

    if json_logs {
        fmt().json().with_env_filter(filter).init();
    } else {
        fmt().with_env_filter(filter).init();
    }
}

pub fn redact_url(url: &Url) -> String {
    let mut redacted = url.clone();
    redacted.set_query(None);
    redacted.set_fragment(None);
    redacted.to_string()
}
