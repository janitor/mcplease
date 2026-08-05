use std::path::PathBuf;

use axum::{
    extract::{Query, State},
    response::Html,
    routing::get,
    Router,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::{net::TcpListener, sync::oneshot};
use url::Url;

use serde_json::json;

use crate::{
    config::HttpUpstreamConfig,
    error::{McpleaseError, Result},
    mcp::PROTOCOL_VERSION,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthClient {
    pub authorization_server: String,
    pub client_id: String,
    pub client_secret: Option<String>,
}

pub trait BearerTokenProvider: Send + Sync {
    fn bearer_token(&self, namespace: &str, resource_uri: &str) -> Result<Option<String>>;
}

pub struct DatabaseOAuthTokenProvider {
    path: PathBuf,
    http_timeout: std::time::Duration,
}

const OAUTH_REFRESH_SKEW_SECONDS: i64 = 60;
const OAUTH_HTTP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

pub fn parse_resource_metadata_url(www_authenticate: &str) -> Option<String> {
    let marker = "resource_metadata=\"";
    let start = www_authenticate.find(marker)? + marker.len();
    let rest = &www_authenticate[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

pub fn protected_resource_metadata_url(upstream_url: &Url) -> Url {
    let mut metadata_url = upstream_url.clone();
    metadata_url.set_path("/.well-known/oauth-protected-resource");
    metadata_url.set_query(None);
    metadata_url.set_fragment(None);
    metadata_url
}

pub fn protected_resource_metadata_candidates(
    upstream_url: &Url,
    challenge_url: Option<&str>,
) -> Vec<Url> {
    let mut candidates = Vec::new();
    if let Some(url) = challenge_url.and_then(|value| Url::parse(value).ok()) {
        candidates.push(url);
    }
    if let Some(path) = upstream_url.path().strip_prefix('/') {
        if !path.is_empty() {
            let mut suffixed = upstream_url.clone();
            suffixed.set_path(&format!("/.well-known/oauth-protected-resource/{path}"));
            suffixed.set_query(None);
            suffixed.set_fragment(None);
            if !candidates
                .iter()
                .any(|url| url.as_str() == suffixed.as_str())
            {
                candidates.push(suffixed);
            }
        }
    }
    let origin = protected_resource_metadata_url(upstream_url);
    if !candidates.iter().any(|url| url.as_str() == origin.as_str()) {
        candidates.push(origin);
    }
    candidates
}

pub fn canonical_mcp_resource_uri(url: &Url) -> String {
    let mut normalized = url.clone();
    normalized.set_fragment(None);
    let path = normalized.path().to_string();
    if path != "/" && path.ends_with('/') {
        normalized.set_path(path.trim_end_matches('/'));
    }
    normalized.as_str().to_string()
}

pub fn protected_resource_matches_upstream(
    metadata: &ProtectedResourceMetadata,
    upstream_url: &Url,
) -> bool {
    let Some(resource) = metadata.resource.as_deref() else {
        return false;
    };
    let Ok(resource_url) = Url::parse(resource) else {
        return false;
    };
    canonical_mcp_resource_uri(&resource_url) == canonical_mcp_resource_uri(upstream_url)
}

pub fn oauth_env_key(namespace: &str, suffix: &str) -> String {
    let normalized = namespace.replace('-', "_").to_uppercase();
    format!("MCPLEASE_OAUTH_{suffix}_{normalized}")
}

pub fn oauth_client_from_env(namespace: &str) -> Option<OAuthClientCredentials> {
    let client_id = std::env::var(oauth_env_key(namespace, "CLIENT_ID")).ok()?;
    let client_secret = std::env::var(oauth_env_key(namespace, "CLIENT_SECRET")).ok();
    Some(OAuthClientCredentials {
        client_id,
        client_secret,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthClientCredentials {
    pub client_id: String,
    pub client_secret: Option<String>,
}

pub fn authorization_server_metadata_url(issuer_url: &Url) -> Url {
    authorization_server_metadata_candidates(issuer_url)
        .into_iter()
        .next()
        .expect("authorization server metadata candidates are never empty")
}

pub fn authorization_server_metadata_candidates(issuer_url: &Url) -> Vec<Url> {
    let path = issuer_url.path().trim_end_matches('/');
    let mut candidates = Vec::new();

    let mut rfc8414 = issuer_url.clone();
    let rfc8414_path = if path.is_empty() {
        "/.well-known/oauth-authorization-server".to_string()
    } else {
        format!("/.well-known/oauth-authorization-server{path}")
    };
    rfc8414.set_path(&rfc8414_path);
    rfc8414.set_query(None);
    rfc8414.set_fragment(None);
    candidates.push(rfc8414);

    if !path.is_empty() {
        let mut path_append = issuer_url.clone();
        path_append.set_path(&format!("{path}/.well-known/oauth-authorization-server"));
        path_append.set_query(None);
        path_append.set_fragment(None);
        if !candidates
            .iter()
            .any(|url| url.as_str() == path_append.as_str())
        {
            candidates.push(path_append);
        }

        let mut origin = issuer_url.clone();
        origin.set_path("/.well-known/oauth-authorization-server");
        origin.set_query(None);
        origin.set_fragment(None);
        if !candidates
            .iter()
            .any(|url| url.as_str() == origin.as_str())
        {
            candidates.push(origin);
        }
    }

    candidates
}

pub async fn login_http_upstream(
    namespace: &str,
    upstream: &HttpUpstreamConfig,
    storage_path: PathBuf,
) -> Result<()> {
    let client = reqwest::Client::new();
    let protected_resource = discover_protected_resource_metadata(&client, &upstream.url).await;
    let authorization_server = protected_resource
        .as_ref()
        .and_then(|metadata| metadata.authorization_servers.first().cloned())
        .unwrap_or_else(|| upstream.url.clone());
    let authorization_server_metadata =
        fetch_authorization_server_metadata(&client, &authorization_server, OAUTH_HTTP_TIMEOUT)
            .await?;

    let listener = TcpListener::bind("127.0.0.1:0").await.map_err(|source| {
        McpleaseError::InvalidConfig(format!("failed to bind OAuth callback listener: {source}"))
    })?;
    let redirect_uri = format!(
        "http://{}/oauth/callback",
        listener.local_addr().map_err(|source| {
            McpleaseError::InvalidConfig(format!("failed to read OAuth callback address: {source}"))
        })?
    );

    let registration = if let Some(registration_endpoint) =
        authorization_server_metadata.registration_endpoint.clone()
    {
        register_client(&client, &registration_endpoint, &redirect_uri).await?
    } else if let Some(env_client) = oauth_client_from_env(namespace) {
        ClientRegistrationResponse {
            client_id: env_client.client_id,
            client_secret: env_client.client_secret,
        }
    } else {
        return Err(McpleaseError::InvalidConfig(format!(
            "OAuth authorization server {authorization_server} did not provide registration_endpoint; \
             set {} or use a server with Dynamic Client Registration",
            oauth_env_key(namespace, "CLIENT_ID")
        )));
    };

    let supported_scopes = protected_resource
        .as_ref()
        .map(|metadata| metadata.scopes_supported.as_slice())
        .unwrap_or(&authorization_server_metadata.scopes_supported);
    let scope = select_oauth_scopes(supported_scopes);
    let state = new_oauth_token();
    let code_verifier = new_oauth_token();
    let authorization_url = authorization_url(
        &authorization_server_metadata.authorization_endpoint,
        &registration.client_id,
        &redirect_uri,
        &state,
        &code_verifier,
        scope.as_deref(),
        &upstream.url,
    );

    let (code_receiver, server) = serve_oauth_callback(listener, state.clone());
    println!("Open this URL to authorize {namespace}:");
    println!("{authorization_url}");
    open_browser(&authorization_url);

    let code_result = code_receiver.await.map_err(|source| {
        McpleaseError::InvalidConfig(format!("OAuth callback listener stopped: {source}"))
    })?;
    server.abort();
    let code = code_result.map_err(McpleaseError::InvalidConfig)?;

    let token = exchange_code(
        &client,
        AuthorizationCodeExchange {
            token_endpoint: &authorization_server_metadata.token_endpoint,
            client_id: &registration.client_id,
            client_secret: registration.client_secret.as_deref(),
            redirect_uri: &redirect_uri,
            code: &code,
            code_verifier: &code_verifier,
            resource: &upstream.url,
        },
    )
    .await?;

    let store = OAuthTokenStore::new(open_database(&storage_path)?);
    store.save_client(&OAuthClient {
        authorization_server: authorization_server.to_string(),
        client_id: registration.client_id.clone(),
        client_secret: registration.client_secret.clone(),
    })?;
    store.save(&OAuthToken {
        namespace: namespace.to_string(),
        resource_uri: upstream.url.as_str().to_string(),
        authorization_server: authorization_server.to_string(),
        access_token: token.access_token,
        refresh_token: token.refresh_token,
        token_type: token.token_type,
        scope: token.scope,
        expires_at: token.expires_in.map(|seconds| {
            format_oauth_timestamp(
                time::OffsetDateTime::now_utc() + time::Duration::seconds(seconds),
            )
        }),
    })?;

    println!("Stored OAuth token for upstream {namespace}");
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct ProtectedResourceMetadata {
    pub resource: Option<String>,
    #[serde(default)]
    pub authorization_servers: Vec<Url>,
    #[serde(default)]
    pub scopes_supported: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct AuthorizationServerMetadata {
    authorization_endpoint: Url,
    token_endpoint: Url,
    registration_endpoint: Option<Url>,
    #[serde(default)]
    scopes_supported: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ClientRegistrationResponse {
    client_id: String,
    client_secret: Option<String>,
}

#[derive(Debug, Serialize)]
struct ClientRegistrationRequest<'a> {
    client_name: &'a str,
    redirect_uris: [&'a str; 1],
    grant_types: [&'a str; 2],
    response_types: [&'a str; 1],
    token_endpoint_auth_method: &'a str,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    token_type: String,
    scope: Option<String>,
    expires_in: Option<i64>,
}

async fn discover_protected_resource_metadata(
    client: &reqwest::Client,
    upstream_url: &Url,
) -> Option<ProtectedResourceMetadata> {
    let challenge_url = probe_oauth_challenge_url(client, upstream_url)
        .await
        .ok()
        .flatten();
    for metadata_url in
        protected_resource_metadata_candidates(upstream_url, challenge_url.as_deref())
    {
        let Ok(metadata) = fetch_protected_resource_metadata_at(client, &metadata_url).await else {
            continue;
        };
        if protected_resource_matches_upstream(&metadata, upstream_url) {
            return Some(metadata);
        }
    }
    None
}

async fn probe_oauth_challenge_url(
    client: &reqwest::Client,
    upstream_url: &Url,
) -> Result<Option<String>> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {
                "name": "mcplease",
                "version": env!("CARGO_PKG_VERSION")
            }
        }
    });
    let response = send_oauth_request(
        client
            .post(upstream_url.clone())
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .json(&body),
        OAUTH_HTTP_TIMEOUT,
    )
    .await?;
    if response.status() != reqwest::StatusCode::UNAUTHORIZED {
        return Ok(None);
    }
    let header = response
        .headers()
        .get(reqwest::header::WWW_AUTHENTICATE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    Ok(header.and_then(|value| parse_resource_metadata_url(&value)))
}

async fn fetch_protected_resource_metadata_at(
    client: &reqwest::Client,
    metadata_url: &Url,
) -> Result<ProtectedResourceMetadata> {
    send_oauth_request(client.get(metadata_url.clone()), OAUTH_HTTP_TIMEOUT)
        .await?
        .error_for_status()
        .map_err(|source| McpleaseError::UpstreamHttp {
            namespace: "oauth".to_string(),
            source,
        })?
        .json()
        .await
        .map_err(|source| McpleaseError::UpstreamHttp {
            namespace: "oauth".to_string(),
            source,
        })
}

async fn fetch_authorization_server_metadata(
    client: &reqwest::Client,
    authorization_server: &Url,
    http_timeout: std::time::Duration,
) -> Result<AuthorizationServerMetadata> {
    let mut last_error = None;
    for metadata_url in authorization_server_metadata_candidates(authorization_server) {
        match send_oauth_request(client.get(metadata_url), http_timeout).await {
            Ok(response) => match response.error_for_status() {
                Ok(response) => match response.json().await {
                    Ok(metadata) => return Ok(metadata),
                    Err(source) => {
                        last_error = Some(McpleaseError::UpstreamHttp {
                            namespace: "oauth".to_string(),
                            source,
                        });
                    }
                },
                Err(source) => {
                    last_error = Some(McpleaseError::UpstreamHttp {
                        namespace: "oauth".to_string(),
                        source,
                    });
                }
            },
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| {
        McpleaseError::InvalidConfig(format!(
            "no OAuth authorization server metadata found for {authorization_server}"
        ))
    }))
}

async fn register_client(
    client: &reqwest::Client,
    registration_endpoint: &Url,
    redirect_uri: &str,
) -> Result<ClientRegistrationResponse> {
    let request = client
        .post(registration_endpoint.clone())
        .json(&ClientRegistrationRequest {
            client_name: "mcplease",
            redirect_uris: [redirect_uri],
            grant_types: ["authorization_code", "refresh_token"],
            response_types: ["code"],
            token_endpoint_auth_method: "none",
        });
    send_oauth_request(request, OAUTH_HTTP_TIMEOUT)
        .await?
        .error_for_status()
        .map_err(|source| McpleaseError::UpstreamHttp {
            namespace: "oauth".to_string(),
            source,
        })?
        .json()
        .await
        .map_err(|source| McpleaseError::UpstreamHttp {
            namespace: "oauth".to_string(),
            source,
        })
}

fn authorization_url(
    authorization_endpoint: &Url,
    client_id: &str,
    redirect_uri: &str,
    state: &str,
    code_verifier: &str,
    scope: Option<&str>,
    resource: &Url,
) -> Url {
    let mut url = authorization_endpoint.clone();
    let code_challenge = pkce_s256_challenge(code_verifier);
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("response_type", "code");
        query.append_pair("client_id", client_id);
        query.append_pair("redirect_uri", redirect_uri);
        query.append_pair("state", state);
        query.append_pair("code_challenge", &code_challenge);
        query.append_pair("code_challenge_method", "S256");
        query.append_pair("resource", resource.as_str());
        if let Some(scope) = scope {
            query.append_pair("scope", scope);
        }
    }
    url
}

pub fn select_oauth_scopes(supported: &[String]) -> Option<String> {
    if supported.is_empty() {
        return None;
    }
    if supported.iter().any(|scope| scope == "mcp") {
        return Some("mcp".to_string());
    }

    const PREFERRED_ORDER: &[&str] = &["openid", "profile", "email", "offline_access", "offline"];
    let selected: Vec<&str> = PREFERRED_ORDER
        .iter()
        .filter(|scope| supported.iter().any(|supported| supported == *scope))
        .copied()
        .collect();
    if selected.is_empty() {
        return Some(supported[0].clone());
    }
    Some(selected.join(" "))
}

pub fn pkce_s256_challenge(code_verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(code_verifier.as_bytes()))
}

pub fn format_oauth_timestamp(timestamp: time::OffsetDateTime) -> String {
    timestamp
        .replace_nanosecond(0)
        .unwrap_or(timestamp)
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| timestamp.unix_timestamp().to_string())
}

struct AuthorizationCodeExchange<'a> {
    token_endpoint: &'a Url,
    client_id: &'a str,
    client_secret: Option<&'a str>,
    redirect_uri: &'a str,
    code: &'a str,
    code_verifier: &'a str,
    resource: &'a Url,
}

async fn exchange_code(
    client: &reqwest::Client,
    exchange: AuthorizationCodeExchange<'_>,
) -> Result<TokenResponse> {
    let mut params = vec![
        ("grant_type", "authorization_code"),
        ("client_id", exchange.client_id),
        ("redirect_uri", exchange.redirect_uri),
        ("code", exchange.code),
        ("code_verifier", exchange.code_verifier),
        ("resource", exchange.resource.as_str()),
    ];
    if let Some(client_secret) = exchange.client_secret {
        params.push(("client_secret", client_secret));
    }

    send_oauth_request(
        client.post(exchange.token_endpoint.clone()).form(&params),
        OAUTH_HTTP_TIMEOUT,
    )
    .await?
    .error_for_status()
    .map_err(|source| McpleaseError::UpstreamHttp {
        namespace: "oauth".to_string(),
        source,
    })?
    .json()
    .await
    .map_err(|source| McpleaseError::UpstreamHttp {
        namespace: "oauth".to_string(),
        source,
    })
}

async fn refresh_access_token(
    client: &reqwest::Client,
    token_endpoint: &Url,
    client_id: &str,
    client_secret: Option<&str>,
    refresh_token: &str,
    resource: &Url,
    http_timeout: std::time::Duration,
) -> Result<TokenResponse> {
    let mut params = vec![
        ("grant_type", "refresh_token"),
        ("client_id", client_id),
        ("refresh_token", refresh_token),
        ("resource", resource.as_str()),
    ];
    if let Some(client_secret) = client_secret {
        params.push(("client_secret", client_secret));
    }

    send_oauth_request(
        client.post(token_endpoint.clone()).form(&params),
        http_timeout,
    )
    .await?
    .error_for_status()
    .map_err(|source| McpleaseError::UpstreamHttp {
        namespace: "oauth".to_string(),
        source,
    })?
    .json()
    .await
    .map_err(|source| McpleaseError::UpstreamHttp {
        namespace: "oauth".to_string(),
        source,
    })
}

async fn send_oauth_request(
    request: reqwest::RequestBuilder,
    http_timeout: std::time::Duration,
) -> Result<reqwest::Response> {
    match tokio::time::timeout(http_timeout, request.send()).await {
        Ok(Ok(response)) => Ok(response),
        Ok(Err(source)) => Err(McpleaseError::UpstreamHttp {
            namespace: "oauth".to_string(),
            source,
        }),
        Err(_) => Err(McpleaseError::InvalidConfig(format!(
            "OAuth HTTP request timed out after {}ms",
            http_timeout.as_millis()
        ))),
    }
}

type OAuthCallbackResult = std::result::Result<String, String>;
type OAuthCallbackSender = oneshot::Sender<OAuthCallbackResult>;
type SharedOAuthCallbackSender = std::sync::Arc<tokio::sync::Mutex<Option<OAuthCallbackSender>>>;

#[derive(Clone)]
struct CallbackState {
    expected_state: String,
    sender: SharedOAuthCallbackSender,
}

#[derive(Debug, Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

fn serve_oauth_callback(
    listener: TcpListener,
    expected_state: String,
) -> (
    oneshot::Receiver<OAuthCallbackResult>,
    tokio::task::JoinHandle<()>,
) {
    let (sender, receiver) = oneshot::channel();
    let state = CallbackState {
        expected_state,
        sender: std::sync::Arc::new(tokio::sync::Mutex::new(Some(sender))),
    };
    let app = Router::new()
        .route("/oauth/callback", get(oauth_callback))
        .with_state(state);
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (receiver, server)
}

async fn oauth_callback(
    State(state): State<CallbackState>,
    Query(query): Query<CallbackQuery>,
) -> Html<&'static str> {
    let result = if let Some(error) = query.error {
        Err(format!("authorization failed: {error}"))
    } else if query.state.as_deref() != Some(state.expected_state.as_str()) {
        Err("authorization failed: state did not match".to_string())
    } else if let Some(code) = query.code {
        Ok(code)
    } else {
        Err("authorization failed: missing code".to_string())
    };

    if let Some(sender) = state.sender.lock().await.take() {
        let _ = sender.send(result);
    }
    Html("Authorization complete. You can return to mcplease.")
}

fn new_oauth_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn open_browser(url: &Url) {
    #[cfg(target_os = "macos")]
    let command = ("open", vec![url.as_str()]);
    #[cfg(target_os = "linux")]
    let command = ("xdg-open", vec![url.as_str()]);
    #[cfg(target_os = "windows")]
    let command = ("cmd", vec!["/C", "start", url.as_str()]);

    #[allow(unused_variables)]
    let _ = std::process::Command::new(command.0)
        .args(command.1)
        .spawn();
}

impl DatabaseOAuthTokenProvider {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            http_timeout: OAUTH_HTTP_TIMEOUT,
        }
    }

    pub fn new_with_http_timeout(path: PathBuf, http_timeout: std::time::Duration) -> Self {
        Self { path, http_timeout }
    }
}

impl BearerTokenProvider for DatabaseOAuthTokenProvider {
    fn bearer_token(&self, namespace: &str, resource_uri: &str) -> Result<Option<String>> {
        let connection = open_database(&self.path)?;
        let store = OAuthTokenStore::new(connection);
        let Some(token) = store.load(namespace, resource_uri)? else {
            return Ok(None);
        };

        if !token_needs_refresh(&token) {
            return Ok(Some(token.access_token));
        }

        let Some(refresh_token) = token.refresh_token.clone() else {
            return Ok(Some(token.access_token));
        };
        let Some(client) = store.load_client(&token.authorization_server)? else {
            return Ok(Some(token.access_token));
        };

        let refreshed = match refresh_token_sync(&token, &client, &refresh_token, self.http_timeout)
        {
            Ok(token) => token,
            Err(_) => {
                return Err(McpleaseError::UpstreamAuthRequired {
                    namespace: namespace.to_string(),
                    metadata: String::new(),
                });
            }
        };
        store.save(&refreshed)?;
        Ok(Some(refreshed.access_token))
    }
}

fn token_needs_refresh(token: &OAuthToken) -> bool {
    let Some(expires_at) = &token.expires_at else {
        return false;
    };
    let Ok(expires_at) =
        time::OffsetDateTime::parse(expires_at, &time::format_description::well_known::Rfc3339)
    else {
        return true;
    };
    expires_at
        <= time::OffsetDateTime::now_utc() + time::Duration::seconds(OAUTH_REFRESH_SKEW_SECONDS)
}

fn refresh_token_sync(
    token: &OAuthToken,
    client: &OAuthClient,
    refresh_token: &str,
    http_timeout: std::time::Duration,
) -> Result<OAuthToken> {
    let token = token.clone();
    let client = client.clone();
    let refresh_token = refresh_token.to_string();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|source| {
                McpleaseError::InvalidConfig(format!(
                    "failed to create OAuth refresh runtime: {source}"
                ))
            })?;
        runtime.block_on(refresh_token_async(
            &token,
            &client,
            &refresh_token,
            http_timeout,
        ))
    })
    .join()
    .map_err(|_| McpleaseError::InvalidConfig("OAuth refresh thread panicked".to_string()))?
}

