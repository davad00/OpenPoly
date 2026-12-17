use openpoly_core::AppPaths;
use openpoly_server::{Backend, ServerConfig, ServerHandle};
use serde_json::Value;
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

#[test]
fn register_session_and_bad_messages() {
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_root(&dir.path().join("data"));
    std::fs::create_dir_all(&paths.data).unwrap();
    std::fs::write(paths.settings_ini(), "[standalone]\nuse_filewatcher = False\nauto_add_known_libraries = False\n").unwrap();
    let backend = Backend::new(paths).unwrap();
    let server = ServerHandle::start(backend.clone(), ServerConfig { http_port: Some(0), socket_port: Some(0) }).unwrap();

    let stream = TcpStream::connect(("127.0.0.1", server.socket_port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);

    writer.write_all(b"{\"message_type\":\"register_session\",\"client_name\":\"polydex_extension_blender\"}\n").unwrap();
    let reply = read_until(&mut reader, "session_registered");
    let sid = reply["results"]["session_id"].as_str().unwrap().to_string();
    assert_eq!(sid.len(), 36);
    assert!(backend.sessions().contains(&sid));

    // Missing message_type and invalid JSON are answered, not fatal.
    writer.write_all(b"{\"hello\":1}\n").unwrap();
    let err = read_until(&mut reader, "server_error");
    assert_eq!(err["message"], "Invalid JSON received, missing message_type field");
    writer.write_all(b"this is not json\n").unwrap();
    read_until(&mut reader, "server_error");
    writer.write_all(b"{\"message_type\":\"register_session\"}\n").unwrap();
    read_until(&mut reader, "server_error");

    // Broadcasts reach the session.
    backend.set_active_asset(Some(7));
    let ev = read_until(&mut reader, "active_local_asset_changed");
    assert_eq!(ev["asset_id"], 7);

    // The server still accepts a second client.
    let s2 = TcpStream::connect(("127.0.0.1", server.socket_port)).unwrap();
    s2.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut w2 = s2.try_clone().unwrap();
    let mut r2 = BufReader::new(s2);
    w2.write_all(b"{\"message_type\":\"register_session\",\"client_name\":\"polydex-plugin-cinema4d\"}\n").unwrap();
    read_until(&mut r2, "session_registered");
    let connected = read_until(&mut reader, "software_connected");
    assert_eq!(connected["client_name"], "polydex-plugin-cinema4d");

    drop(writer);
    drop(reader);
    let mut gone = false;
    for _ in 0..100 {
        if !backend.sessions().contains(&sid) {
            gone = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(gone, "disconnect removes the session");
}
