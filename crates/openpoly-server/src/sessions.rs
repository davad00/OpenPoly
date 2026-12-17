//! Connected clients (socket, HTTP-polling and the in-process UI).

use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

pub const HTTP_QUEUE_CAP: usize = 256;
pub const INACTIVE_AFTER: Duration = Duration::from_secs(30);
pub const HTTP_DROP_AFTER: Duration = Duration::from_secs(600);

pub enum Transport {
    Socket(UnboundedSender<String>),
    Http(VecDeque<Value>),
    InProcess,
}

pub struct Session {
    pub client_name: String,
    pub metadata: Value,
    pub last_seen: Instant,
    pub active: bool,
    transport: Transport,
}

#[derive(Default)]
pub struct Sessions {
    inner: Mutex<HashMap<String, Session>>,
}

/// (session id, client name)
pub type SessionRef = (String, String);

impl Sessions {
    /// Registers a session. A previous session with the same `client_name`
    /// is replaced and returned.
    pub fn register(&self, metadata: Value, transport: Transport) -> (String, Option<SessionRef>) {
        let client_name = metadata.get("client_name").and_then(Value::as_str).unwrap_or_default().to_string();
        let id = uuid::Uuid::new_v4().to_string();
        let mut map = self.inner.lock().unwrap();
        let old = map.iter().find(|(_, s)| s.client_name == client_name).map(|(k, _)| k.clone());
        let replaced = old.and_then(|k| map.remove(&k).map(|s| (k, s.client_name)));
        map.insert(id.clone(), Session { client_name, metadata, last_seen: Instant::now(), active: true, transport });
        (id, replaced)
    }

    pub fn remove(&self, id: &str) -> Option<SessionRef> {
        self.inner.lock().unwrap().remove(id).map(|s| (id.to_string(), s.client_name))
    }

    pub fn contains(&self, id: &str) -> bool {
        self.inner.lock().unwrap().contains_key(id)
    }

    pub fn touch(&self, id: &str) {
        if let Some(s) = self.inner.lock().unwrap().get_mut(id) {
            s.last_seen = Instant::now();
            s.active = true;
        }
    }

    pub fn client_name(&self, id: &str) -> Option<String> {
        self.inner.lock().unwrap().get(id).map(|s| s.client_name.clone())
    }

    /// Queued messages of an HTTP session, oldest first (the queue is emptied).
    pub fn messages(&self, id: &str) -> Option<Vec<Value>> {
        let mut map = self.inner.lock().unwrap();
        let s = map.get_mut(id)?;
        s.last_seen = Instant::now();
        s.active = true;
        Some(match &mut s.transport {
            Transport::Http(q) => q.drain(..).collect(),
            _ => Vec::new(),
        })
    }

    /// `{session_id: metadata}` with an `active` flag.
    pub fn connected_metadata(&self) -> serde_json::Map<String, Value> {
        self.inner
            .lock()
            .unwrap()
            .iter()
            .map(|(id, s)| {
                let mut m = s.metadata.clone();
                if let Some(obj) = m.as_object_mut() {
                    obj.insert("active".into(), Value::Bool(s.active));
                }
                (id.clone(), m)
            })
            .collect()
    }

    /// Ids of sessions whose client name satisfies `pred`.
    pub fn find(&self, pred: impl Fn(&str) -> bool) -> Vec<String> {
        self.inner.lock().unwrap().iter().filter(|(_, s)| pred(&s.client_name)).map(|(k, _)| k.clone()).collect()
    }

    fn deliver(transport: &mut Transport, msg: &Value) -> bool {
        match transport {
            Transport::Socket(tx) => tx.send(msg.to_string()).is_ok(),
            Transport::Http(q) => {
                if q.len() >= HTTP_QUEUE_CAP {
                    q.pop_front();
                }
                q.push_back(msg.clone());
                true
            }
            Transport::InProcess => true,
        }
    }

    pub fn broadcast(&self, msg: &Value) {
        for s in self.inner.lock().unwrap().values_mut() {
            Self::deliver(&mut s.transport, msg);
        }
    }

    pub fn send_to(&self, id: &str, msg: &Value) -> bool {
        self.inner.lock().unwrap().get_mut(id).is_some_and(|s| Self::deliver(&mut s.transport, msg))
    }

    /// Marks idle sessions inactive and drops idle HTTP sessions.
    pub fn sweep(&self, now: Instant) -> Vec<SessionRef> {
        let mut map = self.inner.lock().unwrap();
        let mut dropped = Vec::new();
        map.retain(|id, s| {
            let idle = now.saturating_duration_since(s.last_seen);
            if idle >= INACTIVE_AFTER {
                s.active = false;
            }
            let drop = matches!(s.transport, Transport::Http(_)) && idle >= HTTP_DROP_AFTER;
            if drop {
                dropped.push((id.clone(), s.client_name.clone()));
            }
            !drop
        });
        dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn register_replace_queue_and_sweep() {
        let s = Sessions::default();
        let (a, none) = s.register(json!({"client_name": "blender"}), Transport::Http(VecDeque::new()));
        assert!(none.is_none());
        let (b, replaced) = s.register(json!({"client_name": "blender"}), Transport::Http(VecDeque::new()));
        assert_eq!(replaced, Some((a.clone(), "blender".into())));
        assert!(!s.contains(&a) && s.contains(&b));
        for i in 0..300 {
            s.broadcast(&json!({"n": i}));
        }
        let msgs = s.messages(&b).unwrap();
        assert_eq!(msgs.len(), HTTP_QUEUE_CAP);
        assert_eq!(msgs[0]["n"], 300 - HTTP_QUEUE_CAP);
        assert!(s.sweep(Instant::now() + Duration::from_secs(31)).is_empty());
        assert_eq!(s.connected_metadata()[&b]["active"], false);
        assert_eq!(s.sweep(Instant::now() + Duration::from_secs(601)).len(), 1);
        assert!(!s.contains(&b));
    }
}
