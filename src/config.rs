use std::{collections::BTreeMap, net::SocketAddr, path::Path};

use regex::Regex;
use serde::Deserialize;
use url::Url;

use crate::{
    error::{McpleaseError, Result},
    secrets::expand_env_refs,
};

const DEFAULT_CONFIG: &str = r#"version: 1
server:
  listen: 127.0.0.1:7331
upstreams: {}
"#;

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub version: u32,
    pub server: ServerConfig,
    pub upstreams: BTreeMap<String, HttpUpstreamConfig>,
}

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub listen: SocketAddr,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    Http,
}

#[derive(Debug, Clone)]
pub struct HttpUpstreamConfig {
    pub transport: Transport,
    pub url: Url,
    pub headers: BTreeMap<String, String>,
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
struct RawAppConfig {
    version: u32,
    server: RawServerConfig,
    upstreams: BTreeMap<String, RawHttpUpstreamConfig>,
}

#[derive(Debug, Deserialize)]
struct RawServerConfig {
    listen: SocketAddr,
}

#[derive(Debug, Deserialize)]
struct RawHttpUpstreamConfig {
    transport: Transport,
    url: Url,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default = "default_true")]
    enabled: bool,
}

fn default_true() -> bool {
    true
}

pub fn load_config(path: &Path) -> Result<AppConfig> {
    let raw = std::fs::read_to_string(path).map_err(|source| McpleaseError::ConfigRead {
        path: path.to_path_buf(),
        source,
    })?;

    load_config_from_str(&raw, |name| std::env::var(name).ok()).map_err(|error| match error {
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

    let namespace_pattern = Regex::new(r"^[a-z][a-z0-9_-]*$").expect("valid namespace regex");
    let mut upstreams = BTreeMap::new();

    for (namespace, upstream) in raw.upstreams {
        if !namespace_pattern.is_match(&namespace) {
            return Err(McpleaseError::InvalidConfig(format!(
                "invalid upstream namespace {namespace}; expected ^[a-z][a-z0-9_-]*$"
            )));
        }

        let mut headers = BTreeMap::new();
        for (name, value) in upstream.headers {
            let context = format!("upstreams.{namespace}.headers.{name}");
            let expanded = expand_env_refs(&value, &context, env_lookup)?;
            headers.insert(name, expanded);
        }

        upstreams.insert(
            namespace,
            HttpUpstreamConfig {
                transport: upstream.transport,
                url: upstream.url,
                headers,
                enabled: upstream.enabled,
            },
        );
    }

    Ok(AppConfig {
        version: raw.version,
        server: ServerConfig {
            listen: raw.server.listen,
        },
        upstreams,
    })
}
