use mcplease::client_events::ClientEventHub;

#[tokio::test]
async fn hub_delivers_notification_to_subscriber() {
    let hub = ClientEventHub::new();
    let mut rx = hub.subscribe("session-1".to_string()).await;

    hub.broadcast_tools_list_changed().await;

    let message: serde_json::Value =
        serde_json::from_str(&rx.recv().await.expect("notification")).unwrap();
    assert_eq!(message["method"], "notifications/tools/list_changed");
}

#[tokio::test]
async fn hub_unsubscribes_when_receiver_drops() {
    let hub = ClientEventHub::new();
    {
        let _rx = hub.subscribe("session-1".to_string()).await;
        assert_eq!(hub.subscriber_count().await, 1);
    }

    tokio::time::sleep(std::time::Duration::from_secs(3)).await;

    assert_eq!(hub.subscriber_count().await, 0);
}
