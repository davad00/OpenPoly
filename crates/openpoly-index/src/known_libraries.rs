//! Port of `known_libraries.py`: asset folders configured in the Poliigon DCC
//! addons under `~/Poliigon`.

use ini::{Ini, ParseOption};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub const KNOWN_DCC_SETTINGS: &[(&str, &str)] = &[
    ("3dsmax", "settings.ini"),
    ("Blender", "settings.ini"),
    ("cinema4d", "settings.ini"),
    ("SketchUp", "settings.json"),
];

pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from)
}

fn resolve_existing_dir(raw: &str, home: &Path) -> Option<PathBuf> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let p = if let Some(rest) = raw.strip_prefix('~') {
        home.join(rest.trim_start_matches(['/', '\\']))
    } else {
        PathBuf::from(raw)
    };
    p.is_dir().then_some(p)
}

/// A folder that contains at least one subdirectory.
pub fn is_valid_library_dir(path: &Path) -> bool {
    std::fs::read_dir(path).map(|rd| rd.filter_map(|e| e.ok()).any(|e| e.path().is_dir())).unwrap_or(false)
}

fn parse_ini(path: &Path) -> Vec<String> {
    let opt = ParseOption { enabled_quote: false, enabled_escape: false, ..Default::default() };
    let ini = match std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|t| Ini::load_from_str_opt(&t, opt).map_err(|e| e.to_string())) {
        Ok(ini) => ini,
        Err(err) => {
            tracing::warn!("known_libraries: failed to parse ini {}: {err}", path.display());
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    if let Some(dirs) = ini.section(Some("directories")) {
        out.extend(dirs.iter().map(|(_, v)| v.to_string()));
    }
    if let Some(primary) = ini.get_from(Some("library"), "primary") {
        out.push(primary.to_string());
    }
    out
}

fn parse_json(path: &Path) -> Vec<String> {
    let data: serde_json::Value = match std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string())) {
        Ok(v) => v,
        Err(err) => {
            tracing::warn!("known_libraries: failed to parse json {}: {err}", path.display());
            return Vec::new();
        }
    };
    let libs = &data["libraries"];
    let Some(additional) = libs.get("additional").map(|a| a.as_array().cloned()).unwrap_or(Some(Vec::new())) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(p) = libs.get("primary").and_then(|p| p.as_str()).filter(|p| !p.is_empty()) {
        out.push(p.to_string());
    }
    out.extend(additional.iter().filter_map(|v| v.as_str().map(str::to_string)));
    out
}

/// Existing, de-duplicated (case-insensitive) folders to auto-add.
pub fn discover(home: &Path) -> Vec<PathBuf> {
    let root = home.join("Poliigon");
    if !root.is_dir() {
        tracing::info!("known_libraries: no Poliigon root at {}, nothing to discover", root.display());
        return Vec::new();
    }
    let actual: Vec<PathBuf> = match std::fs::read_dir(&root) {
        Ok(rd) => rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_dir()).collect(),
        Err(err) => {
            tracing::warn!("known_libraries: cannot list {}: {err}", root.display());
            return Vec::new();
        }
    };
    let key = |p: &Path| p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    if let Some(lib) = resolve_existing_dir(&root.join("Library").to_string_lossy(), home) {
        seen.insert(key(&lib));
        out.push(lib);
    }
    for (dcc, file) in KNOWN_DCC_SETTINGS {
        let Some(dir) = actual.iter().find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(dcc))) else {
            continue;
        };
        let settings = dir.join(file);
        if !settings.is_file() {
            continue;
        }
        let raw = if file.ends_with(".ini") { parse_ini(&settings) } else { parse_json(&settings) };
        for r in raw {
            if let Some(p) = resolve_existing_dir(&r, home) {
                if seen.insert(key(&p)) {
                    out.push(p);
                }
            }
        }
    }
    tracing::info!("known_libraries: discovered {} folder(s) to auto-add", out.len());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_from_dcc_settings() {
        let home = tempfile::tempdir().unwrap();
        let h = home.path();
        let poli = h.join("Poliigon");
        for d in ["Library", "blender", "SketchUp", "3dsmax"] {
            std::fs::create_dir_all(poli.join(d)).unwrap();
        }
        let extra = h.join("Extra Assets 100%");
        let extra2 = h.join("More");
        std::fs::create_dir_all(&extra).unwrap();
        std::fs::create_dir_all(&extra2).unwrap();
        std::fs::write(
            poli.join("blender").join("settings.ini"),
            format!("[directories]\n0 = {}\n1 = {}\n2 = C:\\does\\not\\exist\n[library]\nprimary = {}\n", extra.display(), extra.display(), poli.join("Library").display()),
        )
        .unwrap();
        std::fs::write(
            poli.join("SketchUp").join("settings.json"),
            serde_json::json!({"libraries": {"primary": extra2.display().to_string(), "additional": [extra.display().to_string()]}}).to_string(),
        )
        .unwrap();
        std::fs::write(poli.join("3dsmax").join("settings.ini"), "garbage [[[").unwrap();
        let found = discover(h);
        assert_eq!(found, vec![poli.join("Library"), extra, extra2]);
        assert!(is_valid_library_dir(&poli));
        assert!(!is_valid_library_dir(&poli.join("Library")));
    }
}
