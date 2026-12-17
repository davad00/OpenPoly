//! PBR texture generation with pluggable backends.
//!
//! Public API (used by the app and the MCP server):
//! - [`TextureRequest`]: prompt, resolution, map set, variant count.
//! - [`Generator`] trait: `submit` -> job id, `poll` -> [`JobStatus`], `fetch` -> map files.
//! - [`generate_blocking`]: submit, poll until done, write a PBR material folder
//!   (`<Name>/<Name>_BaseColor.png`, `_Normal`, `_Roughness`, ...) into a library
//!   folder so the indexer picks it up as a material asset.
//! - Backends: [`PoliigonBackend`] (reverse-engineered `/api/v2/generate`),
//!   [`HttpBackend`] (self-hosted API, same wire shape), [`ProceduralBackend`] (local, offline).
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub mod procedural;
pub use procedural::ProceduralBackend;

#[derive(Debug, thiserror::Error)]
pub enum GenError {
    #[error("http: {0}")]
    Http(String),
    #[error("api {status}: {message}")]
    Api { status: u16, message: String },
    #[error("not logged in")]
    Unauthorized,
    #[error("job failed: {0}")]
    Failed(String),
    #[error("timed out")]
    Timeout,
    #[error("invalid request: {0}")]
    Invalid(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}
pub type Result<T> = std::result::Result<T, GenError>;

/// Map types, with the file-name tokens the asset recognizer understands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MapType {
    Basecolor,
    Normal,
    Roughness,
    Metalness,
    Height,
    Ao,
}
impl MapType {
    pub const PBR: [MapType; 6] =
        [MapType::Basecolor, MapType::Normal, MapType::Roughness, MapType::Metalness, MapType::Height, MapType::Ao];
    pub fn token(self) -> &'static str {
        match self {
            MapType::Basecolor => "BaseColor",
            MapType::Normal => "Normal",
            MapType::Roughness => "Roughness",
            MapType::Metalness => "Metalness",
            MapType::Height => "Displacement",
            MapType::Ao => "AO",
        }
    }
    pub fn wire(self) -> &'static str {
        match self {
            MapType::Basecolor => "basecolor",
            MapType::Normal => "normal",
            MapType::Roughness => "roughness",
            MapType::Metalness => "metalness",
            MapType::Height => "height",
            MapType::Ao => "ao",
        }
    }
    pub fn from_wire(s: &str) -> Option<Self> {
        Self::PBR.into_iter().find(|m| m.wire() == s)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TextureRequest {
    pub prompt: Option<String>,
    /// Source image (path or URL) for image-to-PBR.
    pub image: Option<String>,
    /// "1K", "2K", "4K"; None = backend default.
    pub resolution: Option<String>,
    /// None = full PBR set.
    pub maps: Option<Vec<MapType>>,
    pub count: u32,
    pub model_id: Option<String>,
    pub name: Option<String>,
}
impl TextureRequest {
    pub fn pbr(prompt: impl Into<String>) -> Self {
        Self { prompt: Some(prompt.into()), count: 1, ..Default::default() }
    }
    pub fn pixels(&self) -> u32 {
        match self.resolution.as_deref().unwrap_or("1K").to_ascii_uppercase().as_str() {
            "512" | "0.5K" => 512,
            "2K" => 2048,
            "4K" => 4096,
            _ => 1024,
        }
    }
    /// Asset name: title-cased prompt (or image stem), filesystem-safe, max 40 chars.
    pub fn asset_name(&self) -> String {
        let raw = self.name.clone().or_else(|| self.prompt.clone()).or_else(|| {
            self.image.as_ref().and_then(|i| Path::new(i).file_stem().map(|s| s.to_string_lossy().to_string()))
        });
        clean_name(&raw.unwrap_or_else(|| "Generated Texture".into()))
    }
}

pub fn clean_name(raw: &str) -> String {
    let s: String = raw.chars().filter(|c| !"<>:\"/\\|?*".contains(*c) && !c.is_control()).collect();
    let words: Vec<String> = s
        .split_whitespace()
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        })
        .collect();
    let mut n: String = words.join(" ").chars().take(40).collect();
    while n.ends_with([' ', '.']) {
        n.pop();
    }
    if n.is_empty() { "Generated Texture".into() } else { n }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobState {
    Queued,
    Processing,
    Succeeded,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobOutput {
    pub map_type: MapType,
    pub variant: u32,
    /// Remote URL or local path.
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobStatus {
    pub job_id: String,
    pub state: JobState,
    pub outputs: Vec<JobOutput>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
}

/// A generation backend.
pub trait Generator: Send + Sync {
    fn name(&self) -> &str;
    fn models(&self) -> Result<Vec<ModelInfo>>;
    fn submit(&self, req: &TextureRequest) -> Result<String>;
    fn poll(&self, job_id: &str) -> Result<JobStatus>;
    /// Bytes of one output (PNG/JPG).
    fn fetch(&self, output: &JobOutput) -> Result<Vec<u8>>;
}

/// Result of a finished generation saved into a library.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedMaterial {
    pub job_id: String,
    pub name: String,
    pub folder: PathBuf,
    pub files: Vec<PathBuf>,
}

/// Submit, poll until finished, save as a PBR material folder under `library`.
pub fn generate_blocking(
    backend: &dyn Generator,
    req: &TextureRequest,
    library: &Path,
    poll_interval: Duration,
    timeout: Duration,
) -> Result<SavedMaterial> {
    let job = backend.submit(req)?;
    let start = Instant::now();
    let status = loop {
        let s = backend.poll(&job)?;
        match s.state {
            JobState::Succeeded => break s,
            JobState::Failed => return Err(GenError::Failed(s.error.unwrap_or_else(|| "unknown".into()))),
            _ if start.elapsed() > timeout => return Err(GenError::Timeout),
            _ => std::thread::sleep(poll_interval),
        }
    };
    save_outputs(backend, &status, &req.asset_name(), library)
}

/// Writes outputs as `<library>/<Name>/<Name>[_VarN]_<Token>.<ext>`; folder name gets " (N)" on conflict.
pub fn save_outputs(backend: &dyn Generator, status: &JobStatus, name: &str, library: &Path) -> Result<SavedMaterial> {
    if status.outputs.is_empty() {
        return Err(GenError::Failed("job has no outputs".into()));
    }
    std::fs::create_dir_all(library)?;
    let folder = allocate(library, name);
    std::fs::create_dir_all(&folder)?;
    let file_base: String = name.split_whitespace().collect();
    let multi = status.outputs.iter().any(|o| o.variant > 0);
    let mut files = Vec::new();
    for out in &status.outputs {
        let bytes = backend.fetch(out)?;
        let ext = match image::guess_format(&bytes) {
            Ok(image::ImageFormat::Jpeg) => "jpg",
            Ok(image::ImageFormat::WebP) => "webp",
            _ => "png",
        };
        let var = if multi { format!("_Var{}", out.variant) } else { String::new() };
        let path = folder.join(format!("{file_base}{var}_{}.{ext}", out.map_type.token()));
        std::fs::write(&path, bytes)?;
        files.push(path);
    }
    Ok(SavedMaterial { job_id: status.job_id.clone(), name: name.into(), folder, files })
}

fn allocate(dir: &Path, base: &str) -> PathBuf {
    let p = dir.join(base);
    if !p.exists() {
        return p;
    }
    (2..1000).map(|n| dir.join(format!("{base} ({n})"))).find(|p| !p.exists()).unwrap_or(p)
}

/// Backend chosen from settings / environment.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum BackendConfig {
    Local,
    Http { base_url: String, token: Option<String> },
    Poliigon { token: String },
}
impl BackendConfig {
    /// `OPENPOLY_TEXGEN_URL` (+ `OPENPOLY_TEXGEN_TOKEN`) selects a self-hosted API; else local.
    pub fn from_env() -> Self {
        match std::env::var("OPENPOLY_TEXGEN_URL") {
            Ok(u) if !u.is_empty() => {
                BackendConfig::Http { base_url: u, token: std::env::var("OPENPOLY_TEXGEN_TOKEN").ok() }
            }
            _ => BackendConfig::Local,
        }
    }
    pub fn build(&self) -> Box<dyn Generator> {
        match self {
            BackendConfig::Local => Box::new(ProceduralBackend::new()),
            BackendConfig::Http { base_url, token } => Box::new(HttpBackend::new(base_url, token.clone(), "Self-hosted")),
            BackendConfig::Poliigon { token } => Box::new(HttpBackend::poliigon(token)),
        }
    }
}

