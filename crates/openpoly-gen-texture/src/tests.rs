use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

/// Minimal mock of the Poliigon generate API. Records "METHOD path" lines and request bodies.
fn mock() -> (String, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let (log2, base2) = (log.clone(), base.clone());
    std::thread::spawn(move || {
        let mut polls = 0;
        let png = {
            let mut c = std::io::Cursor::new(Vec::new());
            image::RgbImage::new(4, 4).write_to(&mut c, image::ImageFormat::Png).unwrap();
            c.into_inner()
        };
        for s in l.incoming() {
            let mut s = s.unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            let mut len = 0;
            let mut auth = String::new();
            loop {
                let mut h = String::new();
                r.read_line(&mut h).unwrap();
                if h.trim().is_empty() {
                    break;
                }
                let lower = h.to_ascii_lowercase();
                if let Some(v) = lower.strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
                if lower.starts_with("authorization:") || lower.starts_with("idempotency-key:") {
                    auth.push_str(h.trim());
                    auth.push(';');
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            let parts: Vec<&str> = line.split_whitespace().collect();
            let (m, p) = (parts[0], parts[1]);
            log2.lock().unwrap().push(format!("{m} {p} {auth} {}", String::from_utf8_lossy(&body)));
            let (ct, out): (&str, Vec<u8>) = if p.starts_with("/generate/models") {
                ("application/json", br#"{"data":[{"id":"tex-1","name":"Texture"}]}"#.to_vec())
            } else if m == "POST" && p == "/generate" {
                ("application/json", br#"{"data":{"job_id":42,"status":"queued"}}"#.to_vec())
            } else if p == "/generate/42" {
                polls += 1;
                let j = if polls < 2 {
                    r#"{"data":{"job_id":42,"status":"processing"}}"#.to_string()
                } else {
                    let o: Vec<String> = ["basecolor", "normal", "roughness"]
                        .iter()
                        .map(|t| format!(r#"{{"map_type":"{t}","signed_url":"{base2}/files/{t}.png","output_status":"succeeded"}}"#))
                        .collect();
                    format!(r#"{{"data":{{"job_id":42,"status":"succeeded","outputs":[{}]}}}}"#, o.join(","))
                };
                ("application/json", j.into_bytes())
            } else if p.starts_with("/files/") {
                ("image/png", png.clone())
            } else {
                ("application/json", br#"{"message":"nope"}"#.to_vec())
            };
            let code = if out.starts_with(br#"{"message""#) { "404 Not Found" } else { "200 OK" };
            let _ = write!(s, "HTTP/1.1 {code}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", out.len());
            let _ = s.write_all(&out);
        }
    });
    (base, log)
}

#[test]
fn poliigon_client_against_mock() {
    let (base, log) = mock();
    let be = HttpBackend::poliigon("tok").with_base(&base);
    let dir = tempfile::tempdir().unwrap();
    let saved = generate_blocking(&be, &TextureRequest::pbr("red brick wall"), dir.path(), Duration::from_millis(10), Duration::from_secs(10)).unwrap();
    assert_eq!(saved.name, "Red Brick Wall");
    assert_eq!(saved.job_id, "42");
    let names: Vec<_> = saved.files.iter().map(|f| f.file_name().unwrap().to_string_lossy().to_string()).collect();
    assert_eq!(names, ["RedBrickWall_BaseColor.png", "RedBrickWall_Normal.png", "RedBrickWall_Roughness.png"]);
    let log = log.lock().unwrap();
    let post = log.iter().find(|l| l.starts_with("POST /generate ")).unwrap();
    assert!(post.contains("Bearer tok") && post.to_ascii_lowercase().contains("idempotency-key"));
    assert!(post.contains(r#""model_id":"tex-1""#) && post.contains(r#""text_prompt":"red brick wall""#));
    assert!(post.contains(r#""asset_type":"texture""#) && !post.contains("map_types"));
}

#[test]
fn rejects_multi_variant_pbr() {
    let be = HttpBackend::new("http://127.0.0.1:9", None, "x");
    let mut r = TextureRequest::pbr("x");
    r.count = 3;
    assert!(matches!(be.submit(&r), Err(GenError::Invalid(_))));
}

#[test]
fn procedural_writes_full_pbr_set() {
    let be = ProceduralBackend::new();
    let dir = tempfile::tempdir().unwrap();
    let mut r = TextureRequest::pbr("mossy stone tiles");
    r.resolution = Some("512".into());
    let a = generate_blocking(&be, &r, dir.path(), Duration::ZERO, Duration::from_secs(60)).unwrap();
    assert_eq!(a.files.len(), 6);
    assert!(a.files.iter().any(|f| f.to_string_lossy().ends_with("MossyStoneTiles_Displacement.png")));
    let img = image::open(&a.files[0]).unwrap();
    assert_eq!(img.width(), 512);
    let b = generate_blocking(&be, &r, dir.path(), Duration::ZERO, Duration::from_secs(60)).unwrap();
    assert!(b.folder.ends_with("Mossy Stone Tiles (2)"));
}

#[test]
fn names_and_b64() {
    assert_eq!(clean_name("  a/b: c?. "), "Ab C");
    assert_eq!(b64(b"hello"), "aGVsbG8=");
}