async fn refresh_token_async(
    token: &OAuthToken,
    client: &OAuthClient,
    refresh_token: &str,
    http_timeout: std::time::Duration,
) -> Result<OAuthToken> {
    let authorization_server = Url::parse(&token.authorization_server).map_err(|source| {
        McpleaseError::InvalidConfig(format!(
            "invalid authorization server for {}: {source}",
            token.namespace
        ))
    })?;
    let http = reqwest::Client::new();
    let metadata =
        fetch_authorization_server_metadata(&http, &authorization_server, http_timeout).await?;
    let response = refresh_access_token(
        &http,
        &metadata.token_endpoint,
        &client.client_id,
        client.client_secret.as_deref(),
        refresh_token,
        &Url::parse(&token.resource_uri).map_err(|source| {
            McpleaseError::InvalidConfig(format!(
                "invalid resource URI for {}: {source}",
                token.namespace
            ))
        })?,
        http_timeout,
    )
    .await?;

    Ok(OAuthToken {
        namespace: token.namespace.clone(),
        resource_uri: token.resource_uri.clone(),
        authorization_server: token.authorization_server.clone(),
        access_token: response.access_token,
        refresh_token: response
            .refresh_token
            .or_else(|| token.refresh_token.clone()),
        token_type: response.token_type,
        scope: response.scope.or_else(|| token.scope.clone()),
        expires_at: response.expires_in.map(|seconds| {
            format_oauth_timestamp(
                time::OffsetDateTime::now_utc() + time::Duration::seconds(seconds),
            )
        }),
    })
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

    pub fn load_client(&self, authorization_server: &str) -> Result<Option<OAuthClient>> {
        self.connection
            .query_row(
                "SELECT authorization_server, client_id, client_secret
                 FROM oauth_clients
                 WHERE authorization_server = ?1",
                params![authorization_server],
                |row| {
                    Ok(OAuthClient {
                        authorization_server: row.get(0)?,
                        client_id: row.get(1)?,
                        client_secret: row.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(|source| McpleaseError::StorageQuery {
                message: source.to_string(),
            })
    }

    pub fn save_client(&self, client: &OAuthClient) -> Result<()> {
        let now = format_oauth_timestamp(time::OffsetDateTime::now_utc());
        self.connection
            .execute(
                "INSERT INTO oauth_clients (
                    authorization_server,
                    client_id,
                    client_secret,
                    created_at,
                    updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?4)
                 ON CONFLICT(authorization_server) DO UPDATE SET
                    client_id = excluded.client_id,
                    client_secret = excluded.client_secret,
                    updated_at = excluded.updated_at",
                params![
                    client.authorization_server,
                    client.client_id,
                    client.client_secret,
                    now,
                ],
            )
            .map_err(|source| McpleaseError::StorageQuery {
                message: source.to_string(),
            })?;
        Ok(())
    }

    pub fn save(&self, token: &OAuthToken) -> Result<()> {
        let now = format_oauth_timestamp(time::OffsetDateTime::now_utc());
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