pub const POLIIGON_API: &str = "https://apiv2.poliigon.com/api/v2";

/// Client for an API with the Poliigon `/generate` wire shape.
pub struct HttpBackend {
    base: String,
    token: Option<String>,
    label: String,
    http: reqwest::blocking::Client,
}
/// The Poliigon backend is the HTTP client pointed at apiv2.poliigon.com with a bearer token (Pro + credits).
pub type PoliigonBackend = HttpBackend;
impl HttpBackend {
    pub fn new(base: &str, token: Option<String>, label: &str) -> Self {
        let http = reqwest::blocking::Client::builder().timeout(Duration::from_secs(60)).build().expect("http client");
        Self { base: base.trim_end_matches('/').into(), token, label: label.into(), http }
    }
    pub fn poliigon(token: &str) -> Self {
        Self::new(POLIIGON_API, Some(token.into()), "Poliigon")
    }
    pub fn with_base(mut self, base: &str) -> Self {
        self.base = base.trim_end_matches('/').into();
        self
    }
    fn req(&self, m: reqwest::Method, path: &str) -> reqwest::blocking::RequestBuilder {
        let mut r = self.http.request(m, format!("{}{}", self.base, path)).header("Accept", "application/json");
        if let Some(t) = &self.token {
            r = r.bearer_auth(t);
        }
        r
    }
    fn send(&self, r: reqwest::blocking::RequestBuilder) -> Result<Value> {
        let res = r.send().map_err(|e| GenError::Http(e.to_string()))?;
        let status = res.status().as_u16();
        let body: Value = res.json().unwrap_or(Value::Null);
        if status == 401 {
            return Err(GenError::Unauthorized);
        }
        if status >= 400 {
            let message = body
                .get("message")
                .or_else(|| body.get("error"))
                .map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))
                .unwrap_or_else(|| "request failed".into());
            return Err(GenError::Api { status, message });
        }
        // Single objects come wrapped as {"data": {...}}.
        Ok(match body.get("data") {
            Some(d) => d.clone(),
            None => body,
        })
    }
}
impl PoliigonBackend {
    #[allow(clippy::new_ret_no_self)]
    pub fn new_poliigon(token: &str) -> Self {
        Self::poliigon(token)
    }
}
fn id_str(v: &Value) -> String {
    v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())
}
impl Generator for HttpBackend {
    fn name(&self) -> &str {
        &self.label
    }
    fn models(&self) -> Result<Vec<ModelInfo>> {
        let v = self.send(self.req(reqwest::Method::GET, "/generate/models?asset_type=texture"))?;
        Ok(v.as_array()
            .map(|a| {
                a.iter()
                    .map(|m| ModelInfo {
                        id: m.get("id").or_else(|| m.get("model_id")).map(id_str).unwrap_or_default(),
                        name: m.get("name").and_then(Value::as_str).unwrap_or("").into(),
                    })
                    .collect()
            })
            .unwrap_or_default())
    }
    fn submit(&self, req: &TextureRequest) -> Result<String> {
        if req.prompt.is_none() && req.image.is_none() {
            return Err(GenError::Invalid("prompt or image required".into()));
        }
        let basecolor_only = req.maps.as_deref() == Some(&[MapType::Basecolor]);
        if req.count > 1 && !basecolor_only {
            return Err(GenError::Invalid("count > 1 only for basecolor jobs".into()));
        }
        let model_id = match &req.model_id {
            Some(m) => m.clone(),
            None => self.models()?.first().map(|m| m.id.clone()).ok_or(GenError::Invalid("no models".into()))?,
        };
        let mut input = serde_json::Map::new();
        // The PBR model takes no prompt when given an image.
        if let Some(p) = &req.prompt
            && (basecolor_only || req.image.is_none())
        {
            input.insert("text_prompt".into(), json!(p));
        }
        if let Some(img) = &req.image {
            if img.starts_with("http") {
                input.insert("image_url".into(), json!(img));
            } else {
                let bytes = std::fs::read(img)?;
                input.insert("image_base64".into(), json!(b64(&bytes)));
            }
        }
        let mut body = json!({"asset_type": "texture", "model_id": model_id, "input": input, "count": req.count.max(1)});
        if let Some(r) = &req.resolution {
            body["resolution"] = json!(r);
        }
        if let Some(m) = &req.maps {
            body["map_types"] = json!(m.iter().map(|m| m.wire()).collect::<Vec<_>>());
        }
        let key = uuid::Uuid::new_v4().to_string();
        let r = || self.req(reqwest::Method::POST, "/generate").header("Idempotency-Key", &key).json(&body);
        let v = match self.send(r()) {
            Err(GenError::Http(_)) => self.send(r())?, // same key: no double charge
            other => other?,
        };
        v.get("job_id").map(id_str).ok_or(GenError::Http("no job_id in response".into()))
    }
    fn poll(&self, job_id: &str) -> Result<JobStatus> {
        let v = self.send(self.req(reqwest::Method::GET, &format!("/generate/{job_id}")))?;
        let state = serde_json::from_value(v.get("status").cloned().unwrap_or(json!("queued"))).unwrap_or(JobState::Queued);
        let mut outputs = Vec::new();
        for o in v.get("outputs").and_then(Value::as_array).into_iter().flatten() {
            if o.get("output_status").and_then(Value::as_str) == Some("failed") {
                return Ok(JobStatus { job_id: job_id.into(), state: JobState::Failed, outputs: vec![], error: Some("output failed".into()) });
            }
            let (Some(mt), Some(url)) = (o.get("map_type").and_then(Value::as_str).and_then(MapType::from_wire), o.get("signed_url").and_then(Value::as_str)) else {
                continue;
            };
            outputs.push(JobOutput { map_type: mt, variant: o.get("variant_index").and_then(Value::as_u64).unwrap_or(0) as u32, source: url.into() });
        }
        let error = v.get("error").and_then(Value::as_str).map(str::to_string);
        Ok(JobStatus { job_id: job_id.into(), state, outputs, error })
    }
    fn fetch(&self, output: &JobOutput) -> Result<Vec<u8>> {
        let res = self.http.get(&output.source).send().map_err(|e| GenError::Http(e.to_string()))?;
        if !res.status().is_success() {
            return Err(GenError::Api { status: res.status().as_u16(), message: "download failed".into() });
        }
        Ok(res.bytes().map_err(|e| GenError::Http(e.to_string()))?.to_vec())
    }
}

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

#[cfg(test)]
mod tests;
