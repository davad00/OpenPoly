//! Shared UI state: current folder, filters, sort, selection and the active tab.

use openpoly_core::{Asset, AssetType};
use openpoly_server::{AppliedFilters, AssetsRequest};
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Local,
    Search,
    Online,
    Create,
    Sync,
    Team,
}

/// Which generator the Create page shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateMode {
    Texture,
    Model,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    Name,
    Modified,
}

impl Sort {
    pub fn option(self) -> &'static str {
        match self {
            Sort::Name => "name",
            Sort::Modified => "recently_modified",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Sort::Name => "Name",
            Sort::Modified => "Recently modified",
        }
    }
}

/// Filter chips in the command bar, in the original order.
pub const TYPE_FILTERS: &[AssetType] =
    &[AssetType::Model, AssetType::Material, AssetType::Hdri, AssetType::Image, AssetType::Unknown];

#[derive(Debug, Clone)]
pub struct AppState {
    pub tab: Tab,
    /// `None` = "All Assets".
    pub folder: Option<String>,
    pub types: BTreeSet<&'static str>,
    pub extensions: BTreeSet<String>,
    /// Tiling filter (shown while tiling detection is on).
    pub tiling: Option<bool>,
    pub sort: Sort,
    pub reverse: bool,
    pub folder_query: String,
    pub selected_index: Option<usize>,
    pub selected_asset: Option<i64>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            tab: Tab::Local,
            folder: None,
            types: BTreeSet::new(),
            extensions: BTreeSet::new(),
            tiling: None,
            sort: Sort::Name,
            reverse: false,
            folder_query: String::new(),
            selected_index: None,
            selected_asset: None,
        }
    }
}

pub fn type_key(t: AssetType) -> &'static str {
    match t {
        AssetType::Model => "model",
        AssetType::Material => "material",
        AssetType::Hdri => "hdri",
        AssetType::Image => "image",
        _ => "file",
    }
}

impl AppState {
    pub fn request(&self, page: u32, per_page: u32) -> AssetsRequest {
        let query = self.folder_query.trim();
        AssetsRequest {
            session_id: None,
            folder_path: self.folder.clone(),
            page_number: page,
            assets_per_page: per_page,
            // A typed folder filter ranks by name unless the user picked a sort.
            search_query: (!query.is_empty()).then(|| query.to_string()),
            sort_option: if query.is_empty() || self.sort != Sort::Name { Some(self.sort.option().into()) } else { None },
            reverse_order: Some(self.reverse),
            applied_filters: AppliedFilters {
                asset_types: self.types.iter().map(|s| s.to_string()).collect(),
                extensions: self.extensions.iter().cloned().collect(),
                tilings: match self.tiling {
                    Some(true) => vec!["tiling".into()],
                    Some(false) => vec!["non_tiling".into()],
                    None => Vec::new(),
                },
            },
            list_extensions: Some(page == 1),
            ..Default::default()
        }
    }
}

/// What a grid card needs.
#[derive(Debug, Clone, PartialEq)]
pub struct CardItem {
    pub id: i64,
    pub name: String,
    pub asset_type: AssetType,
    pub thumb_src: String,
    pub directory_path: String,
}

impl CardItem {
    pub fn from_asset(a: &Asset) -> Self {
        let thumb = if a.thumbnail_path_override.is_empty() { &a.thumbnail_path } else { &a.thumbnail_path_override };
        Self {
            id: a.id,
            name: a.name.clone(),
            asset_type: a.asset_type,
            thumb_src: thumb.clone(),
            directory_path: a.directory_path.clone(),
        }
    }

    /// From an `assets/search` result item.
    pub fn from_json(v: &Value) -> Option<Self> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        let over = s("thumbnail_path_override");
        Some(Self {
            id: v.get("asset_id")?.as_i64()?,
            name: s("asset_name"),
            asset_type: AssetType::parse(&s("type")).unwrap_or(AssetType::Unknown),
            thumb_src: if over.is_empty() { s("thumbnail_path") } else { over },
            directory_path: s("directory_path"),
        })
    }
}
