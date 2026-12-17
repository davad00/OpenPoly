//! The Windows folders discovery looks in, injectable for tests
//! (`dcc_clients/os_paths.py`).
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Env {
    /// `%APPDATA%` (roaming).
    pub appdata: PathBuf,
    /// `%LOCALAPPDATA%`.
    pub localappdata: PathBuf,
    /// `%ProgramFiles%`.
    pub programfiles: PathBuf,
    /// `%ProgramData%`.
    pub programdata: PathBuf,
}

fn var(name: &str, fallback: &str) -> PathBuf {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(fallback))
}

impl Env {
    pub fn from_system() -> Self {
        Self {
            appdata: var("APPDATA", r"C:\Users\Default\AppData\Roaming"),
            localappdata: var("LOCALAPPDATA", r"C:\Users\Default\AppData\Local"),
            programfiles: var("ProgramFiles", r"C:\Program Files"),
            programdata: var("ProgramData", r"C:\ProgramData"),
        }
    }

    /// All four roots under one folder (tests).
    pub fn under(root: &std::path::Path) -> Self {
        Self {
            appdata: root.join("AppData").join("Roaming"),
            localappdata: root.join("AppData").join("Local"),
            programfiles: root.join("Program Files"),
            programdata: root.join("ProgramData"),
        }
    }
}

/// Sub folders of `path`, sorted by name; empty when missing.
pub(crate) fn list_dirs(path: &std::path::Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(path) else { return Vec::new() };
    let mut v: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_dir()).collect();
    v.sort();
    v
}

/// `<root>/<dir matching prefix*>/<file>` candidates (a one-level glob).
pub(crate) fn glob_exe(root: &std::path::Path, dir_prefix: &str, file: &str) -> Vec<PathBuf> {
    list_dirs(root)
        .into_iter()
        .filter(|d| d.file_name().is_some_and(|n| n.to_string_lossy().starts_with(dir_prefix)))
        .map(|d| d.join(file))
        .filter(|p| p.is_file())
        .collect()
}
