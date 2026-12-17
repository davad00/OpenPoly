//! `settings.ini`, a port of `config.py` plus our `[standalone]` engine keys.

use ini::{EscapePolicy, Ini, LineSeparator, WriteOption};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const DEFAULT: &str = "default";
pub const STANDALONE: &str = "standalone";
pub const BLENDER: &str = "blender_remote_library";

pub const DEFAULT_API_PORT: u16 = 13031;
pub const DEFAULT_BLENDER_PORT: u16 = 13032;

/// The defaults written when the file is missing, in order.
pub const DEFAULTS: &[(&str, &str, &str)] = &[
    (DEFAULT, "local_api_port", "13031"),
    (STANDALONE, "display_hidden_assets", "False"),
    (STANDALONE, "precache_drives", "all"),
    (STANDALONE, "use_startup_sync", "True"),
    (STANDALONE, "use_filewatcher", "True"),
    (STANDALONE, "use_image_cache", "True"),
    (STANDALONE, "use_tiling_detection", "False"),
    (STANDALONE, "watcher_quiet_window_sec", "2"),
    (STANDALONE, "watcher_starvation_cap_sec", "30"),
    (STANDALONE, "watcher_tick_sec", "1"),
    (BLENDER, "port", "13032"),
    (BLENDER, "idle_timeout", ""),
    (BLENDER, "generate_blend_on_thumbnail", "True"),
    (BLENDER, "debug_memory", "False"),
    (BLENDER, "mem_log_interval", "300"),
];

fn default_of(section: &str, key: &str) -> Option<&'static str> {
    DEFAULTS.iter().find(|(s, k, _)| *s == section && *k == key).map(|(_, _, v)| *v)
}

pub fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim() {
        "True" | "true" | "1" | "yes" | "Yes" | "on" => Some(true),
        "False" | "false" | "0" | "no" | "No" | "off" => Some(false),
        _ => None,
    }
}

fn bool_str(v: bool) -> &'static str {
    if v { "True" } else { "False" }
}

pub struct Settings {
    path: PathBuf,
    ini: Mutex<Ini>,
    /// False after an IO error on load: the file is never overwritten then.
    writable: bool,
}

