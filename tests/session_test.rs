use mcplease::session::ClientSessions;

#[test]
fn register_and_lookup_client_name() {
    let sessions = ClientSessions::new();
    let id = sessions.register("cursor".to_string());
    assert_eq!(sessions.client_name(&id), Some("cursor".to_string()));
    assert_eq!(sessions.client_name("missing"), None);
}
