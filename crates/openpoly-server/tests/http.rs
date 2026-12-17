use openpoly_core::AppPaths;
use openpoly_server::{Backend, ServerConfig, ServerHandle};
use serde_json::{Value, json};

fn start() -> (tempfile::TempDir, Backend, ServerHandle) {
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_root(&dir.path().join("data"));
    std::fs::create_dir_all(&paths.data).unwrap();
    std::fs::write(paths.settings_ini(), "[standalone]\nuse_filewatcher = False\nauto_add_known_libraries = False\n").unwrap();
    let backend = Backend::new(paths).unwrap();
    let server = ServerHandle::start(backend.clone(), ServerConfig { http_port: Some(0), socket_port: Some(0) }).unwrap();
    (dir, backend, server)
}

async fn post(port: u16, path: &str, body: Value) -> (u16, Value, Option<String>) {
    let res = reqwest::Client::new().post(format!("http://127.0.0.1:{port}{path}")).json(&body).send().await.unwrap();
    let status = res.status().as_u16();
    let conn = res.headers().get("connection").map(|v| v.to_str().unwrap().to_string());
    (status, res.json().await.unwrap(), conn)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_register_assets_and_unknown_session() {
    let (dir, backend, server) = start();
    let port = server.http_port;

    let (status, body, conn) = post(port, "/session/register", json!({"client_name": "polydex_extension_blender"})).await;
    assert_eq!(status, 200);
    assert_eq!(body["status"], "success");
    assert_eq!(conn.as_deref(), Some("close"));
    let sid = body["results"]["session_id"].as_str().unwrap().to_string();

    let (status, body, _) = post(port, "/assets", json!({"session_id": sid, "page_number": 1, "assets_per_page": 20})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["status"], "success");
    assert_eq!(body["results"]["number_of_assets"], 0);
    assert!(body.get("error_code").is_none(), "nulls are skipped");

    let (status, body, _) = post(port, "/assets", json!({"session_id": "nope", "page_number": 1, "assets_per_page": 20})).await;
    assert_eq!(status, 401);
    assert_eq!(body["status"], "fail");
    assert_eq!(body["message"], "Session ID is not registered");

    // Add a library over HTTP, then page past the end.
    let lib = dir.path().join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    for i in 0..3 {
        std::fs::write(lib.join(format!("img{i}.png")), "x").unwrap();
    }
    let (status, body, _) = post(port, "/directories/add", json!({"session_id": sid, "path": lib.display().to_string()})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["results"]["relation"], "new");
    let b = backend.clone();
    tokio::task::spawn_blocking(move || b.wait_idle(std::time::Duration::from_secs(30))).await.unwrap();
    let (status, body, _) = post(port, "/assets", json!({"session_id": sid, "page_number": 1, "assets_per_page": 2})).await;
    assert_eq!((status, body["results"]["number_of_assets"].as_u64()), (200, Some(3)));
    let (status, _, _) = post(port, "/assets", json!({"session_id": sid, "page_number": 2, "assets_per_page": 2})).await;
    assert_eq!(status, 200);
    let (status, body, _) = post(port, "/assets", json!({"session_id": sid, "page_number": 3, "assets_per_page": 2})).await;
    assert_eq!(status, 422);
    assert_eq!(body["error_code"], "invalid_request");

    // Malformed JSON and stubbed routes.
    let res = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/assets"))
        .header("content-type", "application/json")
        .body("{not json")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status().as_u16(), 422);
    let res = reqwest::Client::new().get(format!("http://127.0.0.1:{port}/online-libraries/assets?query=wood")).send().await.unwrap();
    let status = res.status().as_u16();
    let body: Value = res.json().await.unwrap();
    assert_eq!((status, body["error_code"].as_str()), (501, Some("not_implemented")));
    let (status, body, _) = post(port, "/auth/status", json!({})).await;
    assert_eq!(status, 200);
    assert_eq!(body["results"]["socket_port"], server.socket_port);
    assert_eq!(body["results"]["is_logged_in"], false);

    // Preferences keyed by the session's client name.
    let (status, _, _) = post(port, "/session/preferences/set", json!({"session_id": sid, "key": "k", "value": "v"})).await;
    assert_eq!(status, 200);
    let (_, body, _) = post(port, "/session/preferences/get", json!({"session_id": sid, "key": "k"})).await;
    assert_eq!(body["results"]["value"], "v");
    let (status, body, _) = post(port, "/session/preferences/set", json!({"session_id": sid, "key": "k".repeat(300), "value": "v"})).await;
    assert_eq!((status, body["error_code"].as_str()), (422, Some("invalid_preference")));

    let runtime: Value = serde_json::from_str(&std::fs::read_to_string(backend.paths().runtime_json()).unwrap()).unwrap();
    assert_eq!(runtime["http_port"], port);
    drop(server);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn image_search_is_semantic_unavailable() {
    let (_dir, _backend, server) = start();
    let (status, body, _) = post(server.http_port, "/assets/search", json!({"image": "AAAA", "page_number": 1, "assets_per_page": 20})).await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(body["status"], "fail");
    assert_eq!(body["error_code"], "semantic_unavailable");
    let (status, body, _) = post(server.http_port, "/online-libraries/search", json!({})).await;
    assert_eq!(status, 501, "{body}");
    let (status, body, _) = post(server.http_port, "/online-libraries/assets/pgn_1/download", json!({})).await;
    assert_eq!((status, body["error_code"].as_str()), (501, Some("not_implemented")), "NullOnline in tests");
}
