//! Persisted backend choice (`sync.json` in the app data dir). Secrets are
//! read from environment variables named in the config, never stored in it.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::{Backend, FolderBackend, Result, S3Backend, SyncError, WebDavBackend};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BackendConfig {
    Folder { path: PathBuf },
    WebDav { url: String, user: Option<String>, password_env: Option<String> },
    S3 { endpoint: String, bucket: String, region: String, access_key_env: String, secret_key_env: String },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SyncSettings {
    pub backend: Option<BackendConfig>,
    /// Local library folders that are kept in sync, with their remote prefix.
    pub folders: Vec<SyncedFolder>,
    pub team_prefix: Option<String>,
    pub member_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SyncedFolder {
    pub local: PathBuf,
    pub remote_prefix: String,
}

impl SyncSettings {
    pub fn load(path: &Path) -> Self {
        std::fs::read(path).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default()
    }
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::write(path, serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }
}

fn env(name: &str) -> Result<String> {
    std::env::var(name).map_err(|_| SyncError::Denied(format!("environment variable {name} is not set")))
}

impl BackendConfig {
    pub fn open(&self) -> Result<Box<dyn Backend>> {
        Ok(match self {
            BackendConfig::Folder { path } => Box::new(FolderBackend::new(path)),
            BackendConfig::WebDav { url, user, password_env } => {
                let creds = match (user, password_env) {
                    (Some(u), Some(p)) => Some((u.clone(), env(p)?)),
                    (Some(u), None) => Some((u.clone(), String::new())),
                    _ => None,
                };
                Box::new(WebDavBackend::new(url, creds)?)
            }
            BackendConfig::S3 { endpoint, bucket, region, access_key_env, secret_key_env } => Box::new(
                S3Backend::new(endpoint, bucket, region, &env(access_key_env)?, &env(secret_key_env)?)?,
            ),
        })
    }
}
