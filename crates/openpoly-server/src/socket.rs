//! TCP socket server for DCC plugins: newline-delimited JSON (inferred
//! framing, requirements A5), `register_session` handshake and broadcasts.

use crate::backend::Backend;
use crate::sessions::Transport;
use futures::{SinkExt, StreamExt};
use openpoly_core::BackendEvent;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::broadcast::error::RecvError;
use tokio_util::codec::{Framed, LinesCodec};

pub const MAX_LINE: usize = 4 * 1024 * 1024;
pub const MAX_CLIENT_NAME: usize = 128;

fn server_error(message: &str) -> String {
    json!({"message_type": "server_error", "message": message}).to_string()
}

/// Starts the accept loop, the event-bus fan-out and the session sweeper.
pub fn spawn(rt: &tokio::runtime::Runtime, backend: Backend, listener: std::net::TcpListener) {
    let b = backend.clone();
    rt.spawn(async move {
        let listener = match tokio::net::TcpListener::from_std(listener) {
            Ok(l) => l,
            Err(err) => {
                tracing::error!("socket listener failed: {err}");
                return;
            }
        };
        loop {
            match listener.accept().await {
                Ok((stream, peer)) => {
                    tokio::spawn(handle(b.clone(), stream, peer));
                }
                Err(err) => {
                    tracing::warn!("socket accept failed: {err}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    });

    let b = backend.clone();
    let mut rx = backend.subscribe();
    rt.spawn(async move {
        loop {
            match rx.recv().await {
                Ok(BackendEvent::ImportAsset { session_id, results }) => {
                    b.sessions().send_to(&session_id, &json!({"message_type": "import_asset", "results": results}));
                }
                Ok(ev) if ev.is_broadcast() => {
                    if let Ok(v) = serde_json::to_value(&ev) {
                        b.sessions().broadcast(&v);
                    }
                }
                Ok(_) => {}
                Err(RecvError::Lagged(n)) => tracing::warn!("socket fan-out lagged by {n} events"),
                Err(RecvError::Closed) => break,
            }
        }
    });

    let b = backend;
    rt.spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        loop {
            tick.tick().await;
            for (session_id, client_name) in b.sessions().sweep(Instant::now()) {
                b.emit(BackendEvent::SoftwareDisconnected { session_id, client_name });
            }
        }
    });
}

async fn handle(backend: Backend, stream: TcpStream, peer: SocketAddr) {
    let framed = Framed::new(stream, LinesCodec::new_with_max_length(MAX_LINE));
    let (mut sink, mut lines) = framed.split();
    let (tx, mut out) = tokio::sync::mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        while let Some(msg) = out.recv().await {
            if sink.send(msg).await.is_err() {
                break;
            }
        }
    });
    let mut session: Option<String> = None;
    while let Some(line) = lines.next().await {
        let line = match line {
            Ok(l) => l,
            Err(err) => {
                tracing::warn!("closing socket client {peer}: {err}");
                break;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        let msg: Option<Value> = serde_json::from_str::<Value>(&line).ok().filter(|v| v.get("message_type").and_then(Value::as_str).is_some());
        let Some(msg) = msg else {
            let _ = tx.send(server_error("Invalid JSON received, missing message_type field"));
            continue;
        };
        match msg["message_type"].as_str().unwrap_or_default() {
            "register_session" => {
                let name = msg.get("client_name").and_then(Value::as_str).unwrap_or_default().to_string();
                if name.is_empty() || name.chars().count() > MAX_CLIENT_NAME {
                    let _ = tx.send(server_error("register_session needs a client_name (at most 128 characters)"));
                    continue;
                }
                if let Some(old) = session.take() {
                    backend.sessions().remove(&old);
                }
                let mut meta = msg.clone();
                if let Some(obj) = meta.as_object_mut() {
                    obj.remove("message_type");
                }
                let rec = (backend.clone(), meta.clone());
                tokio::task::spawn_blocking(move || rec.0.dcc_record_connection(&rec.1));
                let (id, replaced) = backend.sessions().register(meta, Transport::Socket(tx.clone()));
                let _ = tx.send(json!({"message_type": "session_registered", "results": {"session_id": id}}).to_string());
                if let Some((old, client_name)) = replaced {
                    backend.emit(BackendEvent::SoftwareDisconnected { session_id: old, client_name });
                }
                backend.emit(BackendEvent::SoftwareConnected { session_id: id.clone(), client_name: name });
                session = Some(id);
            }
            "focus_window" => {
                if peer.ip().is_loopback() {
                    backend.emit(BackendEvent::FocusWindow);
                }
            }
            _ => {
                if let Some(id) = &session {
                    backend.sessions().touch(id);
                }
            }
        }
    }
    drop(tx);
    if let Some(id) = session {
        if let Some((session_id, client_name)) = backend.sessions().remove(&id) {
            backend.emit(BackendEvent::SoftwareDisconnected { session_id, client_name });
        }
    }
    writer.abort();
}
