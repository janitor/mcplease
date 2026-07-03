use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use uuid::Uuid;

const SESSION_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_SESSIONS: usize = 4096;

#[derive(Clone)]
struct ClientSession {
    client_name: String,
    last_seen: Instant,
}

#[derive(Clone, Default)]
pub struct ClientSessions {
    inner: Arc<Mutex<HashMap<String, ClientSession>>>,
}

impl ClientSessions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self, client_name: String) -> String {
        let session_id = Uuid::new_v4().to_string();
        let now = Instant::now();
        let mut inner = self.inner.lock().expect("client sessions lock");
        cleanup_expired(&mut inner, now);
        inner.insert(
            session_id.clone(),
            ClientSession {
                client_name,
                last_seen: now,
            },
        );
        cleanup_expired(&mut inner, now);
        session_id
    }

    pub fn client_name(&self, session_id: &str) -> Option<String> {
        let now = Instant::now();
        let mut inner = self.inner.lock().expect("client sessions lock");
        cleanup_expired(&mut inner, now);
        let session = inner.get_mut(session_id)?;
        session.last_seen = now;
        Some(session.client_name.clone())
    }
}

fn cleanup_expired(inner: &mut HashMap<String, ClientSession>, now: Instant) {
    inner.retain(|_, session| now.duration_since(session.last_seen) <= SESSION_TTL);

    if inner.len() > MAX_SESSIONS {
        let mut sessions: Vec<_> = inner
            .iter()
            .map(|(id, session)| (id.clone(), session.last_seen))
            .collect();
        sessions.sort_by_key(|(_, last_seen)| *last_seen);
        for (id, _) in sessions.into_iter().take(inner.len() - MAX_SESSIONS) {
            inner.remove(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_are_capped_after_many_registers() {
        let sessions = ClientSessions::new();

        for index in 0..5000 {
            sessions.register(format!("client-{index}"));
        }

        assert!(sessions.inner.lock().expect("client sessions lock").len() <= 4096);
    }
}
