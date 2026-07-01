use std::path::PathBuf;

use rusqlite::{params, Connection, OptionalExtension};

use crate::{
    error::{McpleaseError, Result},
    storage::open_database,
};

#[derive(Clone, PartialEq, Eq)]
pub struct OAuthToken {
    pub namespace: String,
    pub resource_uri: String,
    pub authorization_server: String,
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub token_type: String,
    pub scope: Option<String>,
    pub expires_at: Option<String>,
}

impl std::fmt::Debug for OAuthToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OAuthToken")
            .field("namespace", &self.namespace)
            .field("resource_uri", &self.resource_uri)
            .field("authorization_server", &self.authorization_server)
            .field("access_token", &"<redacted>")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "<redacted>"),
            )
            .field("token_type", &self.token_type)
            .field("scope", &self.scope)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

pub struct OAuthTokenStore {
    connection: Connection,
}

pub trait BearerTokenProvider: Send + Sync {
    fn bearer_token(&self, namespace: &str, resource_uri: &str) -> Result<Option<String>>;
}

pub struct DatabaseOAuthTokenProvider {
    path: PathBuf,
}

impl DatabaseOAuthTokenProvider {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl BearerTokenProvider for DatabaseOAuthTokenProvider {
    fn bearer_token(&self, namespace: &str, resource_uri: &str) -> Result<Option<String>> {
        let connection = open_database(&self.path)?;
        let store = OAuthTokenStore::new(connection);
        Ok(store
            .load(namespace, resource_uri)?
            .map(|token| token.access_token))
    }
}

impl OAuthTokenStore {
    pub fn new(connection: Connection) -> Self {
        Self { connection }
    }

    pub fn load(&self, namespace: &str, resource_uri: &str) -> Result<Option<OAuthToken>> {
        self.connection
            .query_row(
                "SELECT
                    namespace,
                    resource_uri,
                    authorization_server,
                    access_token,
                    refresh_token,
                    token_type,
                    scope,
                    expires_at
                 FROM oauth_tokens
                 WHERE namespace = ?1 AND resource_uri = ?2",
                params![namespace, resource_uri],
                |row| {
                    Ok(OAuthToken {
                        namespace: row.get(0)?,
                        resource_uri: row.get(1)?,
                        authorization_server: row.get(2)?,
                        access_token: row.get(3)?,
                        refresh_token: row.get(4)?,
                        token_type: row.get(5)?,
                        scope: row.get(6)?,
                        expires_at: row.get(7)?,
                    })
                },
            )
            .optional()
            .map_err(|source| McpleaseError::StorageQuery {
                message: source.to_string(),
            })
    }

    pub fn save(&self, token: &OAuthToken) -> Result<()> {
        let now = crate::stats::format_called_at(time::OffsetDateTime::now_utc());
        self.connection
            .execute(
                "INSERT INTO oauth_tokens (
                    namespace,
                    resource_uri,
                    authorization_server,
                    access_token,
                    refresh_token,
                    token_type,
                    scope,
                    expires_at,
                    created_at,
                    updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)
                 ON CONFLICT(namespace, resource_uri) DO UPDATE SET
                    authorization_server = excluded.authorization_server,
                    access_token = excluded.access_token,
                    refresh_token = excluded.refresh_token,
                    token_type = excluded.token_type,
                    scope = excluded.scope,
                    expires_at = excluded.expires_at,
                    updated_at = excluded.updated_at",
                params![
                    token.namespace,
                    token.resource_uri,
                    token.authorization_server,
                    token.access_token,
                    token.refresh_token,
                    token.token_type,
                    token.scope,
                    token.expires_at,
                    now,
                ],
            )
            .map_err(|source| McpleaseError::StorageQuery {
                message: source.to_string(),
            })?;
        Ok(())
    }
}
