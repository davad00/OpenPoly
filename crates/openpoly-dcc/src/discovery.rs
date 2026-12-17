//! Install discovery shared by the three detectors (`dcc_clients/base.py`)
//! and the `DccManager` aggregation (`dcc_manager.py`).
use crate::clients::{DccKind, InstallStore, version_sort_key};
use crate::env::{Env, list_dirs};
use crate::install::InstallError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// One installed DCC version, keyed by (software_key, version).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DccInstall {
    pub software_key: String,
    pub version: String,
    pub exe_path: String,
    pub install_path: String,
    pub display: bool,
    pub connected_before: bool,
}

impl DccInstall {
    pub fn new(key: &str, version: &str) -> Self {
        Self {
            software_key: key.into(),
            version: version.into(),
            exe_path: String::new(),
            install_path: String::new(),
            display: true,
            connected_before: false,
        }
    }
    pub fn fill_paths_from(&mut self, other: &DccInstall) {
        if self.exe_path.is_empty() && !other.exe_path.is_empty() {
            self.exe_path = other.exe_path.clone();
        }
        if self.install_path.is_empty() && !other.install_path.is_empty() {
            self.install_path = other.install_path.clone();
        }
    }
    /// `DccInstall.from_dict`; records without key or version are skipped.
    pub fn from_value(v: &Value) -> Option<Self> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        let r = Self {
            software_key: s("software_key"),
            version: s("version"),
            exe_path: s("exe_path"),
            install_path: s("install_path"),
            display: v.get("display") != Some(&Value::Bool(false)),
            // Records written before this field existed were written on connect.
            connected_before: v.get("connected_before") != Some(&Value::Bool(false)),
        };
        (!r.software_key.is_empty() && !r.version.is_empty()).then_some(r)
    }
}

/// One version's entry in `/dcc_clients/status`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DccVersionStatus {
    pub supported: bool,
    pub plugin_installed: bool,
    pub plugin_version: Option<String>,
    pub update_available: bool,
    pub exe_path: String,
    pub install_path: String,
    pub connected: bool,
    pub connected_before: bool,
}

impl DccVersionStatus {
    pub fn to_value(&self) -> Value {
        if !self.supported {
            return json!({"supported": false});
        }
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// Where one DCC keeps its files and how folder names map to versions.
pub trait Detector: Send + Sync {
    fn kind(&self) -> DccKind;
    /// Folder with one sub folder per version.
    fn config_root(&self) -> PathBuf;
    fn exe_candidates(&self) -> Vec<PathBuf>;
    fn version_from_config_dir(&self, name: &str) -> Option<String>;
    fn version_of_executable(&self, exe: &Path) -> Option<String>;
    /// The file proving the plugin is installed in this version's config folder.
    fn plugin_marker(&self, version_dir: &Path) -> Option<PathBuf>;
    fn read_plugin_version(&self, marker: &Path) -> Option<String>;
    /// Places an extracted package; returns the destination folders.
    fn install(&self, extracted: &Path, version: &str) -> Result<Vec<PathBuf>, InstallError>;

    /// Every config folder of `version`, sorted by name.
    fn config_dirs(&self, version: &str) -> Vec<PathBuf> {
        list_dirs(&self.config_root())
            .into_iter()
            .filter(|d| d.file_name().and_then(|n| self.version_from_config_dir(&n.to_string_lossy())).as_deref() == Some(version))
            .collect()
    }

    fn marker_for_version(&self, version: &str) -> Option<PathBuf> {
        self.config_dirs(version).iter().find_map(|d| self.plugin_marker(d))
    }

    fn plugin_version(&self, version: &str) -> Option<String> {
        self.marker_for_version(version).and_then(|m| self.read_plugin_version(&m))
    }

    /// A version is listed when its config folder or its executable exists.
    fn list_installed(&self) -> Vec<DccInstall> {
        let mut exes: BTreeMap<String, PathBuf> = BTreeMap::new();
        for exe in self.exe_candidates() {
            if exe.is_file() {
                if let Some(v) = self.version_of_executable(&exe) {
                    exes.entry(v).or_insert(exe);
                }
            }
        }
        let mut versions: BTreeSet<String> = exes.keys().cloned().collect();
        for d in list_dirs(&self.config_root()) {
            if let Some(v) = d.file_name().and_then(|n| self.version_from_config_dir(&n.to_string_lossy())) {
                versions.insert(v);
            }
        }
        let mut v: Vec<String> = versions.into_iter().collect();
        v.sort_by_key(|s| version_sort_key(s));
        v.into_iter()
            .map(|version| {
                let mut i = DccInstall::new(self.kind().key(), &version);
                if let Some(exe) = exes.get(&version) {
                    i.exe_path = exe.to_string_lossy().into_owned();
                    i.install_path = exe.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                }
                i
            })
            .collect()
    }
}

/// Status of one DCC with its versions in numeric order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DccStatus {
    pub kind: DccKind,
    pub versions: Vec<(String, DccVersionStatus)>,
}

pub struct DccManager {
    detectors: Vec<Box<dyn Detector>>,
    store: InstallStore,
    pub env: Env,
}

impl DccManager {
    /// `connections` is `<data>/connections` (holds `dcc_clients.json`).
    pub fn new(env: Env, connections: &Path) -> Self {
        let detectors: Vec<Box<dyn Detector>> = vec![
            Box::new(crate::blender::Blender::new(&env)),
            Box::new(crate::c4d::Cinema4d::new(&env)),
            Box::new(crate::max::Max::new(&env)),
        ];
        Self { detectors, store: InstallStore::open(&connections.join("dcc_clients.json")), env }
    }

