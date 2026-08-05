use std::time::{Duration, Instant};

use mcplease::{
    error::McpleaseError,
    oauth::{
        authorization_server_metadata_candidates, authorization_server_metadata_url,
        canonical_mcp_resource_uri, format_oauth_timestamp,
        oauth_client_from_env, oauth_env_key, parse_resource_metadata_url, pkce_s256_challenge,
        protected_resource_matches_upstream, protected_resource_metadata_candidates,
        protected_resource_metadata_url, select_oauth_scopes, BearerTokenProvider,
        DatabaseOAuthTokenProvider, OAuthClient, OAuthToken, OAuthTokenStore,
        ProtectedResourceMetadata,
    },
    storage::open_database,
};
use tempfile::NamedTempFile;
use url::Url;
use wiremock::{
    matchers::{body_string_contains, method, path},
    Mock, MockServer, ResponseTemplate,
};

#[test]
fn token_store_saves_and_loads_token_by_namespace_and_resource() {
    let file = NamedTempFile::new().unwrap();
    let connection = open_database(file.path()).unwrap();
    let store = OAuthTokenStore::new(connection);

    store
        .save(&OAuthToken {
            namespace: "github".to_string(),
            resource_uri: "https://example.com/mcp".to_string(),
            authorization_server: "https://auth.example.com".to_string(),
            access_token: "access-1".to_string(),
            refresh_token: Some("refresh-1".to_string()),
            token_type: "Bearer".to_string(),
            scope: Some("repo read:user".to_string()),
            expires_at: Some("2026-07-01T12:00:00Z".to_string()),
        })
        .unwrap();

    let loaded = store
        .load("github", "https://example.com/mcp")
        .unwrap()
        .unwrap();

    assert_eq!(loaded.namespace, "github");
    assert_eq!(loaded.resource_uri, "https://example.com/mcp");
    assert_eq!(loaded.authorization_server, "https://auth.example.com");
    assert_eq!(loaded.access_token, "access-1");
    assert_eq!(loaded.refresh_token.as_deref(), Some("refresh-1"));
    assert_eq!(loaded.token_type, "Bearer");
    assert_eq!(loaded.scope.as_deref(), Some("repo read:user"));
    assert_eq!(loaded.expires_at.as_deref(), Some("2026-07-01T12:00:00Z"));
}

#[test]
fn token_store_returns_none_when_token_is_missing() {
    let file = NamedTempFile::new().unwrap();
    let connection = open_database(file.path()).unwrap();
    let store = OAuthTokenStore::new(connection);

    let loaded = store.load("github", "https://example.com/mcp").unwrap();

    assert!(loaded.is_none());
}

#[test]
fn token_store_saves_and_loads_oauth_client_by_authorization_server() {
    let file = NamedTempFile::new().unwrap();
    let connection = open_database(file.path()).unwrap();
    let store = OAuthTokenStore::new(connection);

    store
        .save_client(&OAuthClient {
            authorization_server: "https://auth.example.com".to_string(),
            client_id: "client-1".to_string(),
            client_secret: None,
        })
        .unwrap();

    let loaded = store
        .load_client("https://auth.example.com")
        .unwrap()
        .unwrap();

    assert_eq!(loaded.authorization_server, "https://auth.example.com");
    assert_eq!(loaded.client_id, "client-1");
    assert_eq!(loaded.client_secret, None);
}

#[test]
fn parse_resource_metadata_url_extracts_url_from_www_authenticate() {
    let header = r#"Bearer error="invalid_token", resource_metadata="https://ai-search.example/.well-known/oauth-protected-resource/mcp""#;

    let url = parse_resource_metadata_url(header).unwrap();

    assert_eq!(
        url,
        "https://ai-search.example/.well-known/oauth-protected-resource/mcp"
    );
}

