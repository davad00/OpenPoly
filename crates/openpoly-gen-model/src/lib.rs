//! 3D model generation with pluggable backends.
//!
//! The public surface is small on purpose (the MCP server and the Create page use it):
//! [`ModelRequest`], [`BackendConfig`], [`backend_from_config`], the [`ModelBackend`]
//! trait and [`generate`], which submits, polls, downloads and writes a model asset
//! folder (`<dest>/<Name>/<Name>.<ext>`) that the library indexer and 3D viewer pick up.

mod local;
mod remote;

pub use local::LocalProcedural;
pub use remote::{HttpBackend, Protocol};

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, thiserror::Error)]
pub enum GenError {
    #[error("http: {0}")]
    Http(String),
    #[error("api {status}: {message}")]
    Api { status: u16, message: String },
    #[error("job failed: {0}")]
    JobFailed(String),
    #[error("timed out waiting for job {0}")]
    Timeout(String),
    #[error("invalid request: {0}")]
    Invalid(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}
pub type Result<T> = std::result::Result<T, GenError>;

/// What to generate. Needs a prompt or an image (or both).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelRequest {
    pub prompt: Option<String>,
    /// Source image as a URL the backend can fetch.
    pub image_url: Option<String>,
    /// Source image bytes, base64 encoded.
    pub image_base64: Option<String>,
    /// Backend model id; empty picks the backend default.
    pub model_id: String,
    /// Asset name; derived from the prompt when empty.
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobStatus {
    Queued,
    Processing,
    Succeeded,
    Failed,
}

#[derive(Debug, Clone)]
pub struct JobState {
    pub status: JobStatus,
    pub error: Option<String>,
    /// Output files (url or local path) with their file extension.
    pub outputs: Vec<Output>,
}

#[derive(Debug, Clone)]
pub struct Output {
    pub location: String,
    pub ext: String,
}

/// A backend runs jobs; [`generate`] drives it.
pub trait ModelBackend: Send + Sync {
    fn name(&self) -> &str;
    fn submit(&self, req: &ModelRequest) -> Result<String>;
    fn poll(&self, job_id: &str) -> Result<JobState>;
    /// Fetch one output into `dest` (a full file path).
    fn fetch(&self, out: &Output, dest: &Path) -> Result<()>;
}

/// Serializable backend choice, stored in settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BackendConfig {
    /// Offline procedural generator, always available.
    Local,
    /// Poliigon v2 API (`{api_url}/generate`, bearer token, `asset_type: "model"`).
    Poliigon { api_url: String, token: String },
    /// Any self-hosted server speaking the documented OpenPoly job protocol.
    Http { base_url: String, api_key: Option<String> },
}

pub fn backend_from_config(cfg: &BackendConfig) -> Box<dyn ModelBackend> {
    match cfg {
        BackendConfig::Local => Box::new(LocalProcedural),
        BackendConfig::Poliigon { api_url, token } => {
            Box::new(HttpBackend::new(Protocol::Poliigon, api_url, Some(token.clone())))
        }
        BackendConfig::Http { base_url, api_key } => {
            Box::new(HttpBackend::new(Protocol::OpenPoly, base_url, api_key.clone()))
        }
    }
}

/// Result of a finished generation: the asset folder and the main model file.
#[derive(Debug, Clone, Serialize)]
pub struct GeneratedModel {
    pub job_id: String,
    pub asset_dir: PathBuf,
    pub model_path: PathBuf,
    pub files: Vec<PathBuf>,
}

const MODEL_EXTS: [&str; 5] = ["glb", "gltf", "obj", "fbx", "blend"];

/// Submit, poll until done (or `timeout`), and write the outputs into a new asset
/// folder under `dest_folder`.
pub fn generate(
    backend: &dyn ModelBackend,
    req: &ModelRequest,
    dest_folder: &Path,
    timeout: Duration,
    poll_every: Duration,
) -> Result<GeneratedModel> {
    if req.prompt.as_deref().unwrap_or("").trim().is_empty()
        && req.image_url.is_none()
        && req.image_base64.is_none()
    {
        return Err(GenError::Invalid("a prompt or an image is required".into()));
    }
    let job_id = backend.submit(req)?;
    let start = Instant::now();
    let state = loop {
        let s = backend.poll(&job_id)?;
        match s.status {
            JobStatus::Succeeded => break s,
            JobStatus::Failed => {
                return Err(GenError::JobFailed(s.error.unwrap_or_else(|| "unknown".into())));
            }
            _ if start.elapsed() > timeout => return Err(GenError::Timeout(job_id)),
            _ => std::thread::sleep(poll_every),
        }
    };
    if !state.outputs.iter().any(|o| MODEL_EXTS.contains(&o.ext.as_str())) {
        return Err(GenError::JobFailed("job returned no model file".into()));
    }
    let base = asset_name(req);
    let asset_dir = allocate_dir(dest_folder, &base);
    std::fs::create_dir_all(&asset_dir)?;
    let name = asset_dir.file_name().unwrap().to_string_lossy().to_string();
    let mut files = Vec::new();
    let mut model_path = None;
    for (i, out) in state.outputs.iter().enumerate() {
        let file = if i == 0 || MODEL_EXTS.contains(&out.ext.as_str()) && model_path.is_none() {
            format!("{name}.{}", out.ext)
        } else {
            format!("{name}_{i}.{}", out.ext)
        };
        let path = asset_dir.join(&file);
        backend.fetch(out, &path)?;
        if model_path.is_none() && MODEL_EXTS.contains(&out.ext.as_str()) {
            model_path = Some(path.clone());
        }
        files.push(path);
    }
    Ok(GeneratedModel { job_id, asset_dir, model_path: model_path.unwrap(), files })
}

/// Title-cased name from the explicit name or prompt, safe for Windows paths.
pub fn asset_name(req: &ModelRequest) -> String {
    let raw = req.name.clone().filter(|n| !n.trim().is_empty()).or(req.prompt.clone()).unwrap_or_default();
    let words: Vec<String> = raw
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(6)
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().chain(c.flat_map(|x| x.to_lowercase())).collect()).unwrap_or_default()
        })
        .collect();
    let s = words.join("");
    if s.is_empty() { "GeneratedModel".into() } else { s.chars().take(64).collect() }
}

fn allocate_dir(parent: &Path, base: &str) -> PathBuf {
    let first = parent.join(base);
    if !first.exists() {
        return first;
    }
    (2..).map(|n| parent.join(format!("{base}_{n}"))).find(|p| !p.exists()).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let r = ModelRequest { prompt: Some("a wooden chair, old!".into()), ..Default::default() };
        assert_eq!(asset_name(&r), "AWoodenChairOld");
        assert_eq!(asset_name(&ModelRequest::default()), "GeneratedModel");
    }

    #[test]
    fn rejects_empty() {
        let d = std::env::temp_dir();
        let e = generate(&LocalProcedural, &ModelRequest::default(), &d, Duration::from_secs(1), Duration::ZERO);
        assert!(matches!(e, Err(GenError::Invalid(_))));
    }
}
