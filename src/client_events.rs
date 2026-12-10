use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::sync::{broadcast, watch, RwLock};

const HUB_CAPACITY: usize = 64;

#[derive(Clone, Default)]
pub struct ClientEventHub {
    inner: Arc<RwLock<HashMap<String, broadcast::Sender<String>>>>,
    closed: Arc<watch::Sender<bool>>,
}

impl ClientEventHub {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn subscribe(&self, session_id: String) -> broadcast::Receiver<String> {
        let sender = {
            let mut inner = self.inner.write().await;
            inner
                .entry(session_id.clone())
                .or_insert_with(|| broadcast::channel(HUB_CAPACITY).0)
                .clone()
        };

        let monitor = sender.clone();
        let hub = self.clone();
        let session_id_for_cleanup = session_id.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                if monitor.receiver_count() == 0 {
                    hub.unsubscribe(&session_id_for_cleanup).await;
                    break;
                }
            }
        });

        sender.subscribe()
    }

    pub async fn unsubscribe(&self, session_id: &str) {
        let mut inner = self.inner.write().await;
        inner.remove(session_id);
    }

    pub async fn broadcast_tools_list_changed(&self) {
        let payload = json!({
            "jsonrpc": "2.0",
            "method": "notifications/tools/list_changed"
        })
        .to_string();
        self.broadcast_raw(payload).await;
    }

    async fn broadcast_raw(&self, payload: String) {
        let inner = self.inner.read().await;
        for sender in inner.values() {
            let _ = sender.send(payload.clone());
        }
    }

    /// Ends every open event stream, so shutdown doesn't wait for clients to
    /// disconnect.
    pub fn close(&self) {
        self.closed.send_replace(true);
    }

    /// Completes once the hub is closed.
    pub fn closed(&self) -> impl Future<Output = ()> + Send + 'static {
        let mut closed = self.closed.subscribe();
        async move {
            let _ = closed.wait_for(|closed| *closed).await;
        }
    }

    pub async fn subscriber_count(&self) -> usize {
        self.inner.read().await.len()
    }
}
