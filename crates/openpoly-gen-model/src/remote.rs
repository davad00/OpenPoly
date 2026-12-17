//! HTTP backends: the Poliigon v2 generation API and the self-hostable OpenPoly protocol.
//!
//! Poliigon: `POST {api}/generate` (body `{asset_type:"model", model_id, input:{text_prompt,
//! image_url, image_base64}}`, `Idempotency-Key` header) -> `{job_id}`;
//! `GET {api}/generate/{job_id}` -> `{status, outputs:[{signed_url,...}], error_code}`.
//! OpenPoly: `POST {base}/jobs` (same body) -> `{job_id}`;
//! `GET {base}/jobs/{job_id}` -> `{status, outputs:[{url, ext}], error}`.

use crate::{GenError, JobState, JobStatus, ModelBackend, ModelRequest, Output, Result};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Poliigon,
    OpenPoly,
}

pub struct HttpBackend {
    protocol: Protocol,
    base: String,
    token: Option<String>,
    client: reqwest::blocking::Client,
    seq: AtomicU64,
}

impl HttpBackend {
    pub fn new(protocol: Protocol, base: &str, token: Option<String>) -> Self {
        Self {
            protocol,
            base: base.trim_end_matches('/').to_string(),
            token: token.filter(|t| !t.is_empty()),
            client: reqwest::blocking::Client::builder()
                .timeout(std::time::Duration::from_secs(120))
                .build()
                .expect("http client"),
            seq: AtomicU64::new(0),
        }
    }

    fn path(&self) -> &'static str {
        match self.protocol {
            Protocol::Poliigon => "/generate",
            Protocol::OpenPoly => "/jobs",
        }
    }

    fn auth(&self, rb: reqwest::blocking::RequestBuilder) -> reqwest::blocking::RequestBuilder {
        match &self.token {
            Some(t) => rb.bearer_auth(t),
            None => rb,
        }
    }

    fn json(resp: reqwest::blocking::Response) -> Result<Value> {
        let status = resp.status().as_u16();
        let text = resp.text().map_err(|e| GenError::Http(e.to_string()))?;
        if status >= 400 {
            let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            let message = v["message"].as_str().or(v["error"].as_str()).unwrap_or(&text).to_string();
            return Err(GenError::Api { status, message });
        }
        serde_json::from_str(&text).map_err(|e| GenError::Http(format!("bad json: {e}")))
    }
}

fn ext_of(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or("");
    path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).filter(|e| e.len() <= 5 && !e.contains('/')).unwrap_or_else(|| "glb".into())
}

impl ModelBackend for HttpBackend {
    fn name(&self) -> &str {
        match self.protocol {
            Protocol::Poliigon => "Poliigon",
            Protocol::OpenPoly => "Self-hosted API",
        }
    }

    fn submit(&self, req: &ModelRequest) -> Result<String> {
        let mut input = serde_json::Map::new();
        if let Some(p) = req.prompt.as_ref().filter(|p| !p.trim().is_empty()) {
            input.insert("text_prompt".into(), json!(p));
        }
        if let Some(u) = &req.image_url {
            input.insert("image_url".into(), json!(u));
        }
        if let Some(b) = &req.image_base64 {
            input.insert("image_base64".into(), json!(b));
        }
        let mut body = json!({ "asset_type": "model", "input": input, "count": 1 });
        if !req.model_id.is_empty() {
            body["model_id"] = json!(req.model_id);
        }
        let key = format!(
            "opx-{}-{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis(),
            self.seq.fetch_add(1, Ordering::Relaxed)
        );
        let rb = self.client.post(format!("{}{}", self.base, self.path())).header("Idempotency-Key", key).json(&body);
        let v = Self::json(self.auth(rb).send().map_err(|e| GenError::Http(e.to_string()))?)?;
        let v = if v["data"].is_object() { v["data"].clone() } else { v };
        v["job_id"].as_str().map(str::to_string).ok_or_else(|| GenError::Http("no job_id in response".into()))
    }

