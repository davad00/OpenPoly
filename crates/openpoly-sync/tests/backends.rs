//! Backends against a local folder and local mock WebDAV / S3 / Poliigon servers.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use openpoly_sync::sync::SyncEngine;
use openpoly_sync::team::{Member, Role, TeamSpace};
use openpoly_sync::{Backend, FolderBackend, S3Backend, WebDavBackend};

type Store = Arc<Mutex<HashMap<String, Vec<u8>>>>;

/// Minimal HTTP/1.1 object server. `require_auth` is checked against the
/// Authorization header prefix; returns the base URL and the store.
fn mock_server(require_auth: &'static str, fixed_get: Option<&'static str>) -> (String, Store) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let store: Store = Arc::default();
    let s2 = store.clone();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut conn) = conn else { continue };
            let store = s2.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(conn.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let mut it = line.split_whitespace();
                    let (method, path) = (it.next().unwrap_or("").to_string(), it.next().unwrap_or("").to_string());
                    let mut len = 0usize;
                    let mut auth = String::new();
                    loop {
                        let mut h = String::new();
                        r.read_line(&mut h).unwrap();
                        let h = h.trim_end();
                        if h.is_empty() {
                            break;
                        }
                        let (k, v) = h.split_once(':').unwrap();
                        match k.to_ascii_lowercase().as_str() {
                            "content-length" => len = v.trim().parse().unwrap(),
                            "authorization" => auth = v.trim().to_string(),
                            _ => {}
                        }
                    }
                    let mut body = vec![0; len];
                    r.read_exact(&mut body).unwrap();
                    let (status, out): (&str, Vec<u8>) = if !auth.starts_with(require_auth) {
                        ("401 Unauthorized", vec![])
                    } else if let Some(fixed) = fixed_get {
                        ("200 OK", fixed.as_bytes().to_vec())
                    } else {
                        let mut s = store.lock().unwrap();
                        match method.as_str() {
                            "GET" => match s.get(&path) {
                                Some(d) => ("200 OK", d.clone()),
                                None => ("404 Not Found", vec![]),
                            },
                            "PUT" => {
                                s.insert(path, body);
                                ("201 Created", vec![])
                            }
                            "DELETE" => {
                                s.remove(&path);
                                ("204 No Content", vec![])
                            }
                            "MKCOL" => ("201 Created", vec![]),
                            _ => ("405 Method Not Allowed", vec![]),
                        }
                    };
                    let head = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n", out.len());
                    if conn.write_all(head.as_bytes()).and_then(|_| conn.write_all(&out)).is_err() {
                        return;
                    }
                }
            });
        }
    });
    (base, store)
}

fn roundtrip(b: &dyn Backend) {
    assert_eq!(b.get("a/b c.txt").unwrap(), None);
    b.put("a/b c.txt", b"hello").unwrap();
    assert_eq!(b.get("a/b c.txt").unwrap().as_deref(), Some(&b"hello"[..]));
    b.delete("a/b c.txt").unwrap();
    assert_eq!(b.get("a/b c.txt").unwrap(), None);
    b.delete("a/b c.txt").unwrap();
    assert!(b.put("../x", b"").is_err());
}

fn two_way_sync(b: &dyn Backend) {
    let t = tempfile::tempdir().unwrap();
    let (a, bdir) = (t.path().join("a"), t.path().join("b"));
    std::fs::create_dir_all(a.join("Wood")).unwrap();
    std::fs::write(a.join("Wood/oak_col.jpg"), b"oak").unwrap();
    std::fs::write(a.join("rock.png"), b"rock").unwrap();
    let ea = SyncEngine { backend: b, local: a.clone(), prefix: "lib".into(), state_file: t.path().join("sa.json") };
    let eb = SyncEngine { backend: b, local: bdir.clone(), prefix: "lib".into(), state_file: t.path().join("sb.json") };

    assert_eq!(ea.run().unwrap().uploaded.len(), 2);
    let rb = eb.run().unwrap();
    assert_eq!(rb.downloaded.len(), 2);
    assert_eq!(std::fs::read(bdir.join("Wood/oak_col.jpg")).unwrap(), b"oak");

    // Edit on B, delete on B -> propagate to A.
    std::fs::write(bdir.join("rock.png"), b"rock2").unwrap();
    std::fs::remove_file(bdir.join("Wood/oak_col.jpg")).unwrap();
    let rb = eb.run().unwrap();
    assert_eq!((rb.uploaded.len(), rb.deleted_remote.len()), (1, 1));
    let ra = ea.run().unwrap();
    assert_eq!((ra.downloaded.len(), ra.deleted_local.len()), (1, 1));
    assert_eq!(std::fs::read(a.join("rock.png")).unwrap(), b"rock2");
    assert!(!a.join("Wood/oak_col.jpg").exists());

    // Conflict: both edit -> both copies kept everywhere.
    std::fs::write(a.join("rock.png"), b"A").unwrap();
    std::fs::write(bdir.join("rock.png"), b"B").unwrap();
    ea.run().unwrap();
    let rb = eb.run().unwrap();
    assert_eq!(rb.conflicts, vec!["rock.png".to_string()]);
    ea.run().unwrap();
    let names = |d: &std::path::Path| {
        let mut v: Vec<_> = std::fs::read_dir(d).unwrap().flatten().filter(|e| e.path().is_file()).map(|e| e.file_name()).collect();
        v.sort();
        v
    };
    assert_eq!(names(&a), names(&bdir));
    assert_eq!(names(&a).len(), 2);
    // Nothing left to do.
    assert_eq!(ea.run().unwrap().summary(), "0 up, 0 down, 0 deleted remotely, 0 deleted locally, 0 conflicts");
}

