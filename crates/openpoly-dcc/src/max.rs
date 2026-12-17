//! 3ds Max layout (`dcc_clients/max.py`): `<LOCALAPPDATA>\Autodesk\3dsMax\<YYYY> - 64bit`
//! settings; one shared plugin package in
//! `<ProgramData>\Autodesk\ApplicationPlugins\polydex-plugin-3dsmax`.
use crate::clients::{ADDON_NAME_MAX, DccKind};
use crate::discovery::Detector;
use crate::env::{Env, glob_exe};
use crate::install::{InstallError, extract_zip, replace_dir};
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

static CONFIG_DIR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d{4}) - 64bit$").unwrap());
static INSTALL_DIR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^3ds Max (\d{4})$").unwrap());
static APP_VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"<ApplicationPackage\b[^>]*\bAppVersion\s*=\s*"([^"]*)""#).unwrap());
/// Files only the manual MAXScript installer needs.
pub const MZP_INSTALLER_ONLY: [&str; 2] = ["mzp.run", "install.ms"];
pub const PACKAGE_FILE: &str = "PackageContents.xml";

pub struct Max {
    config_root: PathBuf,
    install_root: PathBuf,
    pub package_dir: PathBuf,
}

impl Max {
    pub fn new(env: &Env) -> Self {
        Self {
            config_root: env.localappdata.join("Autodesk").join("3dsMax"),
            install_root: env.programfiles.join("Autodesk"),
            package_dir: env.programdata.join("Autodesk").join("ApplicationPlugins").join(ADDON_NAME_MAX),
        }
    }
}

impl Detector for Max {
    fn kind(&self) -> DccKind {
        DccKind::Max
    }
    fn config_root(&self) -> PathBuf {
        self.config_root.clone()
    }
    fn exe_candidates(&self) -> Vec<PathBuf> {
        glob_exe(&self.install_root, "3ds Max ", "3dsmax.exe")
    }
    fn version_from_config_dir(&self, name: &str) -> Option<String> {
        CONFIG_DIR.captures(name).map(|c| c[1].to_string())
    }
    fn version_of_executable(&self, exe: &Path) -> Option<String> {
        exe.ancestors()
            .skip(1)
            .find_map(|p| p.file_name().and_then(|n| INSTALL_DIR.captures(&n.to_string_lossy()).map(|c| c[1].to_string())))
    }
    fn plugin_marker(&self, _version_dir: &Path) -> Option<PathBuf> {
        let p = self.package_dir.join(PACKAGE_FILE);
        p.is_file().then_some(p)
    }
    /// The package is shared by every version.
    fn marker_for_version(&self, _version: &str) -> Option<PathBuf> {
        self.plugin_marker(&self.package_dir)
    }
    fn read_plugin_version(&self, marker: &Path) -> Option<String> {
        let text = std::fs::read_to_string(marker).ok()?;
        APP_VERSION.captures(&text).map(|c| c[1].to_string())
    }
    /// The package is a single `.mzp` (a zip rooted at the plugin files).
    fn install(&self, extracted: &Path, _version: &str) -> Result<Vec<PathBuf>, InstallError> {
        let mzps: Vec<PathBuf> = std::fs::read_dir(extracted)?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("mzp")))
            .collect();
        if mzps.len() != 1 {
            return Err(InstallError::Layout("The 3ds Max package does not match the expected single .mzp archive layout".into()));
        }
        let tmp = tempfile::tempdir()?;
        extract_zip(&mzps[0], tmp.path())?;
        for f in MZP_INSTALLER_ONLY {
            let _ = std::fs::remove_file(tmp.path().join(f));
        }
        replace_dir(tmp.path(), &self.package_dir)?;
        Ok(vec![self.package_dir.clone()])
    }
}
