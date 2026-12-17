use std::path::{Path, PathBuf};

/// Where OpenPoly keeps its files. `OPENPOLY_DATA_DIR` overrides both
/// roots (data = the dir, cache = `<dir>/cache`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub data: PathBuf,
    pub cache: PathBuf,
    pub logs: PathBuf,
}

pub const DATA_DIR_ENV: &str = "OPENPOLY_DATA_DIR";

impl AppPaths {
    pub fn from_env() -> Self {
        if let Some(dir) = std::env::var_os(DATA_DIR_ENV).filter(|v| !v.is_empty()) {
            return Self::with_root(Path::new(&dir));
        }
        let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        // Windows: %APPDATA% and %LOCALAPPDATA%. Elsewhere: the XDG data and
        // cache homes (~/.local/share, ~/.cache).
        let (appdata, local) = if cfg!(windows) {
            let appdata = var("APPDATA").unwrap_or_else(std::env::temp_dir);
            let local = var("LOCALAPPDATA").unwrap_or_else(|| appdata.clone());
            (appdata, local)
        } else {
            let home = var("HOME").unwrap_or_else(std::env::temp_dir);
            let appdata = var("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local").join("share"));
            let local = var("XDG_CACHE_HOME").unwrap_or_else(|| home.join(".cache"));
            (appdata, local)
        };
        let data = appdata.join("OpenPoly");
        Self {
            logs: data.join("logs"),
            cache: local.join("OpenPoly").join("cache"),
            data,
        }
    }

    pub fn with_root(root: &Path) -> Self {
        Self {
            data: root.to_path_buf(),
            cache: root.join("cache"),
            logs: root.join("logs"),
        }
    }

    /// Creates the folders.
    pub fn ensure(&self) -> std::io::Result<()> {
        for dir in [&self.data, &self.cache, &self.logs, &self.connections(), &self.thumbs()] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }

    pub fn settings_ini(&self) -> PathBuf {
        self.data.join("settings.ini")
    }
    pub fn library_db(&self) -> PathBuf {
        self.data.join("library.sqlite")
    }
    pub fn plugin_preferences(&self) -> PathBuf {
        self.data.join("plugin_preferences.json")
    }
    pub fn search_history(&self) -> PathBuf {
        self.data.join("search_history.txt")
    }
    pub fn runtime_json(&self) -> PathBuf {
        self.data.join("runtime.json")
    }
    pub fn connections(&self) -> PathBuf {
        self.data.join("connections")
    }
    pub fn thumbs(&self) -> PathBuf {
        self.cache.join("thumbs")
    }
}