#[test]
fn protected_resource_metadata_candidates_prefers_path_scoped_before_origin() {
    let upstream = Url::parse("https://ai-search.example/mcp").unwrap();

    let candidates = protected_resource_metadata_candidates(&upstream, None);

    assert_eq!(
        candidates[0].as_str(),
        "https://ai-search.example/.well-known/oauth-protected-resource/mcp"
    );
    assert_eq!(
        candidates[1].as_str(),
        "https://ai-search.example/.well-known/oauth-protected-resource"
    );
}

#[test]
fn protected_resource_metadata_candidates_prefers_challenge_url() {
    let upstream = Url::parse("https://ai-search.example/mcp").unwrap();
    let challenge =
        Some("https://ai-search.example/.well-known/oauth-protected-resource/mcp".to_string());

    let candidates = protected_resource_metadata_candidates(&upstream, challenge.as_deref());

    assert_eq!(
        candidates[0].as_str(),
        "https://ai-search.example/.well-known/oauth-protected-resource/mcp"
    );
    assert_eq!(candidates.len(), 2);
}

#[test]
fn protected_resource_metadata_candidates_falls_back_to_origin_for_root_path() {
    let upstream = Url::parse("https://mcp.example.com/").unwrap();

    let candidates = protected_resource_metadata_candidates(&upstream, None);

    assert_eq!(
        candidates[0].as_str(),
        "https://mcp.example.com/.well-known/oauth-protected-resource"
    );
}

#[test]
fn protected_resource_matches_upstream_accepts_canonical_resource() {
    let upstream = Url::parse("https://ai-search.example/mcp").unwrap();
    let metadata = ProtectedResourceMetadata {
        resource: Some("https://ai-search.example/mcp".to_string()),
        authorization_servers: vec![],
        scopes_supported: vec![],
    };

    assert!(protected_resource_matches_upstream(&metadata, &upstream));
}

#[test]
fn protected_resource_matches_upstream_rejects_missing_resource() {
    let upstream = Url::parse("https://ai-search.example/mcp").unwrap();
    let metadata = ProtectedResourceMetadata {
        resource: None,
        authorization_servers: vec![],
        scopes_supported: vec![],
    };

    assert!(!protected_resource_matches_upstream(&metadata, &upstream));
}

#[test]
fn protected_resource_matches_upstream_rejects_stale_resource() {
    let upstream = Url::parse("https://ai-search.example/mcp").unwrap();
    let metadata = ProtectedResourceMetadata {
        resource: Some("https://other.example/mcp".to_string()),
        authorization_servers: vec![],
        scopes_supported: vec![],
    };

    assert!(!protected_resource_matches_upstream(&metadata, &upstream));
}

#[test]
fn canonical_mcp_resource_uri_ignores_trailing_slash() {
    let with_slash = Url::parse("https://ai-search.example/mcp/").unwrap();
    let without_slash = Url::parse("https://ai-search.example/mcp").unwrap();

    assert_eq!(
        canonical_mcp_resource_uri(&with_slash),
        canonical_mcp_resource_uri(&without_slash)
    );
}

#[test]
fn canonical_mcp_resource_uri_preserves_query_string() {
    let tenant_a = Url::parse("https://host/mcp?tenant=a").unwrap();
    let tenant_b = Url::parse("https://host/mcp?tenant=b").unwrap();

    assert_ne!(
        canonical_mcp_resource_uri(&tenant_a),
        canonical_mcp_resource_uri(&tenant_b)
    );
}

#[test]
fn protected_resource_matches_upstream_rejects_different_query() {
    let upstream = Url::parse("https://host/mcp?tenant=a").unwrap();
    let metadata = ProtectedResourceMetadata {
        resource: Some("https://host/mcp?tenant=b".to_string()),
        authorization_servers: vec![],
        scopes_supported: vec![],
    };

    assert!(!protected_resource_matches_upstream(&metadata, &upstream));
}

#[test]
fn protected_resource_matches_upstream_accepts_matching_query() {
    let upstream = Url::parse("https://host/mcp?tenant=a").unwrap();
    let metadata = ProtectedResourceMetadata {
        resource: Some("https://host/mcp?tenant=a".to_string()),
        authorization_servers: vec![],
        scopes_supported: vec![],
    };

    assert!(protected_resource_matches_upstream(&metadata, &upstream));
}