    pub fn detector(&self, kind: DccKind) -> &dyn Detector {
        self.detectors.iter().find(|d| d.kind() == kind).map(|d| d.as_ref()).expect("detector for every DccKind")
    }

    fn connected_versions(&self, kind: DccKind, connected: &[Value]) -> BTreeSet<String> {
        connected
            .iter()
            .filter(|m| m.get("client_name").and_then(Value::as_str).and_then(DccKind::from_client) == Some(kind))
            .filter_map(|m| kind.version_key(m.get("host_software_version").and_then(Value::as_str).unwrap_or_default()))
            .collect()
    }

    /// Merges the disk scan, the stored records and the live sessions
    /// (`connected`: session metadata with `client_name` and
    /// `host_software_version`). A version is listed when any of them knows it.
    pub fn statuses(&self, connected: &[Value]) -> Vec<DccStatus> {
        DccKind::ALL
            .iter()
            .map(|&kind| {
                let det = self.detector(kind);
                let installs: BTreeMap<String, DccInstall> = det.list_installed().into_iter().map(|i| (i.version.clone(), i)).collect();
                let records: BTreeMap<String, DccInstall> =
                    self.store.records(kind.key()).into_iter().map(|i| (i.version.clone(), i)).collect();
                let live = self.connected_versions(kind, connected);
                let mut all: Vec<String> =
                    installs.keys().chain(records.keys()).chain(live.iter()).cloned().collect::<BTreeSet<_>>().into_iter().collect();
                all.sort_by_key(|s| version_sort_key(s));
                let versions = all
                    .into_iter()
                    .map(|version| {
                        if !kind.is_supported(&version) {
                            return (version, DccVersionStatus::default());
                        }
                        let install = installs.get(&version);
                        let record = records.get(&version);
                        let mut paths = DccInstall::new(kind.key(), &version);
                        // The stored path comes from the DCC itself on connect,
                        // so it wins while its executable still exists.
                        let sources = if record.is_some_and(|r| Path::new(&r.exe_path).is_file()) {
                            [record, install]
                        } else {
                            [install, record]
                        };
                        for s in sources.into_iter().flatten() {
                            paths.fill_paths_from(s);
                        }
                        let plugin_version = det.plugin_version(&version);
                        let st = DccVersionStatus {
                            supported: true,
                            plugin_installed: det.marker_for_version(&version).is_some(),
                            plugin_version,
                            // No update feed in OpenPoly.
                            update_available: false,
                            exe_path: paths.exe_path,
                            install_path: paths.install_path,
                            connected: live.contains(&version),
                            connected_before: record.is_some_and(|r| r.connected_before),
                        };
                        (version, st)
                    })
                    .collect();
                DccStatus { kind, versions }
            })
            .collect()
    }

    /// `GET /dcc_clients/status` body.
    pub fn status_json(&self, connected: &[Value]) -> Value {
        let mut out = serde_json::Map::new();
        for s in self.statuses(connected) {
            let versions: serde_json::Map<String, Value> = s.versions.iter().map(|(v, st)| (v.clone(), st.to_value())).collect();
            out.insert(s.kind.key().into(), json!({"addon_name": s.kind.addon_name(), "versions": versions}));
        }
        Value::Object(out)
    }

