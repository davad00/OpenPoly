//! Blender layout (`dcc_clients/blender.py`): `<APPDATA>\Blender Foundation\Blender\X.Y`
//! per version; the extension lives in `X.Y\extensions\<repo>\polydex_extension_blender`.
use crate::clients::{ADDON_NAME_BLENDER, DccKind};
use crate::discovery::Detector;
use crate::env::{Env, glob_exe, list_dirs};
use crate::install::{InstallError, replace_dir};
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

static VERSION_DIR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+\.\d+$").unwrap());
static MANIFEST_VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?m)^\s*version\s*=\s*["']([^"']+)["']"#).unwrap());
pub const MANIFEST: &str = "blender_manifest.toml";

pub struct Blender {
    config_root: PathBuf,
    install_root: PathBuf,
}

impl Blender {
    pub fn new(env: &Env) -> Self {
        Self {
            config_root: env.appdata.join("Blender Foundation").join("Blender"),
            install_root: env.programfiles.join("Blender Foundation"),
        }
    }
}

impl Detector for Blender {
    fn kind(&self) -> DccKind {
        DccKind::Blender
    }
    fn config_root(&self) -> PathBuf {
        self.config_root.clone()
    }
    fn exe_candidates(&self) -> Vec<PathBuf> {
        glob_exe(&self.install_root, "Blender ", "blender.exe")
    }
    fn version_from_config_dir(&self, name: &str) -> Option<String> {
        VERSION_DIR.is_match(name).then(|| name.to_string())
    }
    /// Blender ships an `X.Y` folder next to its executable.
    fn version_of_executable(&self, exe: &Path) -> Option<String> {
        list_dirs(exe.parent()?)
            .into_iter()
            .filter_map(|d| d.file_name().map(|n| n.to_string_lossy().into_owned()))
            .find(|n| VERSION_DIR.is_match(n))
    }
    fn plugin_marker(&self, version_dir: &Path) -> Option<PathBuf> {
        list_dirs(&version_dir.join("extensions"))
            .into_iter()
            .map(|repo| repo.join(ADDON_NAME_BLENDER).join(MANIFEST))
            .find(|p| p.is_file())
    }
    fn read_plugin_version(&self, marker: &Path) -> Option<String> {
        let text = std::fs::read_to_string(marker).ok()?;
        MANIFEST_VERSION.captures(&text).map(|c| c[1].to_string())
    }
    fn install(&self, extracted: &Path, version: &str) -> Result<Vec<PathBuf>, InstallError> {
        let Some(version_dir) = self.config_dirs(version).into_iter().next() else {
            return Err(InstallError::NotFound(format!("Cannot find the Blender {version} config folder")));
        };
        // The extension zip wraps everything in one folder named after the
        // extension. A zip rooted at the manifest is accepted too.
        let source = if extracted.join(ADDON_NAME_BLENDER).is_dir() {
            extracted.join(ADDON_NAME_BLENDER)
        } else if extracted.join(MANIFEST).is_file() {
            extracted.to_path_buf()
        } else {
            return Err(InstallError::Layout(format!("The Blender package is missing {ADDON_NAME_BLENDER}/")));
        };
        let dest = version_dir.join("extensions").join("user_default").join(ADDON_NAME_BLENDER);
        replace_dir(&source, &dest)?;
        Ok(vec![dest])
    }
}
