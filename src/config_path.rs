use std::path::PathBuf;

pub fn resolve_config_path(
    explicit: Option<PathBuf>,
    env_config: Option<&str>,
    xdg_config_home: Option<&str>,
    home: &str,
) -> PathBuf {
    if let Some(path) = explicit {
        return path;
    }

    if let Some(path) = env_config {
        return PathBuf::from(path);
    }

    if let Some(xdg) = xdg_config_home {
        return PathBuf::from(xdg).join("mcplease").join("config.yaml");
    }

    PathBuf::from(home)
        .join(".config")
        .join("mcplease")
        .join("config.yaml")
}

pub fn resolve_stats_path(raw: &str, home: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        return PathBuf::from(home).join(rest);
    }
    if raw == "~" {
        return PathBuf::from(home);
    }
    PathBuf::from(raw)
}

pub fn resolve_from_process(explicit: Option<PathBuf>) -> PathBuf {
    let env_config = std::env::var("MCPLEASE_CONFIG").ok();
    let xdg_config_home = std::env::var("XDG_CONFIG_HOME").ok();
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());

    resolve_config_path(
        explicit,
        env_config.as_deref(),
        xdg_config_home.as_deref(),
        &home,
    )
}
