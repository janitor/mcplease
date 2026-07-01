use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use uuid::Uuid;

#[derive(Clone, Default)]
pub struct ClientSessions {
    inner: Arc<Mutex<HashMap<String, String>>>,
}

impl ClientSessions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self, client_name: String) -> String {
        let session_id = Uuid::new_v4().to_string();
        self.inner
            .lock()
            .expect("client sessions lock")
            .insert(session_id.clone(), client_name);
        session_id
    }

    pub fn client_name(&self, session_id: &str) -> Option<String> {
        self.inner
            .lock()
            .expect("client sessions lock")
            .get(session_id)
            .cloned()
    }
}