#[test]
fn protected_resource_metadata_candidates_falls_back_to_origin_well_known() {
    let upstream = Url::parse("https://gitlab.example.com/api/v4/mcp").unwrap();

    let candidates = protected_resource_metadata_candidates(&upstream, None);

    assert_eq!(
        candidates[0].as_str(),
        "https://gitlab.example.com/.well-known/oauth-protected-resource/api/v4/mcp"
    );
    assert!(candidates.iter().any(
        |url| url.as_str() == "https://gitlab.example.com/.well-known/oauth-protected-resource"
    ));
}

#[test]
fn oauth_client_from_env_reads_namespace_scoped_variables() {
    std::env::set_var(
        "MCPLEASE_OAUTH_CLIENT_ID_AI_SEARCH_PROD",
        "pre-registered-id",
    );
    let client = oauth_client_from_env("ai-search-prod");
    std::env::remove_var("MCPLEASE_OAUTH_CLIENT_ID_AI_SEARCH_PROD");

    assert_eq!(
        client.as_ref().map(|entry| entry.client_id.as_str()),
        Some("pre-registered-id")
    );
}

#[test]
fn oauth_env_key_normalizes_namespace() {
    assert_eq!(
        oauth_env_key("ai-search-prod", "CLIENT_ID"),
        "MCPLEASE_OAUTH_CLIENT_ID_AI_SEARCH_PROD"
    );
}

#[test]
fn protected_resource_metadata_url_uses_upstream_origin() {
    let upstream_url = Url::parse("https://gitlab.example.com/api/v4/mcp").unwrap();

    let metadata_url = protected_resource_metadata_url(&upstream_url);

    assert_eq!(
        metadata_url.as_str(),
        "https://gitlab.example.com/.well-known/oauth-protected-resource"
    );
}

#[test]
fn authorization_server_metadata_url_uses_issuer_origin() {
    let issuer_url = Url::parse("https://mcp.fibery.io").unwrap();

    let metadata_url = authorization_server_metadata_url(&issuer_url);

    assert_eq!(
        metadata_url.as_str(),
        "https://mcp.fibery.io/.well-known/oauth-authorization-server"
    );
}

#[test]
fn authorization_server_metadata_candidates_prefer_rfc8414_then_path_append() {
    let issuer_url = Url::parse("https://mcp-platform-dev.wargaming.net/microsoft").unwrap();

    let candidates = authorization_server_metadata_candidates(&issuer_url);

    assert_eq!(
        candidates
            .iter()
            .map(Url::as_str)
            .collect::<Vec<_>>(),
        vec![
            "https://mcp-platform-dev.wargaming.net/.well-known/oauth-authorization-server/microsoft",
            "https://mcp-platform-dev.wargaming.net/microsoft/.well-known/oauth-authorization-server",
            "https://mcp-platform-dev.wargaming.net/.well-known/oauth-authorization-server",
        ]
    );
}

#[test]
fn authorization_server_metadata_candidates_fall_back_to_origin_for_path_issuers() {
    let issuer_url = Url::parse("https://mcp.fibery.io/mcp").unwrap();

    let candidates = authorization_server_metadata_candidates(&issuer_url);

    assert_eq!(
        candidates.last().map(Url::as_str),
        Some("https://mcp.fibery.io/.well-known/oauth-authorization-server")
    );
}

#[test]
fn select_oauth_scopes_prefers_mcp_scope() {
    let scopes = vec!["openid".to_string(), "mcp".to_string()];

    assert_eq!(select_oauth_scopes(&scopes).as_deref(), Some("mcp"));
}

#[test]
fn select_oauth_scopes_includes_openid_for_oidc_providers() {
    let scopes = vec![
        "profile".to_string(),
        "offline_access".to_string(),
        "openid".to_string(),
    ];

    assert_eq!(
        select_oauth_scopes(&scopes).as_deref(),
        Some("openid profile offline_access")
    );
}

