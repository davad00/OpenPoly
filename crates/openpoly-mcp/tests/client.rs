//! Scripted MCP client: spawns the `openpoly-mcp` binary over stdio and runs
//! initialize, tools/list and one call per tool against a generated library.

use openpoly_index::{Callbacks, DatabaseApi, Indexer, Job};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::Arc;

// 1x1 PNG.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0x0D, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1F,
    0x15, 0xC4, 0x89, 0, 0, 0, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0xF0, 0x1F, 0, 0x05, 0x00, 0x01, 0xFF,
    0x89, 0x99, 0x3D, 0x1D, 0, 0, 0, 0, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

#[test]
fn scripted_client() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let lib = tmp.path().join("lib");
    std::fs::create_dir_all(lib.join("Bricks")).unwrap();
    std::fs::create_dir_all(lib.join("BrickWall")).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    for m in ["COL", "NRM", "ROUGHNESS"] {
        std::fs::write(lib.join("Bricks").join(format!("RedBricks_{m}_1K.png")), PNG).unwrap();
    }
    std::fs::write(lib.join("BrickWall").join("BrickWall.obj"), "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
    let db = Arc::new(DatabaseApi::open(&data.join("library.sqlite")).unwrap());
    Indexer::new(db.clone(), &[], Callbacks::noop()).run(Job::AddLibrary(lib.clone())).unwrap();
    drop(db);

    // Mock of the app's local API for send_to_dcc.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::fs::write(data.join("runtime.json"), json!({"http_port": port, "socket_port": 0, "pid": 1}).to_string()).unwrap();
    let mock = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut buf = [0u8; 4096];
        let n = s.read(&mut buf).unwrap();
        let req = String::from_utf8_lossy(&buf[..n]).to_string();
        let body = r#"{"status":"success","message":"Asset sent","results":{"outcome":"queued","sessions":0}}"#;
        write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        req
    });

    let mut child = Command::new(env!("CARGO_BIN_EXE_openpoly-mcp"))
        .arg("--data-dir")
        .arg(&data)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut next_id = 0;
    let mut rpc = |method: &str, params: Value| -> Value {
        next_id += 1;
        writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "id": next_id, "method": method, "params": params})).unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["id"], next_id);
        v
    };

    let init = rpc("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}));
    assert_eq!(init["result"]["serverInfo"]["name"], "openpoly");
    assert!(init["result"]["capabilities"]["tools"].is_object());

    let list = rpc("tools/list", json!({}));
    let names: Vec<&str> = list["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    for n in ["search_assets", "get_asset", "list_libraries", "get_thumbnail", "send_to_dcc", "generate_texture", "generate_model"] {
        assert!(names.contains(&n), "{n} missing: {names:?}");
    }

    let call = |rpc: &mut dyn FnMut(&str, Value) -> Value, name: &str, args: Value| -> Value {
        rpc("tools/call", json!({"name": name, "arguments": args}))["result"].clone()
    };
    let text = |r: &Value| -> Value { serde_json::from_str(r["content"][0]["text"].as_str().unwrap()).unwrap_or(Value::Null) };

    let r = call(&mut rpc, "search_assets", json!({"query": "red bricks"}));
    assert_eq!(r["isError"], false, "{r}");
    let found = text(&r);
    let mat = found["assets"].as_array().unwrap().iter().find(|a| a["type"] == "MATERIAL").unwrap_or_else(|| panic!("material not found: {found}")).clone();
    let id = mat["id"].as_i64().unwrap();
    let filtered = text(&call(&mut rpc, "search_assets", json!({"query": "bricks", "types": ["model"]})));
    assert!(filtered["assets"].as_array().unwrap().iter().all(|a| a["type"] == "MODEL"), "{filtered}");

    let d = text(&call(&mut rpc, "get_asset", json!({"asset_id": id})));
    assert_eq!(d["files"].as_array().unwrap().len(), 3, "{d}");

    let libs = text(&call(&mut rpc, "list_libraries", json!({})));
    assert_eq!(libs["libraries"].as_array().unwrap().len(), 1, "{libs}");

    let t = call(&mut rpc, "get_thumbnail", json!({"asset_id": id}));
    assert_eq!(t["content"][0]["type"], "image", "{t}");
    assert_eq!(t["content"][0]["mimeType"], "image/png");

    let s = call(&mut rpc, "send_to_dcc", json!({"asset_id": id, "dcc": "blender"}));
    assert_eq!(s["isError"], false, "{s}");
    let req = mock.join().unwrap();
    assert!(req.starts_with("POST /dcc_clients/send"), "{req}");
    assert!(req.contains(&format!("\"asset_id\":{id}")), "{req}");

    // The binary wires the local generators: each call writes an asset folder.
    let created = tmp.path().join("created");
    for g in ["generate_texture", "generate_model"] {
        let r = call(&mut rpc, g, json!({"prompt": "mossy stone", "output_dir": created, "resolution": 512}));
        assert_eq!(r["isError"], false, "{r}");
        assert!(r["content"][0]["text"].as_str().unwrap().contains("Mossy"), "{r}");
    }
    assert!(std::fs::read_dir(&created).unwrap().count() >= 1);
    let bad = rpc("tools/call", json!({"name": "nope", "arguments": {}}));
    assert_eq!(bad["error"]["code"], -32602);

    drop(stdin);
    assert!(child.wait().unwrap().success());
}

struct Echo;
impl openpoly_mcp::Generator for Echo {
    fn generate(&self, args: &Value) -> Result<Value, String> {
        Ok(json!({"prompt": args["prompt"], "outputs": ["x.png"]}))
    }
}

#[test]
fn generator_trait_is_called() {
    let tmp = tempfile::tempdir().unwrap();
    let s = openpoly_mcp::Server::new(openpoly_core::AppPaths::with_root(tmp.path()))
        .with_texture_generator(Box::new(Echo))
        .with_model_generator(Box::new(Echo));
    for g in ["generate_texture", "generate_model"] {
        let r = s.handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": g, "arguments": {"prompt": "moss"}}})).unwrap();
        assert_eq!(r["result"]["isError"], false, "{r}");
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("moss"));
    }
    assert!(s.handle(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).is_none());
    assert_eq!(openpoly_mcp::base64(b"Man"), "TWFu");
    assert_eq!(openpoly_mcp::base64(b"Ma"), "TWE=");
}