impl Settings {
    /// Loads the file, creating it with the defaults when missing and
    /// writing defaults back for invalid ports.
    pub fn load(path: &Path) -> Self {
        let defaults = || {
            let mut ini = Ini::new();
            for (s, k, v) in DEFAULTS {
                ini.with_section(Some(*s)).set(*k, *v);
            }
            ini
        };
        let (ini, writable, create) = match std::fs::read_to_string(path) {
            Ok(text) => match Ini::load_from_str_noescape(&text) {
                Ok(ini) => (ini, true, false),
                Err(err) => {
                    tracing::error!("settings.ini could not be parsed, using defaults: {err}");
                    (defaults(), false, false)
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => (defaults(), true, true),
            Err(err) => {
                tracing::error!("settings.ini unreadable, using defaults: {err}");
                (defaults(), false, false)
            }
        };
        let settings = Self { path: path.to_path_buf(), ini: Mutex::new(ini), writable };
        if create {
            settings.save();
        }
        settings.validate_port(DEFAULT, "local_api_port");
        settings.validate_port(BLENDER, "port");
        settings
    }

    /// In-memory settings (never written), for tools and tests.
    pub fn in_memory() -> Self {
        let mut ini = Ini::new();
        for (s, k, v) in DEFAULTS {
            ini.with_section(Some(*s)).set(*k, *v);
        }
        Self { path: PathBuf::new(), ini: Mutex::new(ini), writable: false }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn validate_port(&self, section: &str, key: &str) {
        let raw = self.get_str(section, key);
        let valid = raw.as_deref().and_then(|r| r.trim().parse::<u16>().ok()).filter(|p| *p > 0);
        if valid.is_none() {
            if raw.as_deref().is_some_and(|r| !r.is_empty()) {
                tracing::warn!("Invalid {section}.{key} port defined, setting default");
            }
            self.set(section, key, default_of(section, key).unwrap_or("0"));
        }
    }

    fn save(&self) {
        if !self.writable {
            return;
        }
        let ini = self.ini.lock().unwrap();
        let mut buf = Vec::new();
        let opt = WriteOption {
            escape_policy: EscapePolicy::Nothing,
            line_separator: LineSeparator::CRLF,
            kv_separator: " = ",
        };
        if let Err(err) = ini.write_to_opt(&mut buf, opt) {
            tracing::warn!("Failed to serialise settings: {err}");
            return;
        }
        drop(ini);
        if let Err(err) = crate::atomic_write(&self.path, ".settings.", &buf) {
            tracing::warn!("Failed to save settings: {err}");
        }
    }

    pub fn get_str(&self, section: &str, key: &str) -> Option<String> {
        self.ini.lock().unwrap().get_from(Some(section), key).map(str::to_string)
    }

    pub fn set(&self, section: &str, key: &str, value: &str) {
        self.ini.lock().unwrap().with_section(Some(section)).set(key, value);
        self.save();
    }

    pub fn get_bool(&self, section: &str, key: &str, default: bool) -> bool {
        match self.get_str(section, key) {
            None => default,
            Some(raw) => parse_bool(&raw).unwrap_or_else(|| {
                tracing::warn!("Invalid boolean {section}.{key}={raw:?}, using default");
                default
            }),
        }
    }

    pub fn set_bool(&self, section: &str, key: &str, value: bool) {
        self.set(section, key, bool_str(value));
    }

    fn get_f64(&self, section: &str, key: &str, default: f64) -> f64 {
        self.get_str(section, key).and_then(|r| r.trim().parse().ok()).filter(|v: &f64| *v > 0.0).unwrap_or(default)
    }

    fn port(&self, section: &str, key: &str, default: u16) -> u16 {
        self.get_str(section, key).and_then(|r| r.trim().parse().ok()).filter(|p| *p > 0).unwrap_or(default)
    }

    pub fn local_api_port(&self) -> u16 {
        self.port(DEFAULT, "local_api_port", DEFAULT_API_PORT)
    }
    pub fn set_local_api_port(&self, port: u16) {
        self.set(DEFAULT, "local_api_port", &port.to_string());
    }
    pub fn blender_port(&self) -> u16 {
        self.port(BLENDER, "port", DEFAULT_BLENDER_PORT)
    }
    pub fn display_hidden_assets(&self) -> bool {
        self.get_bool(STANDALONE, "display_hidden_assets", false)
    }
    pub fn set_display_hidden_assets(&self, v: bool) {
        self.set_bool(STANDALONE, "display_hidden_assets", v)
    }
    pub fn auto_add_known_libraries(&self) -> bool {
        self.get_bool(STANDALONE, "auto_add_known_libraries", true)
    }
    pub fn set_auto_add_known_libraries(&self, v: bool) {
        self.set_bool(STANDALONE, "auto_add_known_libraries", v)
    }
    pub fn known_libraries_auto_added(&self) -> bool {
        self.get_bool(STANDALONE, "known_libraries_auto_added", false)
    }
    pub fn set_known_libraries_auto_added(&self, v: bool) {
        self.set_bool(STANDALONE, "known_libraries_auto_added", v)
    }
    pub fn use_startup_sync(&self) -> bool {
        self.get_bool(STANDALONE, "use_startup_sync", true)
    }
    pub fn set_use_startup_sync(&self, v: bool) {
        self.set_bool(STANDALONE, "use_startup_sync", v)
    }
    pub fn use_filewatcher(&self) -> bool {
        self.get_bool(STANDALONE, "use_filewatcher", true)
    }
    pub fn set_use_filewatcher(&self, v: bool) {
        self.set_bool(STANDALONE, "use_filewatcher", v)
    }
    pub fn use_image_cache(&self) -> bool {
        self.get_bool(STANDALONE, "use_image_cache", true)
    }
    pub fn set_use_image_cache(&self, v: bool) {
        self.set_bool(STANDALONE, "use_image_cache", v)
    }
    pub fn use_tiling_detection(&self) -> bool {
        self.get_bool(STANDALONE, "use_tiling_detection", false)
    }
    pub fn set_use_tiling_detection(&self, v: bool) {
        self.set_bool(STANDALONE, "use_tiling_detection", v)
    }
    pub fn watcher_quiet_window_sec(&self) -> f64 {
        self.get_f64(STANDALONE, "watcher_quiet_window_sec", 2.0)
    }
    pub fn watcher_starvation_cap_sec(&self) -> f64 {
        self.get_f64(STANDALONE, "watcher_starvation_cap_sec", 30.0)
    }
    pub fn watcher_tick_sec(&self) -> f64 {
        self.get_f64(STANDALONE, "watcher_tick_sec", 1.0)
    }
    /// The `FusionParams` JSON, if set.
    pub fn search_fusion(&self) -> Option<String> {
        self.get_str(STANDALONE, "search_fusion").filter(|s| !s.trim().is_empty())
    }
    pub fn set_search_fusion(&self, json: &str) {
        self.set(STANDALONE, "search_fusion", json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_creates_documented_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.ini");
        let s = Settings::load(&path);
        assert_eq!(s.local_api_port(), 13031);
        assert!(!s.display_hidden_assets());
        let text = std::fs::read_to_string(&path).unwrap();
        for needle in [
            "[default]",
            "local_api_port = 13031",
            "[standalone]",
            "display_hidden_assets = False",
            "precache_drives = all",
            "[blender_remote_library]",
            "port = 13032",
            "idle_timeout = ",
            "generate_blend_on_thumbnail = True",
            "debug_memory = False",
            "mem_log_interval = 300",
        ] {
            assert!(text.contains(needle), "missing {needle:?} in {text}");
        }
        let again = Settings::load(&path);
        assert_eq!(again.blender_port(), 13032);
        assert!(again.use_filewatcher());
    }

    #[test]
    fn invalid_port_resets_to_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.ini");
        std::fs::write(&path, "[default]\nlocal_api_port = banana\n[blender_remote_library]\nport = -5\n").unwrap();
        let s = Settings::load(&path);
        assert_eq!(s.local_api_port(), 13031);
        assert_eq!(s.blender_port(), 13032);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("local_api_port = 13031"));
        assert!(!text.contains("banana"));
    }

    #[test]
    fn invalid_bool_uses_default_and_values_persist() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.ini");
        std::fs::write(&path, "[standalone]\nuse_filewatcher = maybe\n").unwrap();
        let s = Settings::load(&path);
        assert!(s.use_filewatcher());
        s.set_display_hidden_assets(true);
        assert!(Settings::load(&path).display_hidden_assets());
    }
}
