//! Cinema 4D layout (`dcc_clients/c4d.py`): `<APPDATA>\Maxon\Maxon Cinema 4D <YYYY>[_id]`
//! preference folders; the plugin lives in `plugins\polydex-plugin-c4d`.
use crate::clients::DccKind;
use crate::discovery::Detector;
use crate::env::{Env, glob_exe};
use crate::install::{InstallError, replace_dir};
use regex::Regex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

static CONFIG_DIR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^Maxon Cinema 4D (\d{4})(?:\.\d+)?(?:_.+)?$").unwrap());
static INSTALL_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Maxon Cinema 4D (\d{4})").unwrap());
static PLUGIN_VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^PLUGIN_VERSION_(MAJOR|MINOR|PATCH)\s*=\s*(\d+)").unwrap());
pub const PLUGIN_FOLDER: &str = "polydex-plugin-c4d";
pub const VERSION_FILE: &str = "p4c_plugin_ids.py";

pub struct Cinema4d {
    config_root: PathBuf,
    install_root: PathBuf,
}

impl Cinema4d {
    pub fn new(env: &Env) -> Self {
        Self { config_root: env.appdata.join("Maxon"), install_root: env.programfiles.clone() }
    }
}

impl Detector for Cinema4d {
    fn kind(&self) -> DccKind {
        DccKind::Cinema4d
    }
    fn config_root(&self) -> PathBuf {
        self.config_root.clone()
    }
    fn exe_candidates(&self) -> Vec<PathBuf> {
        glob_exe(&self.install_root, "Maxon Cinema 4D ", "Cinema 4D.exe")
    }
    fn version_from_config_dir(&self, name: &str) -> Option<String> {
        CONFIG_DIR.captures(name).map(|c| c[1].to_string())
    }
    fn version_of_executable(&self, exe: &Path) -> Option<String> {
        exe.ancestors()
            .skip(1)
            .find_map(|p| p.file_name().and_then(|n| INSTALL_NAME.captures(&n.to_string_lossy()).map(|c| c[1].to_string())))
    }
    fn plugin_marker(&self, version_dir: &Path) -> Option<PathBuf> {
        let p = version_dir.join("plugins").join(PLUGIN_FOLDER).join(VERSION_FILE);
        p.is_file().then_some(p)
    }
    fn read_plugin_version(&self, marker: &Path) -> Option<String> {
        let text = std::fs::read_to_string(marker).ok()?;
        let found: HashMap<String, String> = PLUGIN_VERSION.captures_iter(&text).map(|c| (c[1].to_string(), c[2].to_string())).collect();
        Some(format!("{}.{}.{}", found.get("MAJOR")?, found.get("MINOR")?, found.get("PATCH")?))
    }
    /// Installs into every preferences folder of this release year.
    fn install(&self, extracted: &Path, version: &str) -> Result<Vec<PathBuf>, InstallError> {
        let dirs = self.config_dirs(version);
        if dirs.is_empty() {
            return Err(InstallError::NotFound(format!(
                "Cannot find the Cinema 4D {version} preferences folder. Start Cinema 4D once, then try again."
            )));
        }
        let entries: Vec<PathBuf> = std::fs::read_dir(extracted).map_err(InstallError::from)?.filter_map(|e| e.ok()).map(|e| e.path()).collect();
        if entries.len() != 1 || !entries[0].is_dir() {
            return Err(InstallError::Layout("The Cinema 4D package does not match the expected single-folder archive layout".into()));
        }
        let mut out = Vec::new();
        for d in dirs {
            let dest = d.join("plugins").join(PLUGIN_FOLDER);
            replace_dir(&entries[0], &dest)?;
            out.push(dest);
        }
        Ok(out)
    }
}