    fn poll(&self, job_id: &str) -> Result<JobState> {
        let rb = self.client.get(format!("{}{}/{}", self.base, self.path(), job_id));
        let v = Self::json(self.auth(rb).send().map_err(|e| GenError::Http(e.to_string()))?)?;
        let v = if v["data"].is_object() { v["data"].clone() } else { v };
        let status = match v["status"].as_str().unwrap_or("processing") {
            "queued" => JobStatus::Queued,
            "succeeded" | "completed" | "done" => JobStatus::Succeeded,
            "failed" | "error" => JobStatus::Failed,
            _ => JobStatus::Processing,
        };
        let outputs = v["outputs"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|o| {
                        let url = o["signed_url"].as_str().or(o["url"].as_str())?.to_string();
                        let ext = o["ext"].as_str().map(|e| e.trim_start_matches('.').to_ascii_lowercase()).unwrap_or_else(|| ext_of(&url));
                        Some(Output { location: url, ext })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let error = v["error"].as_str().or(v["error_code"].as_str()).map(str::to_string);
        Ok(JobState { status, error, outputs })
    }

    fn fetch(&self, out: &Output, dest: &Path) -> Result<()> {
        // Signed URLs carry their own auth; send the token only to our own host.
        let mut rb = self.client.get(&out.location);
        if out.location.starts_with(&self.base) {
            rb = self.auth(rb);
        }
        let resp = rb.send().map_err(|e| GenError::Http(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(GenError::Api { status: resp.status().as_u16(), message: "download failed".into() });
        }
        let bytes = resp.bytes().map_err(|e| GenError::Http(e.to_string()))?;
        std::fs::write(dest, &bytes)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generate;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// Minimal mock of the Poliigon v2 generate API. Records request lines and bodies.
    fn mock(prefix: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let log = Arc::new(Mutex::new(Vec::new()));
        let (log2, base2) = (log.clone(), base.clone());
        std::thread::spawn(move || {
            let mut polls = 0;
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
                    if h.trim().is_empty() { break; }
                    let lower = h.to_ascii_lowercase();
                    if let Some(v) = lower.strip_prefix("content-length:") { len = v.trim().parse().unwrap(); }
                    if lower.starts_with("authorization:") { auth = h.trim().to_string(); }
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                log2.lock().unwrap().push(format!("{} {} {}", line.trim(), auth, String::from_utf8_lossy(&body)));
                let (ct, payload): (&str, Vec<u8>) = if line.starts_with(&format!("POST {prefix} ")) {
                    ("application/json", br#"{"job_id":"j1"}"#.to_vec())
                } else if line.starts_with(&format!("GET {prefix}/j1 ")) {
                    polls += 1;
                    let p = if polls < 2 {
                        r#"{"status":"processing","outputs":[]}"#.to_string()
                    } else {
                        format!(r#"{{"status":"succeeded","outputs":[{{"signed_url":"{base2}/files/out.obj?sig=x"}}]}}"#)
                    };
                    ("application/json", p.into_bytes())
                } else if line.starts_with("GET /files/out.obj") {
                    ("text/plain", b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n".to_vec())
                } else {
                    ("application/json", br#"{"message":"nope"}"#.to_vec())
                };
                let code = if payload.starts_with(br#"{"message"#) { "404 Not Found" } else { "200 OK" };
                write!(s, "HTTP/1.1 {code}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", payload.len()).unwrap();
                s.write_all(&payload).unwrap();
            }
        });
        (base, log)
    }

    #[test]
    fn poliigon_client_against_mock() {
        let (base, log) = mock("/generate");
        let b = HttpBackend::new(Protocol::Poliigon, &base, Some("tok".into()));
        let dir = tempdir();
        let req = ModelRequest { prompt: Some("old barrel".into()), model_id: "m3d".into(), ..Default::default() };
        let g = generate(&b, &req, &dir, Duration::from_secs(10), Duration::from_millis(10)).unwrap();
        assert_eq!(g.model_path, dir.join("OldBarrel").join("OldBarrel.obj"));
        assert!(std::fs::read_to_string(&g.model_path).unwrap().contains("f 1 2 3"));
        let log = log.lock().unwrap();
        assert!(log[0].starts_with("POST /generate "));
        assert!(log[0].contains("Bearer tok"));
        assert!(log[0].contains(r#""asset_type":"model""#) && log[0].contains(r#""text_prompt":"old barrel""#) && log[0].contains(r#""model_id":"m3d""#));
        assert!(log.iter().any(|l| l.starts_with("GET /generate/j1 ")));
        // the signed download URL is on the same mock host here, so no assertion on auth
    }

    #[test]
    fn api_error_surfaces() {
        let (base, _) = mock("/generate");
        let b = HttpBackend::new(Protocol::Poliigon, &base, None);
        assert!(matches!(b.poll("zzz"), Err(GenError::Api { status: 404, .. })));
    }

    #[test]
    fn selfhosted_protocol() {
        let (base, _) = mock("/jobs");
        let b = HttpBackend::new(Protocol::OpenPoly, &base, None);
        let dir = tempdir();
        let req = ModelRequest { prompt: Some("rock".into()), ..Default::default() };
        let g = generate(&b, &req, &dir, Duration::from_secs(10), Duration::from_millis(10)).unwrap();
        assert!(g.model_path.exists());
    }

    fn tempdir() -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("opx-genmodel-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
}