#[test]
fn select_oauth_scopes_falls_back_to_first_supported_scope() {
    let scopes = vec!["read".to_string(), "write".to_string()];

    assert_eq!(select_oauth_scopes(&scopes).as_deref(), Some("read"));
}

#[test]
fn pkce_s256_challenge_matches_rfc7636_example() {
    let challenge = pkce_s256_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");

    assert_eq!(challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
}

#[test]
fn oauth_timestamp_is_stored_without_fractional_seconds() {
    let timestamp = time::OffsetDateTime::from_unix_timestamp(1_782_916_091)
        .unwrap()
        .replace_nanosecond(570_271_000)
        .unwrap();

    assert_eq!(format_oauth_timestamp(timestamp), "2026-07-01T14:28:11Z");
}

#[tokio::test]
async fn database_provider_refreshes_expired_token_before_returning_bearer() {
    let auth_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/.well-known/oauth-authorization-server"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "authorization_endpoint": format!("{}/oauth/authorize", auth_server.uri()),
            "token_endpoint": format!("{}/oauth/token", auth_server.uri())
        })))
        .expect(1)
        .mount(&auth_server)
        .await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains("grant_type=refresh_token"))
        .and(body_string_contains("refresh_token=refresh-1"))
        .and(body_string_contains("client_id=client-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "access-2",
            "refresh_token": "refresh-2",
            "token_type": "Bearer",
            "scope": "mcp",
            "expires_in": 7200
        })))
        .expect(1)
        .mount(&auth_server)
        .await;

    let file = NamedTempFile::new().unwrap();
    let store = OAuthTokenStore::new(open_database(file.path()).unwrap());
    store
        .save_client(&OAuthClient {
            authorization_server: auth_server.uri(),
            client_id: "client-1".to_string(),
            client_secret: None,
        })
        .unwrap();
    store
        .save(&OAuthToken {
            namespace: "gitlab".to_string(),
            resource_uri: "https://gitlab.example.com/api/v4/mcp".to_string(),
            authorization_server: auth_server.uri(),
            access_token: "access-1".to_string(),
            refresh_token: Some("refresh-1".to_string()),
            token_type: "Bearer".to_string(),
            scope: Some("mcp".to_string()),
            expires_at: Some("2026-07-01T00:00:00Z".to_string()),
        })
        .unwrap();

    let provider = DatabaseOAuthTokenProvider::new(file.path().to_path_buf());
    let bearer = provider
        .bearer_token("gitlab", "https://gitlab.example.com/api/v4/mcp")
        .unwrap();

    assert_eq!(bearer.as_deref(), Some("access-2"));

    let loaded = OAuthTokenStore::new(open_database(file.path()).unwrap())
        .load("gitlab", "https://gitlab.example.com/api/v4/mcp")
        .unwrap()
        .unwrap();
    assert_eq!(loaded.access_token, "access-2");
    assert_eq!(loaded.refresh_token.as_deref(), Some("refresh-2"));
}

