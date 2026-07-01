use std::path::PathBuf;

pub type Result<T> = std::result::Result<T, McpleaseError>;

#[derive(Debug, thiserror::Error)]
pub enum McpleaseError {
    #[error("config path does not exist: {0}")]
    ConfigPathMissing(PathBuf),

    #[error("failed to read config {path}: {source}")]
    ConfigRead {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("failed to write config {path}: {source}")]
    ConfigWrite {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("failed to parse config {path}: {source}")]
    ConfigParse {
        path: PathBuf,
        source: serde_yaml::Error,
    },

    #[error("invalid config: {0}")]
    InvalidConfig(String),

    #[error("missing environment variable {name} referenced by {context}")]
    MissingEnv { name: String, context: String },

    #[error("http error for upstream {namespace}: {source}")]
    UpstreamHttp {
        namespace: String,
        source: reqwest::Error,
    },

    #[error("upstream {namespace} returned JSON-RPC error: {message}")]
    UpstreamJsonRpc { namespace: String, message: String },

    #[error("upstream {namespace} requires OAuth login{metadata}")]
    UpstreamAuthRequired { namespace: String, metadata: String },

    #[error("stdio error for upstream {namespace}: {message}")]
    UpstreamStdio { namespace: String, message: String },

    #[error("unknown namespace: {0}")]
    UnknownNamespace(String),

    #[error("unknown tool: {0}")]
    UnknownTool(String),

    #[error("invalid tool name {0}; expected <namespace>.<tool>")]
    InvalidToolName(String),

    #[error("failed to open stats database {path}: {message}")]
    StatsOpen { path: PathBuf, message: String },

    #[error("failed to query stats database: {message}")]
    StatsQuery { message: String },

    #[error("failed to open database {path}: {message}")]
    StorageOpen { path: PathBuf, message: String },

    #[error("failed to query database: {message}")]
    StorageQuery { message: String },
}
