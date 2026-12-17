//! Streamable HTTP transport: spawns `openpoly-mcp --http 127.0.0.1:0` and
//! talks to it with raw HTTP/1.1 over a keep-alive connection.

use openpoly_index::{Callbacks, DatabaseApi, Indexer, Job};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::sync::Arc;

struct Resp {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}
impl Resp {
    fn header(&self, n: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| v.as_str())
    }
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap()
    }
}

fn send(r: &mut BufReader<TcpStream>, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Resp {
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\n", body.len());
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    r.get_mut().write_all(req.as_bytes()).unwrap();
    let mut line = String::new();
    r.read_line(&mut line).unwrap();
    let status = line.split_whitespace().nth(1).unwrap().parse().unwrap();
    let mut headers = Vec::new();
    loop {
        let mut h = String::new();
        r.read_line(&mut h).unwrap();
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        let (k, v) = h.split_once(':').unwrap();
        headers.push((k.trim().to_string(), v.trim().to_string()));
    }
    let len: usize = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-length")).unwrap().1.parse().unwrap();
    let mut b = vec![0; len];
    r.read_exact(&mut b).unwrap();
    Resp { status, headers, body: String::from_utf8(b).unwrap() }
}

#[test]
fn streamable_http() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let lib = tmp.path().join("lib");
    std::fs::create_dir_all(lib.join("BrickWall")).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(lib.join("BrickWall").join("BrickWall.obj"), "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
    let db = Arc::new(DatabaseApi::open(&data.join("library.sqlite")).unwrap());
    Indexer::new(db.clone(), &[], Callbacks::noop()).run(Job::AddLibrary(lib.clone())).unwrap();
    drop(db);

    let mut child = Command::new(env!("CARGO_BIN_EXE_openpoly-mcp"))
        .args(["--data-dir"])
        .arg(&data)
        .args(["--http", "127.0.0.1:0"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = BufReader::new(child.stderr.take().unwrap());
    let mut banner = String::new();
    err.read_line(&mut banner).unwrap();
    let url = banner.trim().rsplit(' ').next().unwrap().to_string();
    let hostport = url.trim_start_matches("http://").trim_end_matches("/mcp").to_string();
    assert!(hostport.starts_with("127.0.0.1:"), "{banner}");

    let mut c = BufReader::new(TcpStream::connect(&hostport).unwrap());
    let both = ("Accept", "application/json, text/event-stream");
    let ct = ("Content-Type", "application/json");

    let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}});
    let r = send(&mut c, "POST", "/mcp", &[both, ct], &init.to_string());
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.header("content-type"), Some("application/json"));
    assert_eq!(r.json()["result"]["protocolVersion"], "2025-06-18");
    let sid = r.header("mcp-session-id").expect("session id").to_string();
    let s = ("Mcp-Session-Id", sid.as_str());

    // Notification: 202, no body. Same keep-alive connection.
    let r = send(&mut c, "POST", "/mcp", &[both, ct, s], r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    assert_eq!(r.status, 202);
    assert!(r.body.is_empty());

    let r = send(&mut c, "POST", "/mcp", &[both, ct, s], r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
    assert_eq!(r.status, 200);
    let tools: Vec<String> = r.json()["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    assert!(tools.contains(&"search_assets".to_string()), "{tools:?}");

    // SSE response when the client accepts only text/event-stream.
    let call = json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"search_assets","arguments":{"query":"brick"}}});
    let r = send(&mut c, "POST", "/mcp", &[("Accept", "text/event-stream"), ct, s], &call.to_string());
    assert_eq!(r.status, 200);
    assert_eq!(r.header("content-type"), Some("text/event-stream"));
    let data_line = r.body.lines().find_map(|l| l.strip_prefix("data: ")).unwrap();
    let v: Value = serde_json::from_str(data_line).unwrap();
    assert_eq!(v["id"], 3);
    assert!(v["result"]["content"][0]["text"].as_str().unwrap().contains("BrickWall"), "{v}");

    // Errors: unknown session, bad origin, GET stream, wrong path, parse error.
    let r = send(&mut c, "POST", "/mcp", &[both, ct, ("Mcp-Session-Id", "nope")], r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#);
    assert_eq!(r.status, 404);
    let r = send(&mut c, "POST", "/mcp", &[both, ct, ("Origin", "https://evil.example")], r#"{"jsonrpc":"2.0","id":5,"method":"tools/list"}"#);
    assert_eq!(r.status, 403);
    let r = send(&mut c, "POST", "/mcp", &[both, ct, ("Origin", "http://localhost:5173"), s], r#"{"jsonrpc":"2.0","id":6,"method":"tools/list"}"#);
    assert_eq!(r.status, 200);
    let r = send(&mut c, "GET", "/mcp", &[("Accept", "text/event-stream"), s], "");
    assert_eq!(r.status, 405);
    let r = send(&mut c, "POST", "/other", &[both, ct], "{}");
    assert_eq!(r.status, 404);
    let r = send(&mut c, "POST", "/mcp", &[both, ct, s], "{not json");
    assert_eq!(r.status, 400);
    assert_eq!(r.json()["error"]["code"], -32700);

    // End the session; afterwards it is unknown.
    let r = send(&mut c, "DELETE", "/mcp", &[s], "");
    assert_eq!(r.status, 200);
    let r = send(&mut c, "POST", "/mcp", &[both, ct, s], r#"{"jsonrpc":"2.0","id":7,"method":"tools/list"}"#);
    assert_eq!(r.status, 404);

    let _ = child.kill();
    let _ = child.wait();
}
