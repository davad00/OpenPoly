//! MCP Streamable HTTP transport (spec 2025-06-18), std-only.
//!
//! One endpoint (default `/mcp`):
//! - `POST`: body is one JSON-RPC message. Requests get the response as
//!   `application/json`, or as a single `text/event-stream` event when the
//!   client's `Accept` lists only `text/event-stream`. Notifications and
//!   responses get `202 Accepted` with no body.
//! - `GET`: `405`; the server never sends server-initiated messages.
//! - `DELETE`: ends the session (`200`).
//!
//! `initialize` returns an `Mcp-Session-Id` header. Requests carrying an
//! unknown session id get `404` so the client re-initialises. Requests with an
//! `Origin` header that is not a loopback origin get `403` (DNS-rebinding
//! protection, as the spec requires).

use crate::Server;
use serde_json::Value;
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAX_BODY: usize = 8 * 1024 * 1024;

pub struct HttpServer {
    server: Arc<Server>,
    path: String,
    sessions: Arc<Mutex<HashSet<String>>>,
}

struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

impl HttpServer {
    pub fn new(server: Server, path: &str) -> Self {
        let path = if path.starts_with('/') { path.to_string() } else { format!("/{path}") };
        Self { server: Arc::new(server), path, sessions: Arc::default() }
    }

    /// Accepts connections forever, one thread per connection.
    pub fn serve(&self, listener: TcpListener) {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let server = self.server.clone();
            let sessions = self.sessions.clone();
            let path = self.path.clone();
            std::thread::spawn(move || handle_conn(stream, &server, &sessions, &path));
        }
    }
}

fn handle_conn(mut stream: TcpStream, server: &Server, sessions: &Mutex<HashSet<String>>, path: &str) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let Ok(clone) = stream.try_clone() else { return };
    let mut reader = BufReader::new(clone);
    // Keep-alive: serve requests until the client closes or an error occurs.
    loop {
        let req = match read_request(&mut reader) {
            Ok(Some(r)) => r,
            Ok(None) => return,
            Err(status) => {
                let _ = respond(&mut stream, status, &[], "text/plain", b"bad request", true);
                return;
            }
        };
        let close = req.header("connection").is_some_and(|c| c.eq_ignore_ascii_case("close"));
        let (status, headers, ctype, body) = route(&req, server, sessions, path);
        if respond(&mut stream, status, &headers, ctype, &body, close).is_err() || close {
            return;
        }
    }
}

fn read_request(r: &mut impl BufRead) -> Result<Option<Request>, u16> {
    let mut line = String::new();
    if r.read_line(&mut line).map_err(|_| 400u16)? == 0 {
        return Ok(None);
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().ok_or(400u16)?.to_string();
    let target = parts.next().ok_or(400u16)?;
    let path = target.split('?').next().unwrap_or("").to_string();
    let mut headers = Vec::new();
    loop {
        let mut h = String::new();
        if r.read_line(&mut h).map_err(|_| 400u16)? == 0 {
            return Err(400);
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let mut req = Request { method, path, headers, body: Vec::new() };
    if req.header("transfer-encoding").is_some_and(|t| t.to_ascii_lowercase().contains("chunked")) {
        return Err(411);
    }
    let len: usize = req.header("content-length").map(|v| v.parse().map_err(|_| 400u16)).transpose()?.unwrap_or(0);
    if len > MAX_BODY {
        return Err(413);
    }
    req.body = vec![0; len];
    r.read_exact(&mut req.body).map_err(|_| 400u16)?;
    Ok(Some(req))
}

/// True for absent origins and loopback origins (`http://localhost:*`, `127.0.0.1`, `[::1]`).
fn origin_allowed(origin: Option<&str>) -> bool {
    let Some(o) = origin else { return true };
    let rest = o.split_once("://").map(|(_, r)| r).unwrap_or(o);
    let host = if rest.starts_with('[') {
        rest.split(']').next().map(|h| format!("{h}]")).unwrap_or_default()
    } else {
        rest.split([':', '/']).next().unwrap_or("").to_string()
    };
    matches!(host.to_ascii_lowercase().as_str(), "localhost" | "127.0.0.1" | "[::1]")
}

type Reply = (u16, Vec<(String, String)>, &'static str, Vec<u8>);

fn route(req: &Request, server: &Server, sessions: &Mutex<HashSet<String>>, path: &str) -> Reply {
    let plain = |s: u16, m: &str| (s, vec![], "text/plain", m.as_bytes().to_vec());
    if req.path != path {
        return plain(404, "not found");
    }
    if !origin_allowed(req.header("origin")) {
        return plain(403, "origin not allowed");
    }
    let sid = req.header("mcp-session-id").map(str::to_string);
    match req.method.as_str() {
        "GET" => (405, vec![("Allow".into(), "POST, DELETE".into())], "text/plain", b"no server-initiated stream".to_vec()),
        "DELETE" => match sid {
            Some(s) if sessions.lock().unwrap().remove(&s) => plain(200, "session ended"),
            Some(_) => plain(404, "unknown session"),
            None => plain(400, "missing Mcp-Session-Id"),
        },
        "POST" => {
            let msg: Value = match serde_json::from_slice(&req.body) {
                Ok(v) => v,
                Err(e) => {
                    let body = crate::err_resp(Value::Null, -32700, &format!("parse error: {e}")).to_string();
                    return (400, vec![], "application/json", body.into_bytes());
                }
            };
            let is_init = msg.get("method").and_then(Value::as_str) == Some("initialize");
            if !is_init {
                if let Some(s) = &sid {
                    if !sessions.lock().unwrap().contains(s) {
                        return plain(404, "unknown session");
                    }
                }
            }
            let Some(resp) = server.handle(&msg) else {
                return (202, vec![], "text/plain", Vec::new());
            };
            let mut headers = Vec::new();
            if is_init {
                let id = new_session_id();
                sessions.lock().unwrap().insert(id.clone());
                headers.push(("Mcp-Session-Id".into(), id));
            }
            let accept = req.header("accept").unwrap_or("");
            if accept.contains("text/event-stream") && !accept.contains("application/json") {
                let body = format!("event: message\ndata: {resp}\n\n");
                (200, headers, "text/event-stream", body.into_bytes())
            } else {
                (200, headers, "application/json", resp.to_string().into_bytes())
            }
        }
        _ => plain(405, "method not allowed"),
    }
}

fn new_session_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&(t, n, std::process::id()), &mut h);
    format!("{:016x}{:016x}", std::hash::Hasher::finish(&h), t as u64 ^ n)
}

fn respond(s: &mut TcpStream, status: u16, headers: &[(String, String)], ctype: &str, body: &[u8], close: bool) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        411 => "Length Required",
        413 => "Payload Too Large",
        _ => "Error",
    };
    let mut head = format!("HTTP/1.1 {status} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n", body.len());
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str(if close { "Connection: close\r\n\r\n" } else { "Connection: keep-alive\r\n\r\n" });
    s.write_all(head.as_bytes())?;
    s.write_all(body)?;
    s.flush()
}

#[cfg(test)]
mod tests {
    use super::origin_allowed;
    #[test]
    fn origins() {
        assert!(origin_allowed(None));
        assert!(origin_allowed(Some("http://localhost:3000")));
        assert!(origin_allowed(Some("http://127.0.0.1")));
        assert!(origin_allowed(Some("http://[::1]:8080")));
        assert!(!origin_allowed(Some("https://evil.example")));
        assert!(!origin_allowed(Some("http://localhost.evil.example")));
    }
}
