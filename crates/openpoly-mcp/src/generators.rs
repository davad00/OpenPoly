//! `generate_texture` / `generate_model` adapters over `openpoly-gen-texture`
//! and `openpoly-gen-model`. Backends are chosen from the same environment
//! variables the app's Create page uses, so both write the same kind of
//! asset folders (default: the app's Created folder).
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;

use crate::Generator;

const POLL: Duration = Duration::from_secs(3);
const TIMEOUT: Duration = Duration::from_secs(900);

/// `OPENPOLY_CREATED_DIR`, else `Documents\OpenPoly\Created` (same as the app).
pub fn default_output_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("OPENPOLY_CREATED_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default();
    home.join("Documents").join("OpenPoly").join("Created")
}

fn str_arg(args: &Value, k: &str) -> Option<String> {
    args.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn out_dir(args: &Value) -> PathBuf {
    str_arg(args, "output_dir").map(PathBuf::from).unwrap_or_else(default_output_dir)
}

fn paths(v: &[PathBuf]) -> Vec<String> {
    v.iter().map(|p| p.display().to_string()).collect()
}

/// PBR texture generation (local procedural by default, `OPENPOLY_TEXGEN_URL` for a self-hosted API).
pub struct TextureGen {
    pub config: openpoly_gen_texture::BackendConfig,
}

impl TextureGen {
    pub fn from_env() -> Self {
        Self { config: openpoly_gen_texture::BackendConfig::from_env() }
    }
}

impl Generator for TextureGen {
    fn generate(&self, args: &Value) -> Result<Value, String> {
        let mut req = openpoly_gen_texture::TextureRequest::pbr(str_arg(args, "prompt").unwrap_or_default());
        req.name = str_arg(args, "name");
        req.image = str_arg(args, "image_path");
        req.resolution = Some(
            match args.get("resolution").and_then(Value::as_u64).unwrap_or(1024) {
                0..=512 => "512",
                513..=1024 => "1K",
                1025..=2048 => "2K",
                _ => "4K",
            }
            .into(),
        );
        let dir = out_dir(args);
        let backend = self.config.build();
        let saved = openpoly_gen_texture::generate_blocking(backend.as_ref(), &req, &dir, POLL, TIMEOUT).map_err(|e| e.to_string())?;
        Ok(json!({
            "job_id": saved.job_id,
            "name": saved.name,
            "folder": saved.folder.display().to_string(),
            "files": paths(&saved.files),
        }))
    }
}

/// 3D model generation (local procedural by default; `OPENPOLY_MODELGEN_URL` for a
/// self-hosted API, `OPENPOLY_POLIIGON_API` + `OPENPOLY_POLIIGON_TOKEN` for Poliigon).
pub struct ModelGen {
    pub config: openpoly_gen_model::BackendConfig,
}

impl ModelGen {
    pub fn from_env() -> Self {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let config = if let Some(base_url) = env("OPENPOLY_MODELGEN_URL") {
            openpoly_gen_model::BackendConfig::Http { base_url, api_key: env("OPENPOLY_MODELGEN_KEY") }
        } else if let (Some(api_url), Some(token)) = (env("OPENPOLY_POLIIGON_API"), env("OPENPOLY_POLIIGON_TOKEN")) {
            openpoly_gen_model::BackendConfig::Poliigon { api_url, token }
        } else {
            openpoly_gen_model::BackendConfig::Local
        };
        Self { config }
    }
}

impl Generator for ModelGen {
    fn generate(&self, args: &Value) -> Result<Value, String> {
        let image_base64 = match str_arg(args, "image_path") {
            Some(p) => Some(crate::base64(&std::fs::read(&p).map_err(|e| format!("image_path {p}: {e}"))?)),
            None => None,
        };
        let req = openpoly_gen_model::ModelRequest {
            prompt: str_arg(args, "prompt"),
            name: str_arg(args, "name"),
            image_base64,
            ..Default::default()
        };
        let backend = openpoly_gen_model::backend_from_config(&self.config);
        let g = openpoly_gen_model::generate(backend.as_ref(), &req, &out_dir(args), TIMEOUT, POLL).map_err(|e| e.to_string())?;
        Ok(json!({
            "job_id": g.job_id,
            "asset_dir": g.asset_dir.display().to_string(),
            "model_path": g.model_path.display().to_string(),
            "files": paths(&g.files),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_backends_write_assets() {
        let dir = tempfile::tempdir().unwrap();
        let args = json!({"prompt": "red brick wall", "output_dir": dir.path(), "resolution": 512});
        let t = TextureGen { config: openpoly_gen_texture::BackendConfig::Local }.generate(&args).unwrap();
        assert!(!t["files"].as_array().unwrap().is_empty());
        let args = json!({"prompt": "wooden barrel", "output_dir": dir.path()});
        let m = ModelGen { config: openpoly_gen_model::BackendConfig::Local }.generate(&args).unwrap();
        assert!(std::path::Path::new(m["model_path"].as_str().unwrap()).is_file());
    }
}