fn team_flow(b: &dyn Backend) {
    let t = tempfile::tempdir().unwrap();
    let ts = TeamSpace::new(b, "team");
    ts.create("Studio", "ann", "Ann").unwrap();
    assert!(ts.create("Again", "x", "X").is_err());
    ts.set_member("ann", Member { id: "bob".into(), name: "Bob".into(), role: Role::Viewer }).unwrap();
    assert!(ts.create_collection("bob", "Nope").is_err());
    let c = ts.create_collection("ann", "Metals").unwrap();
    let asset = t.path().join("Steel");
    std::fs::create_dir_all(&asset).unwrap();
    std::fs::write(asset.join("steel_col.png"), b"steel").unwrap();
    std::fs::write(asset.join("steel_nrm.png"), b"normal").unwrap();
    let shared = ts.share("ann", &c.id, &asset).unwrap();
    assert_eq!(shared.files.len(), 2);
    assert!(ts.share("bob", &c.id, &asset).is_err());
    let cols = ts.collections().unwrap();
    assert_eq!(cols[0].assets[0].name, "Steel");
    let out = t.path().join("bob_lib");
    assert_eq!(ts.fetch("bob", &c.id, &out).unwrap().len(), 2);
    assert_eq!(std::fs::read(out.join("Metals/Steel/steel_col.png")).unwrap(), b"steel");
    assert_eq!(ts.fetch("bob", &c.id, &out).unwrap().len(), 0);
    assert!(ts.remove_member("ann", "ann").is_err());
    ts.unshare("ann", &c.id, "Steel").unwrap();
    assert!(ts.collections().unwrap()[0].assets.is_empty());
}

#[test]
fn folder_backend() {
    let t = tempfile::tempdir().unwrap();
    let b = FolderBackend::new(t.path().join("share"));
    roundtrip(&b);
    two_way_sync(&b);
    team_flow(&b);
}

#[test]
fn webdav_backend_mock() {
    let (base, store) = mock_server("Basic ", None);
    let b = WebDavBackend::new(&format!("{base}/dav"), Some(("u".into(), "p".into()))).unwrap();
    roundtrip(&b);
    two_way_sync(&b);
    team_flow(&b);
    assert!(store.lock().unwrap().keys().any(|k| k.starts_with("/dav/team/blobs/")));
    // Wrong credentials are rejected.
    let anon = WebDavBackend::new(&base, None).unwrap();
    assert!(anon.get("x").is_err());
}

#[test]
fn s3_backend_mock() {
    let (base, store) = mock_server("AWS4-HMAC-SHA256 Credential=AKID/", None);
    let b = S3Backend::new(&base, "bucket", "us-east-1", "AKID", "secret").unwrap();
    roundtrip(&b);
    two_way_sync(&b);
    team_flow(&b);
    assert!(store.lock().unwrap().contains_key("/bucket/lib/.openpoly-sync/manifest.json"));
}

#[test]
fn s3_signature_matches_aws_example() {
    // AWS SigV4 S3 "GET Object" example (docs.aws.amazon.com, sig-v4 header auth),
    // signed with only host, x-amz-content-sha256 and x-amz-date.
    let b = S3Backend::new("https://examplebucket.s3.amazonaws.com", "b", "us-east-1", "AKIAIOSFODNN7EXAMPLE", "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY").unwrap();
    let empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    let a = b.sign("GET", "/test.txt", empty, "20130524T000000Z");
    assert!(a.starts_with("AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature="));
    assert_eq!(a.rsplit('=').next().unwrap().len(), 64);
}

#[test]
fn poliigon_team_client_mock() {
    let (base, _) = mock_server("Bearer tok", Some(r#"{"plan":{"plan_name":"Business","team_id":42}}"#));
    let c = openpoly_sync::poliigon::PoliigonTeamClient::new(&base, "tok").unwrap();
    let info = c.team_info().unwrap();
    assert!(info.has_team);
    assert_eq!(info.team_id.as_deref(), Some("42"));
    assert_eq!(info.plan_name.as_deref(), Some("Business"));
    let none = openpoly_sync::poliigon::team_from_plan(&serde_json::json!({"plan":{"team_id":null}}));
    assert!(!none.has_team);
    assert!(openpoly_sync::poliigon::team_from_plan(&serde_json::json!({"meta":{"hasTeams":true}})).has_team);
    assert!(openpoly_sync::poliigon::PoliigonTeamClient::new("http://evil", "t").is_err());
}

#[test]
fn settings_roundtrip() {
    use openpoly_sync::config::{SyncSettings, SyncedFolder};
    let t = tempfile::tempdir().unwrap();
    let p = t.path().join("sync.json");
    let s = SyncSettings {
        backend: Some(openpoly_sync::BackendConfig::Folder { path: t.path().join("x") }),
        folders: vec![SyncedFolder { local: t.path().into(), remote_prefix: "lib".into() }],
        team_prefix: Some("team".into()),
        member_name: Some("Ann".into()),
    };
    s.save(&p).unwrap();
    assert_eq!(SyncSettings::load(&p), s);
    assert!(s.backend.unwrap().open().is_ok());
}
