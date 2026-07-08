use std::{
    collections::BTreeMap,
    net::SocketAddr,
    path::{Path, PathBuf},
};

use regex::Regex;
use serde::Deserialize;
use url::Url;

use crate::{
    config_path::resolve_data_path,
    error::{McpleaseError, Result},
    secrets::expand_secret_refs,
};

const DEFAULT_CONFIG: &str = r#"version: 1
server:
  listen: 127.0.0.1:7331
upstreams: {}
"#;

#[derive(Debug, Clone, PartialEq)]
pub struct AppConfig {
    pub version: u32,
    pub server: ServerConfig,
    pub storage: StorageConfig,
    pub stats: StatsConfig,
    pub upstreams: BTreeMap<String, UpstreamConfig>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ServerConfig {
    pub listen: SocketAddr,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StorageConfig {
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StatsConfig {
    pub enabled: bool,
    // Legacy field: accepted for backward-compatible config parsing, but runtime storage uses storage.path.
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq)]
pub enum UpstreamConfig {
    Http(HttpUpstreamConfig),
    Stdio(StdioUpstreamConfig),
}

#[derive(Debug, Clone, PartialEq)]
pub struct HttpUpstreamConfig {
    pub url: Url,
    pub headers: BTreeMap<String, String>,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StdioUpstreamConfig {
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub enabled: bool,
}

impl UpstreamConfig {
    pub fn enabled(&self) -> bool {
        match self {
            Self::Http(config) => config.enabled,
            Self::Stdio(config) => config.enabled,
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawAppConfig {
    version: u32,
    server: RawServerConfig,
    #[serde(default)]
    storage: RawStorageConfig,
    #[serde(default)]
    stats: RawStatsConfig,
    upstreams: BTreeMap<String, RawUpstreamConfig>,
}

#[derive(Debug, Default, Deserialize)]
struct RawStorageConfig {
    path: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawStatsConfig {
    #[serde(default = "default_true")]
    enabled: bool,
    path: Option<String>,
}

impl Default for RawStatsConfig {
    fn default() -> Self {
        Self {
            enabled: default_true(),
            path: None,
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawServerConfig {
    listen: SocketAddr,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "transport", rename_all = "lowercase")]
enum RawUpstreamConfig {
    // serde chooses the enum variant from the YAML `transport:` field.
    Http {
        url: Url,
        #[serde(default)]
        headers: BTreeMap<String, String>,
        #[serde(default = "default_true")]
        enabled: bool,
    },
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
        #[serde(default = "default_true")]
        enabled: bool,
    },
}

fn default_true() -> bool {
    true
}

fn default_stats_path() -> String {
    "~/.config/mcplease/usage.db".to_string()
}

fn default_storage_path() -> String {
    "~/.config/mcplease/mcplease.db".to_string()
}

fn default_home() -> String {
    std::env::var("HOME").unwrap_or_else(|_| ".".to_string())
}

pub fn load_config(path: &Path) -> Result<AppConfig> {
    let raw = std::fs::read_to_string(path).map_err(|source| McpleaseError::ConfigRead {
        path: path.to_path_buf(),
        source,
    })?;

    load_config_from_str_with_secret_lookup(
        &raw,
        |name| std::env::var(name).ok(),
        read_onepassword_ref,
    )
    .map_err(|error| match error {
        McpleaseError::ConfigParse { source, .. } => McpleaseError::ConfigParse {
            path: path.to_path_buf(),
            source,
        },
        other => other,
    })
}

pub fn load_or_create_config(path: &Path) -> Result<AppConfig> {
    if !path.exists() {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| McpleaseError::ConfigWrite {
                path: parent.to_path_buf(),
                source,
            })?;
        }

        std::fs::write(path, DEFAULT_CONFIG).map_err(|source| McpleaseError::ConfigWrite {
            path: path.to_path_buf(),
            source,
        })?;
    }

    load_config(path)
}

pub fn load_config_from_str<F>(yaml: &str, env_lookup: F) -> Result<AppConfig>
where
    F: Fn(&str) -> Option<String> + Copy,
{
    load_config_from_str_with_secret_lookup(yaml, env_lookup, |reference| {
        Err(format!(
            "1Password lookup is unavailable for inline config tests; unresolved reference {reference}"
        ))
    })
}

pub fn load_config_from_str_with_secret_lookup<E, O>(
    yaml: &str,
    env_lookup: E,
    onepassword_lookup: O,
) -> Result<AppConfig>
where
    E: Fn(&str) -> Option<String> + Copy,
    O: Fn(&str) -> std::result::Result<String, String> + Copy,
{
    let raw: RawAppConfig =
        serde_yaml::from_str(yaml).map_err(|source| McpleaseError::ConfigParse {
            path: "<inline>".into(),
            source,
        })?;

    if raw.version != 1 {
        return Err(McpleaseError::InvalidConfig(format!(
            "unsupported config version {}; expected 1",
            raw.version
        )));
    }

    // Namespaces become part of exposed tool names, so keep them predictable and identifier-like.
    let namespace_pattern = Regex::new(r"^[a-z][a-z0-9_-]*$").expect("valid namespace regex");
    let mut upstreams = BTreeMap::new();

    for (namespace, upstream) in raw.upstreams {
        if !namespace_pattern.is_match(&namespace) {
            return Err(McpleaseError::InvalidConfig(format!(
                "invalid upstream namespace {namespace}; expected ^[a-z][a-z0-9_-]*$"
            )));
        }

        let upstream_config = match upstream {
            RawUpstreamConfig::Http {
                url,
                headers,
                enabled,
            } => {
                let mut resolved_headers = BTreeMap::new();
                for (name, value) in headers {
                    let context = format!("upstreams.{namespace}.headers.{name}");
                    // Secrets are expanded while loading config so transports only see final values.
                    let expanded =
                        expand_secret_refs(&value, &context, env_lookup, onepassword_lookup)?;
                    resolved_headers.insert(name, expanded);
                }
                UpstreamConfig::Http(HttpUpstreamConfig {
                    url,
                    headers: resolved_headers,
                    enabled,
                })
            }
            RawUpstreamConfig::Stdio {
                command,
                args,
                env,
                enabled,
            } => {
                let mut resolved_env = BTreeMap::new();
                for (name, value) in env {
                    let context = format!("upstreams.{namespace}.env.{name}");
                    // Stdio upstream env can also refer to ${ENV_VAR}, matching HTTP headers.
                    let expanded =
                        expand_secret_refs(&value, &context, env_lookup, onepassword_lookup)?;
                    resolved_env.insert(name, expanded);
                }
                UpstreamConfig::Stdio(StdioUpstreamConfig {
                    command,
                    args,
                    env: resolved_env,
                    enabled,
                })
            }
        };

        upstreams.insert(namespace, upstream_config);
    }

    let home = default_home();
    let stats_path = raw.stats.path.clone().unwrap_or_else(default_stats_path);
    // stats.path used to be the only DB setting; keep accepting it as storage.path for old configs.
    let storage_path = raw
        .storage
        .path
        .clone()
        .or_else(|| raw.stats.path.clone())
        .unwrap_or_else(default_storage_path);

    Ok(AppConfig {
        version: raw.version,
        server: ServerConfig {
            listen: raw.server.listen,
        },
        storage: StorageConfig {
            path: resolve_data_path(&storage_path, &home),
        },
        stats: StatsConfig {
            enabled: raw.stats.enabled,
            path: resolve_data_path(&stats_path, &home),
        },
        upstreams,
    })
}

fn read_onepassword_ref(reference: &str) -> std::result::Result<String, String> {
    let output = std::process::Command::new("op")
        .args(["read", reference])
        .output()
        .map_err(|source| format!("failed to run `op read`: {source}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if stderr.is_empty() {
            return Err(format!("`op read` exited with status {}", output.status));
        }
        return Err(stderr);
    }

    Ok(String::from_utf8_lossy(&output.stdout)
        .trim_end_matches(['\r', '\n'])
        .to_string())
}

pub fn set_upstream_enabled(path: &Path, namespace: &str, enabled: bool) -> Result<()> {
    let raw = std::fs::read_to_string(path).map_err(|source| McpleaseError::ConfigRead {
        path: path.to_path_buf(),
        source,
    })?;

    let updated = set_upstream_enabled_in_str(&raw, namespace, enabled)?;
    std::fs::write(path, updated).map_err(|source| McpleaseError::ConfigWrite {
        path: path.to_path_buf(),
        source,
    })
}

pub fn set_upstream_enabled_in_str(yaml: &str, namespace: &str, enabled: bool) -> Result<String> {
    use serde_yaml::Value;

    let mut root: Value =
        serde_yaml::from_str(yaml).map_err(|source| McpleaseError::ConfigParse {
            path: "<inline>".into(),
            source,
        })?;

    let upstreams = root
        .get_mut("upstreams")
        .and_then(Value::as_mapping_mut)
        .ok_or_else(|| McpleaseError::InvalidConfig("config is missing upstreams".into()))?;

    let upstream = upstreams
        .get_mut(Value::from(namespace))
        .ok_or_else(|| McpleaseError::UnknownNamespace(namespace.to_string()))?;

    let mapping = upstream.as_mapping_mut().ok_or_else(|| {
        McpleaseError::InvalidConfig(format!("upstream {namespace} is not a map"))
    })?;

    mapping.insert(Value::from("enabled"), Value::from(enabled));

    serde_yaml::to_string(&root).map_err(|source| McpleaseError::ConfigParse {
        path: "<inline>".into(),
        source,
    })
}
