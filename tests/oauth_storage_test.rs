use mcplease::{
    oauth::{OAuthToken, OAuthTokenStore},
    storage::open_database,
};
use tempfile::NamedTempFile;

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
