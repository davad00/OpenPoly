use serde::{Deserialize, Serialize};

/// Events the backend broadcasts to the UI and socket clients. Serialises
/// as `{"message_type": "<snake_name>", ...fields}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "message_type", rename_all = "snake_case")]
pub enum BackendEvent {
    DirectoryAdded { dir_id: i64, path: String },
    DirectoryChanged { dir_id: i64 },
    DirectoryRemoved { path: String },
    DirectoryProgressUpdated { dir_id: i64, done: u64, total: u64 },
    DirectoryError { dir_id: i64, path: String, message: String },
    EngineStatusChanged { busy: bool },
    SoftwareConnected { session_id: String, client_name: String },
    SoftwareDisconnected { session_id: String, client_name: String },
    ActiveLocalAssetChanged { asset_id: Option<i64> },
    /// Sent only to `session_id`, never broadcast.
    ImportAsset { session_id: String, results: serde_json::Value },
    PreviewGenerated { asset_id: i64, path: String },
    /// From a second app instance; UI only, never broadcast.
    FocusWindow,
}

impl BackendEvent {
    /// Whether socket and HTTP sessions receive this event.
    pub fn is_broadcast(&self) -> bool {
        !matches!(self, Self::ImportAsset { .. } | Self::FocusWindow)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serialises_with_message_type() {
        let v = serde_json::to_value(BackendEvent::DirectoryProgressUpdated { dir_id: 3, done: 1, total: 9 }).unwrap();
        assert_eq!(v, serde_json::json!({"message_type":"directory_progress_updated","dir_id":3,"done":1,"total":9}));
        let v = serde_json::to_value(BackendEvent::ActiveLocalAssetChanged { asset_id: None }).unwrap();
        assert_eq!(v["message_type"], "active_local_asset_changed");
        assert_eq!(serde_json::to_value(BackendEvent::FocusWindow).unwrap(), serde_json::json!({"message_type":"focus_window"}));
        let back: BackendEvent = serde_json::from_str(r#"{"message_type":"engine_status_changed","busy":true}"#).unwrap();
        assert_eq!(back, BackendEvent::EngineStatusChanged { busy: true });
    }
}
