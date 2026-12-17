use serde::{Deserialize, Serialize};
use std::path::Path;

/// `<data>/runtime.json`: where a running instance listens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeInfo {
    pub http_port: u16,
    pub socket_port: u16,
    pub pid: u32,
}

pub fn write(path: &Path, info: &RuntimeInfo) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(info).map_err(std::io::Error::other)?;
    openpoly_core::atomic_write(path, ".runtime.", text.as_bytes())
}

pub fn read(path: &Path) -> Option<RuntimeInfo> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}