    /// `record_connection`: remembers a DCC version that connected.
    pub fn record_connection(&self, metadata: &Value) {
        let Some(kind) = metadata.get("client_name").and_then(Value::as_str).and_then(DccKind::from_client) else { return };
        let Some(version) = kind.version_key(metadata.get("host_software_version").and_then(Value::as_str).unwrap_or_default()) else {
            tracing::warn!("DCC {} connected without a usable host software version", kind.key());
            return;
        };
        let mut install = self
            .detector(kind)
            .list_installed()
            .into_iter()
            .find(|i| i.version == version)
            .unwrap_or_else(|| DccInstall::new(kind.key(), &version));
        install.connected_before = true;
        let exe = metadata.get("exe_path").and_then(Value::as_str).unwrap_or_default();
        if exe.is_empty() {
            self.store.upsert(install, false);
        } else {
            install.exe_path = exe.to_string();
            self.store.upsert(install, true);
        }
    }

    /// `install_plugin` with a user-chosen package (`.zip` or `.mzp`).
    pub fn install(&self, kind: DccKind, version: &str, package: &Path) -> Result<Vec<PathBuf>, InstallError> {
        let Some(key) = kind.version_key(version).filter(|v| kind.is_supported(v)) else {
            return Err(InstallError::Unsupported(format!("{} {version} is not a supported version", kind.label())));
        };
        let dests = crate::install::install_package(self.detector(kind), &key, package)?;
        let det = self.detector(kind);
        let install = det.list_installed().into_iter().find(|i| i.version == key).unwrap_or_else(|| DccInstall::new(kind.key(), &key));
        self.store.upsert(install, false);
        Ok(dests)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn touch(p: &Path, content: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
    }

    /// AC14: Blender 4.2 (+ 4.1 unsupported), C4D 2024, Max 2025, with plugin markers.
    #[test]
    fn discovers_fake_tree() {
        let root = tempfile::tempdir().unwrap();
        let env = Env::under(root.path());
        let bcfg = env.appdata.join("Blender Foundation").join("Blender");
        touch(&bcfg.join("4.2").join("extensions").join("user_default").join("polydex_extension_blender").join("blender_manifest.toml"), "schema_version = \"1.0.0\"\nid = \"polydex\"\nversion = \"1.4.2\"\n");
        fs::create_dir_all(bcfg.join("4.1")).unwrap();
        let bexe = env.programfiles.join("Blender Foundation").join("Blender 4.2").join("blender.exe");
        touch(&bexe, "");
        fs::create_dir_all(bexe.parent().unwrap().join("4.2")).unwrap();

        let ccfg = env.appdata.join("Maxon").join("Maxon Cinema 4D 2024_ABCDEF12");
        touch(&ccfg.join("plugins").join("polydex-plugin-c4d").join("p4c_plugin_ids.py"), "PLUGIN_VERSION_MAJOR = 2\nPLUGIN_VERSION_MINOR = 1\nPLUGIN_VERSION_PATCH = 0\n");
        touch(&env.programfiles.join("Maxon Cinema 4D 2024").join("Cinema 4D.exe"), "");

        fs::create_dir_all(env.localappdata.join("Autodesk").join("3dsMax").join("2025 - 64bit")).unwrap();
        touch(&env.programfiles.join("Autodesk").join("3ds Max 2025").join("3dsmax.exe"), "");
        touch(
            &env.programdata.join("Autodesk").join("ApplicationPlugins").join("polydex-plugin-3dsmax").join("PackageContents.xml"),
            r#"<?xml version="1.0"?><ApplicationPackage SchemaVersion="1.0" AppVersion="1.0.3" Name="Polydex"></ApplicationPackage>"#,
        );

        let m = DccManager::new(env, &root.path().join("connections"));
        let connected = vec![json!({"client_name": "polydex-plugin-3dsmax", "host_software_version": "27.1"})];
        let s = m.status_json(&connected);
        let b = &s["blender"]["versions"];
        assert_eq!(b["4.1"], json!({"supported": false}));
        assert_eq!(b["4.2"]["plugin_installed"], true);
        assert_eq!(b["4.2"]["plugin_version"], "1.4.2");
        assert!(b["4.2"]["exe_path"].as_str().unwrap().ends_with("blender.exe"));
        let c = &s["cinema4d"]["versions"]["2024"];
        assert_eq!(c["plugin_version"], "2.1.0");
        assert!(c["exe_path"].as_str().unwrap().ends_with("Cinema 4D.exe"));
        let x = &s["3dsmax"]["versions"]["2025"];
        assert_eq!(x["plugin_version"], "1.0.3");
        assert_eq!(x["connected"], true);
        assert_eq!(s["3dsmax"]["addon_name"], "polydex-plugin-3dsmax");

        m.record_connection(&json!({"client_name": "blender", "host_software_version": "4.2.3", "exe_path": "D:/b/blender.exe"}));
        let s = m.status_json(&[]);
        assert_eq!(s["blender"]["versions"]["4.2"]["connected_before"], true);
        assert_eq!(s["3dsmax"]["versions"]["2025"]["connected"], false);
    }
}
