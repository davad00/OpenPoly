use openpoly_core::AppPaths;
use openpoly_dcc::{DccKind, Env, SendOutcome};
use openpoly_server::{AssetsRequest, Backend, ServerConfig, ServerHandle};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::time::Duration;

fn read_until(reader: &mut BufReader<TcpStream>, message_type: &str) -> Value {
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).expect("read from socket");
        assert!(n > 0, "socket closed while waiting for {message_type}");
        let v: Value = serde_json::from_str(line.trim()).unwrap();
        if v["message_type"] == message_type {
            return v;
        }
    }
}

fn post(rt: &tokio::runtime::Runtime, port: u16, path: &str, body: Value) -> (u16, Value) {
    rt.block_on(async {
        let res = reqwest::Client::new().post(format!("http://127.0.0.1:{port}{path}")).json(&body).send().await.unwrap();
        (res.status().as_u16(), res.json().await.unwrap())
    })
}

#[test]
fn send_to_dcc_tray_and_import_asset() {
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_root(&dir.path().join("data"));
    std::fs::create_dir_all(&paths.data).unwrap();
    std::fs::write(paths.settings_ini(), "[standalone]\nuse_filewatcher = False\nauto_add_known_libraries = False\n").unwrap();
    let backend = Backend::with_dcc_env(paths, Env::under(&dir.path().join("sys"))).unwrap();
    let server = ServerHandle::start(backend.clone(), ServerConfig { http_port: Some(0), socket_port: Some(0) }).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();

    let lib = dir.path().join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    for i in 0..30 {
        std::fs::write(lib.join(format!("image_{i:02}.png")), "x").unwrap();
    }
    backend.add_directory(&lib.display().to_string()).unwrap();
    assert!(backend.wait_idle(Duration::from_secs(30)));
    let page = backend.asset_page(&AssetsRequest { assets_per_page: 100, ..Default::default() }).unwrap();
    let ids: Vec<i64> = page.assets.iter().map(|a| a.id).collect();
    assert_eq!(ids.len(), 30);

    // No plugin connected: queued in the tray.
    assert_eq!(backend.send_to_dcc(ids[0], DccKind::Blender).unwrap(), SendOutcome::Queued);
    let (status, body) = post(&rt, server.http_port, "/assets/tray", json!({}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["results"]["assets"][0]["asset_id"], ids[0]);
    assert_eq!(body["results"]["assets"][0]["added_to_tray"], true);

    // A connected Blender plugin receives import_asset.
    let stream = TcpStream::connect(("127.0.0.1", server.socket_port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    writer
        .write_all(b"{\"message_type\":\"register_session\",\"client_name\":\"polydex_extension_blender\",\"host_software_version\":\"4.2.0\"}\n")
        .unwrap();
    read_until(&mut reader, "session_registered");
    assert_eq!(backend.send_to_dcc(ids[1], DccKind::Blender).unwrap(), SendOutcome::Sent(1));
    let msg = read_until(&mut reader, "import_asset");
    assert_eq!(msg["results"]["asset_id"], ids[1]);
    assert_eq!(msg["results"]["trigger"], "polydex_send");
    assert!(msg["results"]["files"][0].as_str().unwrap().ends_with(".png"));
    // Other DCCs are not connected.
    assert_eq!(backend.send_to_dcc(ids[2], DccKind::Max).unwrap(), SendOutcome::Queued);
    let (_, st) = post(&rt, server.http_port, "/dcc_clients/status", json!({}));
    assert_eq!(st["results"]["blender"]["versions"]["4.2"]["connected"], true, "{st}");

    // Fill the tray to 25 over HTTP; the 26th add fails with a user message.
    for id in &ids[3..25] {
        let (s, b) = post(&rt, server.http_port, "/assets/tray/add", json!({"asset_id": id}));
        assert_eq!((s, b["status"].as_str()), (200, Some("success")), "{b}");
    }
    let (s, b) = post(&rt, server.http_port, "/assets/tray/add", json!({"asset_id": ids[25]}));
    assert_eq!(s, 200);
    assert_eq!(b["status"], "fail");
    assert!(b["results"]["user_message"].as_str().unwrap().contains("25"));
    let (_, b) = post(&rt, server.http_port, "/assets/tray/remove", json!({"asset_id": ids[0]}));
    assert_eq!(b["status"], "success");
    let (_, b) = post(&rt, server.http_port, "/assets/tray", json!({}));
    assert_eq!(b["results"]["assets"].as_array().unwrap().len(), 24);

    let (s, b) = post(&rt, server.http_port, "/dcc_clients/install", json!({"dcc": "blender", "version": "4.2"}));
    assert_eq!((s, b["status"].as_str()), (422, Some("fail")));
}