#[tokio::test]
async fn database_provider_refresh_times_out_slow_authorization_metadata() {
    let auth_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/.well-known/oauth-authorization-server"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_secs(35))
                .set_body_json(serde_json::json!({
                    "authorization_endpoint": format!("{}/oauth/authorize", auth_server.uri()),
                    "token_endpoint": format!("{}/oauth/token", auth_server.uri())
                })),
        )
        .expect(1)
        .mount(&auth_server)
        .await;

    let file = NamedTempFile::new().unwrap();
    let store = OAuthTokenStore::new(open_database(file.path()).unwrap());
    store
        .save_client(&OAuthClient {
            authorization_server: auth_server.uri(),
            client_id: "client-1".to_string(),
            client_secret: None,
        })
        .unwrap();
    store
        .save(&OAuthToken {
            namespace: "gitlab".to_string(),
            resource_uri: "https://gitlab.example.com/api/v4/mcp".to_string(),
            authorization_server: auth_server.uri(),
            access_token: "access-1".to_string(),
            refresh_token: Some("refresh-1".to_string()),
            token_type: "Bearer".to_string(),
            scope: Some("mcp".to_string()),
            expires_at: Some("2026-07-01T00:00:00Z".to_string()),
        })
        .unwrap();

    let provider = DatabaseOAuthTokenProvider::new_with_http_timeout(
        file.path().to_path_buf(),
        Duration::from_millis(50),
    );
    let started = Instant::now();
    let error = provider
        .bearer_token("gitlab", "https://gitlab.example.com/api/v4/mcp")
        .unwrap_err();

    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(
        matches!(
            &error,
            McpleaseError::UpstreamAuthRequired { namespace, .. } if namespace == "gitlab"
        ),
        "expected UpstreamAuthRequired, got {error}"
    );
}

#[tokio::test]
async fn database_provider_maps_failed_refresh_to_auth_required() {
    let auth_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/.well-known/oauth-authorization-server"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "authorization_endpoint": format!("{}/oauth/authorize", auth_server.uri()),
            "token_endpoint": format!("{}/oauth/token", auth_server.uri())
        })))
        .expect(1)
        .mount(&auth_server)
        .await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
            "error": "invalid_grant"
        })))
        .expect(1)
        .mount(&auth_server)
        .await;

    let file = NamedTempFile::new().unwrap();
    let store = OAuthTokenStore::new(open_database(file.path()).unwrap());
    store
        .save_client(&OAuthClient {
            authorization_server: auth_server.uri(),
            client_id: "client-1".to_string(),
            client_secret: None,
        })
        .unwrap();
    store
        .save(&OAuthToken {
            namespace: "ai-search-prod".to_string(),
            resource_uri: "https://ai-search-mcp.wargaming.net/mcp".to_string(),
            authorization_server: auth_server.uri(),
            access_token: "access-1".to_string(),
            refresh_token: Some("refresh-1".to_string()),
            token_type: "Bearer".to_string(),
            scope: Some("openid".to_string()),
            expires_at: Some("2026-07-01T00:00:00Z".to_string()),
        })
        .unwrap();

    let provider = DatabaseOAuthTokenProvider::new(file.path().to_path_buf());
    let error = provider
        .bearer_token(
            "ai-search-prod",
            "https://ai-search-mcp.wargaming.net/mcp",
        )
        .unwrap_err();

    assert!(matches!(
        error,
        McpleaseError::UpstreamAuthRequired { namespace, .. } if namespace == "ai-search-prod"
    ));
}

#[test]
fn database_provider_returns_fresh_token_without_refresh() {
    let file = NamedTempFile::new().unwrap();
    let expires_at =
        format_oauth_timestamp(time::OffsetDateTime::now_utc() + time::Duration::hours(1));
    let store = OAuthTokenStore::new(open_database(file.path()).unwrap());
    store
        .save_client(&OAuthClient {
            authorization_server: "https://auth.example.com".to_string(),
            client_id: "client-1".to_string(),
            client_secret: None,
        })
        .unwrap();
    store
        .save(&OAuthToken {
            namespace: "gitlab".to_string(),
            resource_uri: "https://gitlab.example.com/api/v4/mcp".to_string(),
            authorization_server: "https://auth.example.com".to_string(),
            access_token: "access-1".to_string(),
            refresh_token: Some("refresh-1".to_string()),
            token_type: "Bearer".to_string(),
            scope: Some("mcp".to_string()),
            expires_at: Some(expires_at),
        })
        .unwrap();

    let provider = DatabaseOAuthTokenProvider::new(file.path().to_path_buf());
    let bearer = provider
        .bearer_token("gitlab", "https://gitlab.example.com/api/v4/mcp")
        .unwrap();

    assert_eq!(bearer.as_deref(), Some("access-1"));
}
