//! Cloud sync and team sharing for OpenPoly.
//!
//! The original Polydex only advertises Cloud Sync as "SOON" and knows about
//! teams through the Poliigon plan (`team_id` / `meta.hasTeams`); see
//! `docs/cloud-sync.md` and `docs/team-sharing.md`. This crate supplies:
//! - [`Backend`]: a minimal blob store (get/put/delete) with folder, WebDAV and
//!   S3-compatible implementations, so sync works without Poliigon;
//! - [`sync::SyncEngine`]: a three-way folder sync driven by a manifest stored
//!   in the backend;
//! - [`team::TeamSpace`]: shared collections with members and roles stored in
//!   the same backend;
//! - [`poliigon::PoliigonTeamClient`]: reads the team plan state from the
//!   Poliigon API the way the original does.

pub mod backend;
pub mod config;
pub mod poliigon;
pub mod sync;
pub mod team;

pub use backend::{Backend, FolderBackend, S3Backend, WebDavBackend};
pub use config::BackendConfig;

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("http: {0}")]
    Http(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid key: {0}")]
    InvalidKey(String),
    #[error("permission denied: {0}")]
    Denied(String),
}

pub type Result<T> = std::result::Result<T, SyncError>;

/// Rejects keys that could escape the backend root.
pub(crate) fn check_key(key: &str) -> Result<()> {
    if key.is_empty()
        || key.starts_with('/')
        || key.contains('\\')
        || key.split('/').any(|p| p.is_empty() || p == "." || p == "..")
    {
        return Err(SyncError::InvalidKey(key.to_string()));
    }
    Ok(())
}
