use crate::enums::{AssetType, DirState, FileExt, FileType, SubType};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// `assets.metadata` JSON.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AssetMetadata {
    pub sub_type: Option<String>,
    pub resolution: Option<String>,
    pub extensions: Vec<String>,
    pub import_groups: Vec<String>,
    pub newest_mtime_ms: i64,
    pub file_count: u32,
    pub byte_size: u64,
    /// Tiling detection result for materials and textures (`None` = not analysed).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tiling: Option<bool>,
}

/// One `assets` row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Asset {
    pub id: i64,
    pub name: String,
    pub asset_type: AssetType,
    pub thumbnail_path: String,
    pub thumbnail_path_override: String,
    pub toplevel_dir_id: i64,
    pub directory_id: i64,
    pub directory_path: String,
    pub sub_assets: Vec<i64>,
    pub data_files: Vec<i64>,
    pub hide_toplevel_auto: bool,
    pub hide_toplevel_user: bool,
    pub provider_source: String,
    pub is_parent: bool,
    pub metadata: AssetMetadata,
    pub tray_order: Option<i64>,
}

/// One `data_files` row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DataFile {
    pub id: i64,
    pub file_name: String,
    pub toplevel_dir_id: i64,
    pub directory_id: i64,
    pub absolute_directory: String,
    pub sub_file_path: String,
    pub extension: FileExt,
    pub file_type: FileType,
    pub sub_type: SubType,
    pub created_time_in_ms: i64,
    pub last_modified_time_in_ms: i64,
    pub import_group: String,
    pub resolution: String,
    pub has_asset_reference: bool,
    pub byte_size: u64,
}

impl DataFile {
    pub fn path(&self) -> PathBuf {
        PathBuf::from(&self.absolute_directory).join(&self.file_name)
    }
}

/// One `directories` row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Directory {
    pub id: i64,
    pub name: String,
    pub display_name: String,
    pub parent_id: Option<i64>,
    pub hierarchy_ids: Vec<i64>,
    pub hierarchy_names: Vec<String>,
    pub toplevel_dir_id: i64,
    pub toplevel_dir_path: String,
    pub absolute_path: String,
    pub state: DirState,
    pub process_start_ms: i64,
    pub process_end_ms: i64,
    pub priority: i64,
}

impl Directory {
    pub fn is_toplevel(&self) -> bool {
        self.toplevel_dir_id == self.id
    }
}

/// The HTTP response envelope (`models.py` APIResponse), serialised without nulls.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiResponse {
    pub status: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub results: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ApiResponse {
    pub fn success(message: impl Into<String>, results: Option<serde_json::Value>) -> Self {
        Self { status: "success".into(), message: message.into(), error_code: None, results, error: None }
    }

    pub fn fail(message: impl Into<String>, error_code: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            status: "fail".into(),
            error: Some(message.clone()),
            message,
            error_code: Some(error_code.into()),
            results: None,
        }
    }
}
