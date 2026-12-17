//! Shared types of the OpenPoly backend: app paths, enums, models,
//! settings.ini, plugin preferences, backend events and errors.

pub mod enums;
pub mod error;
pub mod events;
pub mod models;
pub mod naming;
pub mod paths;
pub mod preferences;
pub mod settings;

pub use enums::{AssetType, DirState, FileExt, FileType, SubType};
pub use error::CoreError;
pub use events::BackendEvent;
pub use models::{ApiResponse, Asset, AssetMetadata, DataFile, Directory};
pub use paths::AppPaths;
pub use preferences::PluginPreferences;
pub use settings::Settings;

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Writes `bytes` to `path` through a temp file in the same folder and a rename.
pub fn atomic_write(path: &std::path::Path, prefix: &str, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    std::fs::create_dir_all(dir)?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let tmp = dir.join(format!("{prefix}{}{nanos:08x}.tmp", std::process::id()));
    let result = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}
