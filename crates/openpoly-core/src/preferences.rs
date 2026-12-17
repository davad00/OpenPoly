//! `plugin_preferences.json`, a port of `plugin_preferences.py`.

use crate::error::CoreError;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const FILE_VERSION: u32 = 1;
pub const MAX_KEY_LENGTH: usize = 256;
pub const MAX_VALUE_LENGTH: usize = 4096;

type Clients = BTreeMap<String, BTreeMap<String, String>>;

pub fn is_valid_key(key: &str) -> bool {
    let n = key.chars().count();
    n > 0 && n <= MAX_KEY_LENGTH
}

pub fn is_valid_value(value: &str) -> bool {
    value.chars().count() <= MAX_VALUE_LENGTH
}

/// Thread-safe, file-backed key/value store scoped by client name.
pub struct PluginPreferences {
    path: PathBuf,
    clients: Mutex<Option<Clients>>,
}

impl PluginPreferences {
    pub fn new(path: &Path) -> Self {
        Self { path: path.to_path_buf(), clients: Mutex::new(None) }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn get(&self, client: &str, key: &str) -> Option<String> {
        let mut guard = self.clients.lock().unwrap();
        self.load(&mut guard).get(client).and_then(|p| p.get(key)).cloned()
    }

    pub fn get_all(&self, client: &str) -> BTreeMap<String, String> {
        let mut guard = self.clients.lock().unwrap();
        self.load(&mut guard).get(client).cloned().unwrap_or_default()
    }

    pub fn set(&self, client: &str, key: &str, value: &str) -> Result<(), CoreError> {
        if client.is_empty() {
            return Err(CoreError::InvalidPreference("client name is empty".into()));
        }
        if !is_valid_key(key) {
            return Err(CoreError::InvalidPreference(format!("key must be 1..={MAX_KEY_LENGTH} characters")));
        }
        if !is_valid_value(value) {
            return Err(CoreError::InvalidPreference(format!("value must be at most {MAX_VALUE_LENGTH} characters")));
        }
        let mut guard = self.clients.lock().unwrap();
        let clients = self.load(&mut guard);
        if clients.get(client).and_then(|p| p.get(key)).map(String::as_str) == Some(value) {
            return Ok(());
        }
        let mut updated = clients.clone();
        updated.entry(client.to_string()).or_default().insert(key.to_string(), value.to_string());
        self.save(&updated)?;
        *guard = Some(updated);
        Ok(())
    }

    /// Removes `key`; Ok when it is gone afterwards, even if never set.
    pub fn remove(&self, client: &str, key: &str) -> Result<(), CoreError> {
        let mut guard = self.clients.lock().unwrap();
        let clients = self.load(&mut guard);
        if !clients.get(client).is_some_and(|p| p.contains_key(key)) {
            return Ok(());
        }
        let mut updated = clients.clone();
        if let Some(prefs) = updated.get_mut(client) {
            prefs.remove(key);
            if prefs.is_empty() {
                updated.remove(client);
            }
        }
        self.save(&updated)?;
        *guard = Some(updated);
        Ok(())
    }

    fn load<'a>(&self, cache: &'a mut Option<Clients>) -> &'a Clients {
        if cache.is_none() {
            *cache = Some(self.read_file());
        }
        cache.as_ref().unwrap()
    }

    fn read_file(&self) -> Clients {
        if !self.path.is_file() {
            return Clients::new();
        }
        let parsed = std::fs::read_to_string(&self.path)
            .map_err(|e| e.to_string())
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).map_err(|e| e.to_string()))
            .and_then(|v| match v {
                serde_json::Value::Object(_) => Ok(v),
                _ => Err("not a JSON object".to_string()),
            });
        match parsed {
            Ok(value) => {
                let mut out = Clients::new();
                if let Some(clients) = value.get("clients").and_then(|c| c.as_object()) {
                    for (name, prefs) in clients {
                        if let Some(prefs) = prefs.as_object() {
                            let map = prefs
                                .iter()
                                .map(|(k, v)| (k.clone(), v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())))
                                .collect();
                            out.insert(name.clone(), map);
                        }
                    }
                }
                out
            }
            Err(err) => {
                tracing::warn!("Unreadable plugin preferences file, starting empty: {err}");
                let mut corrupt = self.path.clone().into_os_string();
                corrupt.push(".corrupt");
                if let Err(err) = std::fs::rename(&self.path, PathBuf::from(corrupt)) {
                    tracing::error!("Failed to set aside unreadable plugin preferences file: {err}");
                }
                Clients::new()
            }
        }
    }

    fn save(&self, clients: &Clients) -> Result<(), CoreError> {
        // Keys sorted (BTreeMap), "clients" before "version" as sort_keys does.
        let mut root = BTreeMap::new();
        root.insert("clients", serde_json::to_value(clients)?);
        root.insert("version", serde_json::Value::from(FILE_VERSION));
        let text = serde_json::to_string_pretty(&root)?;
        crate::atomic_write(&self.path, ".plugin_preferences.", text.as_bytes()).map_err(|e| {
            tracing::error!("Failed to write plugin preferences: {e}");
            CoreError::Io(e)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_save_round_trips_sorted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plugin_preferences.json");
        let p = PluginPreferences::new(&path);
        p.set("blender", "zeta", "1").unwrap();
        p.set("blender", "default_import_size.texture", "4K").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("{\n  \"clients\""));
        assert!(text.find("default_import_size").unwrap() < text.find("zeta").unwrap());
        assert!(text.contains("\"version\": 1"));
        // No temp files left behind.
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        let fresh = PluginPreferences::new(&path);
        assert_eq!(fresh.get("blender", "default_import_size.texture").as_deref(), Some("4K"));
        fresh.remove("blender", "zeta").unwrap();
        fresh.remove("blender", "default_import_size.texture").unwrap();
        assert!(PluginPreferences::new(&path).get_all("blender").is_empty());
    }

    #[test]
    fn corrupt_file_is_renamed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plugin_preferences.json");
        std::fs::write(&path, "{not json").unwrap();
        let p = PluginPreferences::new(&path);
        assert_eq!(p.get("blender", "x"), None);
        assert!(dir.path().join("plugin_preferences.json.corrupt").is_file());
        assert!(!path.exists());
    }

    #[test]
    fn long_key_and_value_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let p = PluginPreferences::new(&dir.path().join("p.json"));
        let long_key = "k".repeat(257);
        assert!(matches!(p.set("blender", &long_key, "v"), Err(CoreError::InvalidPreference(_))));
        assert!(matches!(p.set("blender", "", "v"), Err(CoreError::InvalidPreference(_))));
        assert!(matches!(p.set("blender", "k", &"v".repeat(4097)), Err(CoreError::InvalidPreference(_))));
        assert!(p.set("blender", &"k".repeat(256), "v").is_ok());
    }
}
