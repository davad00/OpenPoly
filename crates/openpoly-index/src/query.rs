//! Asset queries over the index (`DatabaseApi.get_assets` and friends).

use crate::db::{ASSET_COLS, DatabaseApi, FILE_COLS, IndexError, Result, asset_from_row, clean_path, file_from_row};
use openpoly_core::{Asset, AssetType, DataFile};
use rusqlite::types::Value;
use std::collections::{BTreeSet, HashMap};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SortOption {
    #[default]
    Name,
    RecentlyModified,
}

impl SortOption {
    pub fn parse(s: Option<&str>) -> Self {
        match s.map(str::to_ascii_lowercase).as_deref() {
            Some("recently_modified") | Some("recent") | Some("modified") => Self::RecentlyModified,
            _ => Self::Name,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AssetQuery {
    /// Recursive folder scope; None = all libraries.
    pub folder: Option<String>,
    pub types: Vec<AssetType>,
    /// Lower-case extensions without dot.
    pub extensions: Vec<String>,
    /// Simple name substring filter (the backend uses `ids` for ranked search).
    pub text: Option<String>,
    /// Restrict to these ids (from the name index).
    pub ids: Option<Vec<i64>>,
    pub sort: SortOption,
    pub reverse: bool,
    pub page: u32,
    pub per_page: u32,
    pub include_hidden: bool,
    pub list_extensions: bool,
    /// `Some(true)`: only assets detected as tiling; `Some(false)`: only
    /// analysed assets that do not tile.
    pub tiling: Option<bool>,
}

impl Default for AssetQuery {
    fn default() -> Self {
        Self {
            folder: None,
            types: Vec::new(),
            extensions: Vec::new(),
            text: None,
            ids: None,
            sort: SortOption::Name,
            reverse: false,
            page: 1,
            per_page: 50,
            include_hidden: false,
            list_extensions: false,
            tiling: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AssetPage {
    pub assets: Vec<Asset>,
    pub total: u64,
    pub available_extensions: Option<Vec<String>>,
}

pub const MAX_PER_PAGE: u32 = 500;

pub fn validate_paging(page: u32, per_page: u32) -> Result<()> {
    if page < 1 {
        return Err(IndexError::InvalidRequest("page_number must be at least 1".into()));
    }
    if !(1..=MAX_PER_PAGE).contains(&per_page) {
        return Err(IndexError::InvalidRequest(format!("assets_per_page must be between 1 and {MAX_PER_PAGE}")));
    }
    Ok(())
}

fn escape_like(s: &str) -> String {
    s.replace('!', "!!").replace('%', "!%").replace('_', "!_")
}

/// SQL `WHERE` fragment and parameters for a folder scope (the folder or below).
fn folder_clause(folder: &str, params: &mut Vec<Value>) -> String {
    let f = clean_path(folder);
    params.push(Value::Text(f.clone()));
    params.push(Value::Text(format!("{}{}%", escape_like(f.trim_end_matches(['\\', '/'])), std::path::MAIN_SEPARATOR)));
    "(assets.directory_path = ? COLLATE NOCASE OR assets.directory_path LIKE ? ESCAPE '!')".into()
}

struct Filter {
    sql: Vec<String>,
    params: Vec<Value>,
}

fn build_filter(q: &AssetQuery, with_extensions: bool) -> Filter {
    let mut sql = Vec::new();
    let mut params = Vec::new();
    if let Some(folder) = q.folder.as_deref().filter(|f| !f.is_empty()) {
        sql.push(folder_clause(folder, &mut params));
    }
    if !q.types.is_empty() {
        let marks = vec!["?"; q.types.len()].join(",");
        sql.push(format!("assets.type IN ({marks})"));
        params.extend(q.types.iter().map(|t| Value::Integer(t.to_i64())));
    }
    if with_extensions && !q.extensions.is_empty() {
        let marks = vec!["?"; q.extensions.len()].join(",");
        sql.push(format!("EXISTS (SELECT 1 FROM json_each(assets.metadata, '$.extensions') je WHERE je.value IN ({marks}))"));
        params.extend(q.extensions.iter().map(|e| Value::Text(e.to_lowercase())));
    }
    if let Some(tiling) = q.tiling {
        sql.push("json_extract(assets.metadata, '$.tiling') = ?".into());
        params.push(Value::Integer(i64::from(tiling)));
    }
    if let Some(text) = q.text.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        sql.push("assets.name LIKE ? ESCAPE '!'".into());
        params.push(Value::Text(format!("%{}%", escape_like(text))));
    }
    if let Some(ids) = &q.ids {
        sql.push("assets.id IN (SELECT value FROM json_each(?))".into());
        params.push(Value::Text(serde_json::to_string(ids).unwrap()));
    }
    if !q.include_hidden {
        sql.push("COALESCE(assets.hide_toplevel_auto, 0) = 0 AND COALESCE(assets.hide_toplevel_user, 0) = 0".into());
    }
    Filter { sql, params }
}

fn where_sql(f: &Filter) -> String {
    if f.sql.is_empty() { String::new() } else { format!("WHERE {}", f.sql.join(" AND ")) }
}

impl DatabaseApi {
    /// A page of assets. A page past the end (page > 1, no rows) is an
    /// `InvalidRequest`, as in the original.
    pub fn query_assets(&self, q: &AssetQuery) -> Result<AssetPage> {
        validate_paging(q.page, q.per_page)?;
        let filter = build_filter(q, true);
        let w = where_sql(&filter);
        let dir = if q.reverse { "DESC" } else { "ASC" };
        let order = match q.sort {
            SortOption::Name => format!("name COLLATE NOCASE {dir}, id {dir}"),
            SortOption::RecentlyModified => {
                let d = if q.reverse { "ASC" } else { "DESC" };
                format!("COALESCE(json_extract(metadata, '$.newest_mtime_ms'), 0) {d}, id {d}")
            }
        };
        let offset = i64::from(q.page - 1) * i64::from(q.per_page);
        let (assets, total) = self.read(|c| {
            let total: i64 =
                c.query_row(&format!("SELECT COUNT(*) FROM assets {w}"), rusqlite::params_from_iter(filter.params.iter()), |r| r.get(0))?;
            let mut params = filter.params.clone();
            params.push(Value::Integer(i64::from(q.per_page)));
            params.push(Value::Integer(offset));
            let mut st = c.prepare(&format!("SELECT {ASSET_COLS} FROM assets {w} ORDER BY {order} LIMIT ? OFFSET ?"))?;
            let rows: rusqlite::Result<Vec<Asset>> = st.query_map(rusqlite::params_from_iter(params.iter()), asset_from_row)?.collect();
            Ok((rows?, total))
        })?;
        if q.page > 1 && assets.is_empty() {
            return Err(IndexError::InvalidRequest("Page number is out of range".into()));
        }
        let available_extensions = if q.list_extensions {
            let f = build_filter(q, false);
            let w = where_sql(&f);
            Some(self.read(|c| {
                let mut st = c.prepare(&format!(
                    "SELECT DISTINCT je.value FROM assets, json_each(assets.metadata, '$.extensions') je {w} ORDER BY je.value"
                ))?;
                st.query_map(rusqlite::params_from_iter(f.params.iter()), |r| r.get::<_, String>(0))?.collect()
            })?)
        } else {
            None
        };
        Ok(AssetPage { assets, total: total as u64, available_extensions })
    }

    /// Ids of every asset matching the scope and filters (no paging).
    pub fn asset_ids(&self, q: &AssetQuery) -> Result<Vec<i64>> {
        let f = build_filter(q, true);
        let w = where_sql(&f);
        self.read(|c| {
            let mut st = c.prepare(&format!("SELECT id FROM assets {w}"))?;
            st.query_map(rusqlite::params_from_iter(f.params.iter()), |r| r.get(0))?.collect()
        })
    }

    pub fn asset(&self, id: i64) -> Result<Option<Asset>> {
        use rusqlite::OptionalExtension;
        self.read(|c| c.query_row(&format!("SELECT {ASSET_COLS} FROM assets WHERE id = ?1"), [id], asset_from_row).optional())
    }

    /// Assets by id, in the order of `ids` (missing ids are skipped).
    pub fn assets_by_ids(&self, ids: &[i64]) -> Result<Vec<Asset>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let json = serde_json::to_string(ids).unwrap();
        let found: HashMap<i64, Asset> = self.read(|c| {
            let mut st = c.prepare(&format!("SELECT {ASSET_COLS} FROM assets WHERE id IN (SELECT value FROM json_each(?1))"))?;
            st.query_map([json], asset_from_row)?.map(|r| r.map(|a| (a.id, a))).collect()
        })?;
        Ok(ids.iter().filter_map(|id| found.get(id).cloned()).collect())
    }

    /// The data files of an asset, in the asset's order.
    pub fn files_for_asset(&self, asset: &Asset) -> Result<Vec<DataFile>> {
        if asset.data_files.is_empty() {
            return Ok(Vec::new());
        }
        let json = serde_json::to_string(&asset.data_files).unwrap();
        let found: HashMap<i64, DataFile> = self.read(|c| {
            let mut st = c.prepare(&format!("SELECT {FILE_COLS} FROM data_files WHERE id IN (SELECT value FROM json_each(?1))"))?;
            st.query_map([json], file_from_row)?.map(|r| r.map(|f| (f.id, f))).collect()
        })?;
        Ok(asset.data_files.iter().filter_map(|id| found.get(id).cloned()).collect())
    }

    /// Asset counts of each path and everything below it.
    pub fn count_by_prefix(&self, paths: &[String], include_hidden: bool) -> Result<HashMap<String, u64>> {
        let mut out = HashMap::new();
        for p in paths {
            let q = AssetQuery { folder: Some(p.clone()), include_hidden, ..Default::default() };
            let f = build_filter(&q, false);
            let w = where_sql(&f);
            let n: i64 = self.read(|c| c.query_row(&format!("SELECT COUNT(*) FROM assets {w}"), rusqlite::params_from_iter(f.params.iter()), |r| r.get(0)))?;
            out.insert(p.clone(), n as u64);
        }
        Ok(out)
    }

    /// (id, name, directory_path) of every asset, for the name index.
    pub fn all_names(&self) -> Result<Vec<(i64, String, String)>> {
        self.read(|c| {
            let mut st = c.prepare("SELECT id, COALESCE(name, ''), COALESCE(directory_path, '') FROM assets")?;
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect()
        })
    }

    /// (id, effective thumbnail path) of every asset with a thumbnail, for
    /// the semantic vector store (keyed by thumbnail, F-DB-VECTORS).
    pub fn all_thumbnails(&self) -> Result<Vec<(i64, String)>> {
        self.read(|c| {
            let mut st = c.prepare(
                "SELECT id, COALESCE(NULLIF(thumbnail_path_override, ''), thumbnail_path) AS t FROM assets WHERE COALESCE(t, '') <> ''",
            )?;
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
        })
    }

    pub fn asset_count(&self) -> Result<u64> {
        self.read(|c| c.query_row("SELECT COUNT(*) FROM assets", [], |r| r.get::<_, i64>(0))).map(|n| n as u64)
    }

    /// Every extension present in the library.
    pub fn all_extensions(&self) -> Result<BTreeSet<String>> {
        self.read(|c| {
            let mut st = c.prepare("SELECT DISTINCT je.value FROM assets, json_each(assets.metadata, '$.extensions') je")?;
            st.query_map([], |r| r.get::<_, String>(0))?.collect()
        })
    }
}
