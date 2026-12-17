//! DCC identifiers (`dcc_clients/dcc_type.py`) and the persisted record of
//! DCC versions seen (`dcc_clients/store.py`, `connections/dcc_clients.json`).
use crate::discovery::DccInstall;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const ADDON_NAME_BLENDER: &str = "polydex_extension_blender";
pub const ADDON_NAME_MAX: &str = "polydex-plugin-3dsmax";
pub const ADDON_NAME_C4D: &str = "polydex-plugin-cinema4d";
pub const ADDON_NAME_POLYDEX: &str = "polydex-standalone";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DccKind {
    Blender,
    Cinema4d,
    Max,
}

impl DccKind {
    pub const ALL: [DccKind; 3] = [DccKind::Blender, DccKind::Cinema4d, DccKind::Max];

    /// `DccType` value: `blender`, `cinema4d`, `3dsmax`.
    pub fn key(self) -> &'static str {
        match self {
            DccKind::Blender => "blender",
            DccKind::Cinema4d => "cinema4d",
            DccKind::Max => "3dsmax",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            DccKind::Blender => "Blender",
            DccKind::Cinema4d => "Cinema 4D",
            DccKind::Max => "3ds Max",
        }
    }
    /// The plugin's addon name (update feed and socket client name).
    pub fn addon_name(self) -> &'static str {
        match self {
            DccKind::Blender => ADDON_NAME_BLENDER,
            DccKind::Cinema4d => ADDON_NAME_C4D,
            DccKind::Max => ADDON_NAME_MAX,
        }
    }
    /// Accepts a key, an addon name or a few aliases (`c4d`, `max`).
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "blender" | ADDON_NAME_BLENDER => Some(Self::Blender),
            "cinema4d" | "c4d" | ADDON_NAME_C4D => Some(Self::Cinema4d),
            "3dsmax" | "max" | ADDON_NAME_MAX => Some(Self::Max),
            _ => None,
        }
    }
    /// `DccType.from_client`: maps a registering client name to its DCC.
    pub fn from_client(client_name: &str) -> Option<Self> {
        match client_name {
            ADDON_NAME_BLENDER | "blender" => Some(Self::Blender),
            ADDON_NAME_C4D | "cinema4d" => Some(Self::Cinema4d),
            ADDON_NAME_MAX | "3dsmax" => Some(Self::Max),
            _ => None,
        }
    }
    /// Lowest supported version (`min_supported_version`).
    pub fn min_version(self) -> &'static [u32] {
        match self {
            DccKind::Blender => &[4, 2],
            DccKind::Cinema4d => &[2023],
            DccKind::Max => &[2021],
        }
    }
    /// Normalises a reported version to this DCC's key (`version_key`).
    pub fn version_key(self, version: &str) -> Option<String> {
        let v = version.trim();
        if v.is_empty() {
            return None;
        }
        let parts: Vec<&str> = v.split('.').collect();
        let num = |s: &str| s.parse::<u32>().ok();
        match self {
            DccKind::Blender => {
                if parts.len() < 2 {
                    return None;
                }
                Some(format!("{}.{}", num(parts[0])?, num(parts[1])?))
            }
            DccKind::Cinema4d => num(parts[0]).map(|y| y.to_string()),
            DccKind::Max => num(parts[0]).map(|y| if y < 100 { y + 1998 } else { y }.to_string()),
        }
    }
    pub fn is_supported(self, version: &str) -> bool {
        version_tuple(version).is_some_and(|t| t.as_slice() >= self.min_version())
    }
}

/// "1.2.0" → [1, 2, 0]; None when not numeric.
pub fn version_tuple(v: &str) -> Option<Vec<u32>> {
    if v.trim().is_empty() {
        return None;
    }
    v.trim().split('.').map(|c| c.parse::<u32>().ok()).collect()
}

/// Numeric order, unparsable versions first.
pub fn version_sort_key(v: &str) -> Vec<u32> {
    version_tuple(v).unwrap_or_else(|| vec![0])
}

/// The `dcc_clients.json` record store: a JSON list of `DccInstall`.
pub struct InstallStore {
    path: PathBuf,
    records: Mutex<Vec<DccInstall>>,
}

impl InstallStore {
    pub fn open(path: &Path) -> Self {
        let records = std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<serde_json::Value>>(&s).ok())
            .unwrap_or_default()
            .iter()
            .filter_map(DccInstall::from_value)
            .collect();
        Self { path: path.to_path_buf(), records: Mutex::new(records) }
    }

    pub fn records(&self, key: &str) -> Vec<DccInstall> {
        self.records.lock().unwrap().iter().filter(|r| r.software_key == key).cloned().collect()
    }

    /// Adds the install or fills the stored record's missing paths
    /// (`overwrite_exe` replaces the executable).
    pub fn upsert(&self, install: DccInstall, overwrite_exe: bool) {
        let mut recs = self.records.lock().unwrap();
        match recs.iter_mut().find(|r| r.software_key == install.software_key && r.version == install.version) {
            Some(r) => {
                r.fill_paths_from(&install);
                if overwrite_exe {
                    r.exe_path = install.exe_path.clone();
                }
                r.connected_before |= install.connected_before;
            }
            None => recs.push(install),
        }
        let json = serde_json::to_vec_pretty(&*recs).unwrap_or_default();
        if let Err(err) = openpoly_core::atomic_write(&self.path, ".dcc", &json) {
            tracing::error!("Failed to write DCC install store: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_names_and_version_keys() {
        assert_eq!(DccKind::from_client("polydex_extension_blender"), Some(DccKind::Blender));
        assert_eq!(DccKind::from_client("blender"), Some(DccKind::Blender));
        assert_eq!(DccKind::from_client("polydex-plugin-cinema4d"), Some(DccKind::Cinema4d));
        assert_eq!(DccKind::from_client("polydex-plugin-3dsmax"), Some(DccKind::Max));
        assert_eq!(DccKind::from_client("polydex-standalone"), None);
        assert_eq!(DccKind::Blender.version_key("5.2.0").as_deref(), Some("5.2"));
        assert_eq!(DccKind::Max.version_key("27.1").as_deref(), Some("2025"));
        assert_eq!(DccKind::Cinema4d.version_key("2024.4").as_deref(), Some("2024"));
        assert!(DccKind::Blender.is_supported("4.2") && !DccKind::Blender.is_supported("4.1"));
        assert!(!DccKind::Max.is_supported("2020"));
    }

    #[test]
    fn store_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("dcc_clients.json");
        let s = InstallStore::open(&p);
        s.upsert(DccInstall::new("blender", "4.2"), false);
        let mut i = DccInstall::new("blender", "4.2");
        i.exe_path = "x.exe".into();
        i.connected_before = true;
        s.upsert(i, false);
        let s = InstallStore::open(&p);
        let r = s.records("blender");
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].exe_path, "x.exe");
        assert!(r[0].connected_before);
    }
}
