//! `Backend`: the in-process service that replaces `PolydexService`.
//! Every method blocks (SQLite, file system); call it off the UI thread.

use crate::error::BackendError;
use crate::sessions::Sessions;
use openpoly_core::{AppPaths, Asset, AssetType, BackendEvent, DataFile, Directory, PluginPreferences, Settings};
use openpoly_dcc::{DccKind, DccManager, DccStatus, SendOutcome};
use openpoly_fileops::FileClipboard;
use openpoly_index::query::SortOption;
use openpoly_index::{AssetQuery, Callbacks, DatabaseApi, Indexer, IndexerHandle, Job, Relation, Watcher, check_relation};
use openpoly_search::{FusionParams, NameIndex, NullSemantic, SearchHistory, SemanticProvider, SemanticStatus, SharedNameIndex, fuse};
use openpoly_thumbs::ThumbCache;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;

pub type Result<T> = std::result::Result<T, BackendError>;

/// Upper bound of name hits ranked per search (the original passes the page
/// size, which leaves later pages empty; we rank more so paging works).
pub const SEARCH_LIMIT: usize = 5000;
pub const BUS_CAPACITY: usize = 1024;
pub const STANDALONE_CLIENT: &str = "standalone";

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct AppliedFilters {
    pub asset_types: Vec<String>,
    #[serde(alias = "file_extensions", alias = "extension")]
    pub extensions: Vec<String>,
    /// `"tiling"` and/or `"non_tiling"`; empty or both = no tiling filter.
    #[serde(alias = "tiling")]
    pub tilings: Vec<String>,
}

impl AppliedFilters {
    fn tiling(&self) -> Option<bool> {
        let has = |k: &str| self.tilings.iter().any(|t| t.eq_ignore_ascii_case(k));
        match (has("tiling"), has("non_tiling")) {
            (true, false) => Some(true),
            (false, true) => Some(false),
            _ => None,
        }
    }
}

/// `AssetsRequest` / `SearchRequest` (`models.py`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct AssetsRequest {
    pub session_id: Option<String>,
    pub folder_path: Option<String>,
    pub page_number: u32,
    pub assets_per_page: u32,
    pub search_query: Option<String>,
    pub sort_option: Option<String>,
    pub reverse_order: Option<bool>,
    pub applied_filters: AppliedFilters,
    pub list_extensions: Option<bool>,
    pub list_tilings: Option<bool>,
    pub image: Option<String>,
    pub sources: Option<Vec<String>>,
}

impl Default for AssetsRequest {
    fn default() -> Self {
        Self {
            session_id: None,
            folder_path: None,
            page_number: 1,
            assets_per_page: 50,
            search_query: None,
            sort_option: None,
            reverse_order: None,
            applied_filters: AppliedFilters::default(),
            list_extensions: None,
            list_tilings: None,
            image: None,
            sources: None,
        }
    }
}

impl AssetsRequest {
    pub fn text(&self) -> Option<&str> {
        self.search_query.as_deref().map(str::trim).filter(|q| !q.is_empty())
    }

    fn query(&self, include_hidden: bool) -> AssetQuery {
        AssetQuery {
            folder: self.folder_path.clone().filter(|f| !f.is_empty()),
            types: self.applied_filters.asset_types.iter().filter_map(|t| AssetType::parse_filter(t)).collect(),
            extensions: self.applied_filters.extensions.iter().map(|e| e.trim_start_matches('.').to_lowercase()).collect(),
            text: None,
            ids: None,
            sort: SortOption::parse(self.sort_option.as_deref()),
            reverse: self.reverse_order.unwrap_or(false),
            page: self.page_number,
            per_page: self.assets_per_page,
            include_hidden,
            list_extensions: self.list_extensions.unwrap_or(false),
            tiling: self.applied_filters.tiling(),
        }
    }
}

struct Inner {
    paths: AppPaths,
    settings: Settings,
    db: Arc<DatabaseApi>,
    indexer: IndexerHandle,
    names: SharedNameIndex,
    history: SearchHistory,
    thumbs: Arc<ThumbCache>,
    sessions: Sessions,
    dcc: DccManager,
    semantic: Arc<dyn SemanticProvider>,
    /// `NullOnline` unless the app passes `PoliigonOnline`.
    online: Arc<dyn openpoly_online::OnlineLibrary>,
    bus: broadcast::Sender<BackendEvent>,
    prefs: PluginPreferences,
    reset_lock: Mutex<()>,
    active_asset: Mutex<Option<i64>>,
    watcher: Mutex<Option<Watcher>>,
    fusion: Mutex<FusionParams>,
    http_port: AtomicU16,
    socket_port: AtomicU16,
    known_checked: AtomicBool,
    /// Shared with the indexer; mirrors `use_tiling_detection`.
    tiling: Arc<AtomicBool>,
    db_rebuilt: bool,
}

#[derive(Clone)]
pub struct Backend {
    inner: Arc<Inner>,
}

fn check_thread() {
    debug_assert!(std::thread::current().name() != Some("main"), "Backend called on the UI thread");
}

fn sync_semantic(db: &DatabaseApi, semantic: &dyn SemanticProvider) {
    match db.all_thumbnails() {
        Ok(rows) => semantic.sync(rows),
        Err(err) => tracing::warn!("semantic sync failed: {err}"),
    }
}

/// Grid thumbnail size the app requests (`asset_card::THUMB_SIZE`).
pub const PRECACHE_THUMB_SIZE: u32 = 256;

/// Pre-caches grid thumbnails of libraries on network volumes after each
/// finished scan, one file at a time, so browsing a slow share reads the
/// local PNG cache instead of the full-size images over the network.
fn spawn_slow_volume_precache(mut rx: broadcast::Receiver<BackendEvent>, db: Arc<DatabaseApi>, thumbs: Arc<ThumbCache>) {
    let _ = std::thread::Builder::new().name("polydex-precache".into()).spawn(move || {
        loop {
            let dir_id = match rx.blocking_recv() {
                Ok(BackendEvent::DirectoryProgressUpdated { dir_id, done, total }) if done == total => dir_id,
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            };
            let Ok(Some(dir)) = db.directory(dir_id) else { continue };
            if !openpoly_index::is_slow_volume(Path::new(&dir.toplevel_dir_path)) {
                continue;
            }
            let n = precache_folder(&db, &thumbs, &dir.absolute_path);
            tracing::info!("pre-cached {n} thumbnails for network library {}", dir.absolute_path);
        }
    });
}

/// Creates the missing grid thumbnails under `folder`; returns how many exist now.
pub fn precache_folder(db: &DatabaseApi, thumbs: &ThumbCache, folder: &str) -> usize {
    let mut done = 0;
    let mut page = 1;
    loop {
        let q = AssetQuery { folder: Some(folder.to_string()), page, per_page: openpoly_index::query::MAX_PER_PAGE, include_hidden: true, ..Default::default() };
        let Ok(p) = db.query_assets(&q) else { break };
        for a in &p.assets {
            let src = if a.thumbnail_path_override.is_empty() { &a.thumbnail_path } else { &a.thumbnail_path_override };
            if !src.is_empty() && thumbs.get_or_create(Path::new(src), PRECACHE_THUMB_SIZE).is_ok() {
                done += 1;
            }
        }
        if p.assets.len() < q.per_page as usize {
            break;
        }
        page += 1;
    }
    done
}

fn rebuild_names(db: &DatabaseApi, names: &SharedNameIndex) {
    match db.all_names() {
        Ok(rows) => names.store(Arc::new(NameIndex::with_folders(rows))),
        Err(err) => tracing::warn!("name index rebuild failed: {err}"),
    }
}

impl Backend {
    /// Opens the data folder, settings, library DB and starts the indexer
    /// (and the watcher when `use_filewatcher` is on).
    pub fn new(paths: AppPaths) -> Result<Self> {
        Self::with_semantic(paths, Arc::new(NullSemantic))
    }

    pub fn with_semantic(paths: AppPaths, semantic: Arc<dyn SemanticProvider>) -> Result<Self> {
        Self::build(paths, semantic, Arc::new(openpoly_online::NullOnline), openpoly_dcc::Env::from_system())
    }

    /// The app's constructor: semantic search and the online library.
    pub fn with_services(
        paths: AppPaths,
        semantic: Arc<dyn SemanticProvider>,
        online: Arc<dyn openpoly_online::OnlineLibrary>,
    ) -> Result<Self> {
        Self::build(paths, semantic, online, openpoly_dcc::Env::from_system())
    }

    /// Like `new`, with DCC discovery rooted at `env` (tests).
    pub fn with_dcc_env(paths: AppPaths, env: openpoly_dcc::Env) -> Result<Self> {
        Self::build(paths, Arc::new(NullSemantic), Arc::new(openpoly_online::NullOnline), env)
    }

    fn build(
        paths: AppPaths,
        semantic: Arc<dyn SemanticProvider>,
        online: Arc<dyn openpoly_online::OnlineLibrary>,
        dcc_env: openpoly_dcc::Env,
    ) -> Result<Self> {
        paths.ensure().map_err(|e| BackendError::Internal(format!("cannot create data folders: {e}")))?;
        let settings = Settings::load(&paths.settings_ini());
        let db = Arc::new(DatabaseApi::open(&paths.library_db())?);
        let names = NameIndex::with_folders(db.all_names()?).shared();
        sync_semantic(&db, semantic.as_ref());
        let (bus, _) = broadcast::channel(BUS_CAPACITY);
        let cb = {
            let bus = bus.clone();
            let db = db.clone();
            let names = names.clone();
            let semantic = semantic.clone();
            Callbacks {
                event: Arc::new(move |e| {
                    let _ = bus.send(e);
                }),
                committed: Arc::new(move || {
                    rebuild_names(&db, &names);
                    sync_semantic(&db, semantic.as_ref());
                }),
            }
        };
        let tiling = Arc::new(AtomicBool::new(settings.use_tiling_detection()));
        let indexer =
            Indexer::new(db.clone(), &[paths.data.clone(), paths.cache.clone()], cb).with_tiling_flag(tiling.clone()).spawn();
        let thumbs = Arc::new(ThumbCache::new(&paths.thumbs()));
        spawn_slow_volume_precache(bus.subscribe(), db.clone(), thumbs.clone());
        let fusion = FusionParams::from_json_or_default(settings.search_fusion().as_deref());
        let inner = Inner {
            history: SearchHistory::open(&paths.search_history()),
            thumbs,
            prefs: PluginPreferences::new(&paths.plugin_preferences()),
            sessions: Sessions::default(),
            dcc: DccManager::new(dcc_env, &paths.connections()),
            semantic,
            online,
            reset_lock: Mutex::new(()),
            active_asset: Mutex::new(None),
            watcher: Mutex::new(None),
            fusion: Mutex::new(fusion),
            http_port: AtomicU16::new(0),
            socket_port: AtomicU16::new(0),
            known_checked: AtomicBool::new(false),
            tiling,
            db_rebuilt: db.rebuilt,
            paths,
            settings,
            db,
            indexer,
            names,
            bus,
        };
        let backend = Self { inner: Arc::new(inner) };
        if backend.inner.settings.use_startup_sync() {
            backend.inner.indexer.send(Job::DetectChanges);
        }
        if backend.inner.settings.use_filewatcher() {
            backend.start_watcher();
        }
        // Startup DCC discovery, off the caller's thread.
        let b = backend.clone();
        let _ = std::thread::Builder::new().name("openpoly-dcc".into()).spawn(move || {
            for s in b.dcc_statuses() {
                let versions: Vec<&str> = s.versions.iter().map(|(v, _)| v.as_str()).collect();
                tracing::info!("DCC {}: versions {versions:?}", s.kind.label());
            }
        });
        Ok(backend)
    }

    fn start_watcher(&self) {
        let roots: Vec<PathBuf> = self
            .inner
            .db
            .toplevel_directories()
            .map(|d| d.into_iter().map(|d| PathBuf::from(d.absolute_path)).filter(|p| p.is_dir()).collect())
            .unwrap_or_default();
        let s = &self.inner.settings;
        let indexer = self.inner.indexer.clone();
        let w = Watcher::start(
            &roots,
            Duration::from_secs_f64(s.watcher_quiet_window_sec()),
            Duration::from_secs_f64(s.watcher_starvation_cap_sec()),
            Duration::from_secs_f64(s.watcher_tick_sec()),
            move |batch| indexer.send(Job::FsEvents(batch)),
        );
        *self.inner.watcher.lock().unwrap() = Some(w);
    }

    /// Turns the file watcher on or off and saves the setting.
    pub fn set_use_filewatcher(&self, on: bool) {
        check_thread();
        self.inner.settings.set_use_filewatcher(on);
        if on {
            if self.inner.watcher.lock().unwrap().is_none() {
                self.start_watcher();
            }
        } else {
            self.inner.watcher.lock().unwrap().take();
        }
    }

    /// Turns tiling detection on or off and saves the setting. Turning it on
    /// queues a change scan, which analyses materials and textures that have
    /// no tiling flag yet.
    pub fn set_use_tiling_detection(&self, on: bool) {
        self.inner.settings.set_use_tiling_detection(on);
        if !self.inner.tiling.swap(on, Ordering::SeqCst) && on {
            self.inner.indexer.send(Job::DetectChanges);
        }
    }

    /// Which tiling filter values have matches for `req`'s folder and filters.
    pub fn available_tilings(&self, req: &AssetsRequest) -> Result<Vec<&'static str>> {
        let mut q = req.query(self.inner.settings.display_hidden_assets());
        q.page = 1;
        q.per_page = 1;
        q.list_extensions = false;
        let mut out = Vec::new();
        for (value, key) in [(true, "tiling"), (false, "non_tiling")] {
            q.tiling = Some(value);
            if self.inner.db.query_assets(&q)?.total > 0 {
                out.push(key);
            }
        }
        Ok(out)
    }

    // ---- accessors ----

    pub fn paths(&self) -> &AppPaths {
        &self.inner.paths
    }
    pub fn settings(&self) -> &Settings {
        &self.inner.settings
    }
    pub fn db(&self) -> &Arc<DatabaseApi> {
        &self.inner.db
    }
    pub fn sessions(&self) -> &Sessions {
        &self.inner.sessions
    }
    pub fn thumbs(&self) -> &Arc<ThumbCache> {
        &self.inner.thumbs
    }
    pub fn indexer(&self) -> &IndexerHandle {
        &self.inner.indexer
    }
    pub fn subscribe(&self) -> broadcast::Receiver<BackendEvent> {
        self.inner.bus.subscribe()
    }
    pub fn emit(&self, e: BackendEvent) {
        let _ = self.inner.bus.send(e);
    }
    /// True when a corrupt library index was set aside at startup.
    pub fn db_rebuilt(&self) -> bool {
        self.inner.db_rebuilt
    }
    /// The online library (`NullOnline` or `PoliigonOnline`).
    pub fn online(&self) -> Arc<dyn openpoly_online::OnlineLibrary> {
        self.inner.online.clone()
    }
    pub fn semantic_status(&self) -> SemanticStatus {
        self.inner.semantic.status()
    }
    pub fn set_ports(&self, http: u16, socket: u16) {
        self.inner.http_port.store(http, Ordering::SeqCst);
        self.inner.socket_port.store(socket, Ordering::SeqCst);
    }
    pub fn http_port(&self) -> u16 {
        self.inner.http_port.load(Ordering::SeqCst)
    }
    pub fn socket_port(&self) -> u16 {
        self.inner.socket_port.load(Ordering::SeqCst)
    }
    pub fn fusion_params(&self) -> FusionParams {
        self.inner.fusion.lock().unwrap().clone()
    }
    pub fn set_fusion_params(&self, json: &str) -> Result<()> {
        let p: FusionParams = serde_json::from_str(json).map_err(|e| BackendError::InvalidRequest(e.to_string()))?;
        self.inner.settings.set_search_fusion(json);
        *self.inner.fusion.lock().unwrap() = p;
        Ok(())
    }
    /// Blocks until the indexer is idle (tests and tools).
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        self.inner.indexer.wait_idle(timeout)
    }

    // ---- directories ----

    fn toplevel_paths(&self) -> Result<HashMap<i64, String>> {
        Ok(self.inner.db.toplevel_directories()?.into_iter().map(|d| (d.id, d.absolute_path)).collect())
    }

    fn dir_json(d: &Directory, count: u64) -> Value {
        json!({
            "directory_id": d.id,
            "directory_path": d.absolute_path,
            "name": d.name,
            "display_name": d.display_name,
            "parent_id": d.parent_id,
            "hierarchy_ids": d.hierarchy_ids,
            "hierarchy_names": d.hierarchy_names,
            "toplevel_dir_id": d.toplevel_dir_id,
            "state": d.state,
            "asset_count": count,
        })
    }

    /// One-time auto-add of known libraries (`auto_add_known_libraries`).
    pub fn auto_add_known_libraries(&self) {
        if self.inner.known_checked.swap(true, Ordering::SeqCst) {
            return;
        }
        let s = &self.inner.settings;
        if !s.auto_add_known_libraries() || s.known_libraries_auto_added() {
            return;
        }
        if let Some(home) = openpoly_index::known_libraries::home_dir() {
            for p in openpoly_index::known_libraries::discover(&home) {
                if openpoly_index::known_libraries::is_valid_library_dir(&p) {
                    if let Ok(v) = self.add_directory(&p.to_string_lossy()) {
                        tracing::info!("auto-added known library {}: {}", p.display(), v["relation"]);
                    }
                }
            }
        }
        s.set_known_libraries_auto_added(true);
    }

    /// Top-level libraries with their asset counts.
    pub fn directories(&self) -> Result<Vec<Value>> {
        check_thread();
        self.auto_add_known_libraries();
        let tops = self.inner.db.toplevel_directories()?;
        let paths: Vec<String> = tops.iter().map(|d| d.absolute_path.clone()).collect();
        let counts = self.inner.db.count_by_prefix(&paths, self.inner.settings.display_hidden_assets())?;
        Ok(tops.iter().map(|d| Self::dir_json(d, counts.get(&d.absolute_path).copied().unwrap_or(0))).collect())
    }

    /// Every folder row (libraries and subfolders), for the navigation tree.
    pub fn all_directories(&self) -> Result<Vec<Directory>> {
        check_thread();
        Ok(self.inner.db.all_directories()?)
    }

    pub fn relation(&self, path: &str) -> Result<Relation> {
        let tops: Vec<(i64, String, String)> =
            self.inner.db.toplevel_directories()?.into_iter().map(|d| (d.id, d.name, d.absolute_path)).collect();
        let ex = [self.inner.paths.data.as_path(), self.inner.paths.cache.as_path()];
        Ok(check_relation(Path::new(path), &tops, &ex))
    }

    fn relation_json(&self, path: &str, rel: &Relation) -> Result<Value> {
        let mut v = json!({"relation": rel.name(), "path": path});
        match rel {
            Relation::Exists { toplevel_id } => v["toplevel_dir_id"] = json!(toplevel_id),
            Relation::Child { toplevel_id } => {
                let d = self.inner.db.directory_by_path(path)?;
                v["directory_id"] = json!(d.as_ref().map(|d| d.id).unwrap_or(*toplevel_id));
                v["hierarchy_ids"] = json!(d.map(|d| d.hierarchy_ids).unwrap_or_else(|| vec![*toplevel_id]));
                v["toplevel_dir_id"] = json!(toplevel_id);
            }
            Relation::Parent { toplevel_ids, toplevel_names } => {
                v["toplevel_dir_ids"] = json!(toplevel_ids);
                v["toplevel_dir_names"] = json!(toplevel_names);
            }
            Relation::Excluded => v["message"] = json!("Cannot add a folder that Polydex writes to"),
            Relation::New => {}
        }
        Ok(v)
    }

    pub fn check_directory(&self, path: &str) -> Result<Value> {
        check_thread();
        let rel = self.relation(path)?;
        self.relation_json(path, &rel)
    }

    fn require_dir(path: &str) -> Result<()> {
        if path.trim().is_empty() || !Path::new(path).is_dir() {
            return Err(BackendError::InvalidRequest("Path not found or not valid".into()));
        }
        Ok(())
    }

    /// Adds a library after the relation check. Non-`new` relations return
    /// the relation without adding.
    pub fn add_directory(&self, path: &str) -> Result<Value> {
        check_thread();
        Self::require_dir(path)?;
        let rel = self.relation(path)?;
        if rel != Relation::New {
            return self.relation_json(path, &rel);
        }
        let is_first = self.inner.db.toplevel_directories()?.is_empty();
        let id = self.inner.db.add_toplevel_directory(Path::new(path))?;
        self.inner.indexer.send(Job::AddLibrary(PathBuf::from(path)));
        if let Some(w) = self.inner.watcher.lock().unwrap().as_mut() {
            w.watch(Path::new(path));
        }
        Ok(json!({"relation": "new", "path": path, "toplevel_dir_id": id, "is_first_library": is_first}))
    }

    /// Replaces the libraries inside `path` with `path` (relation `parent`).
    pub fn add_directory_replacing_children(&self, path: &str) -> Result<Value> {
        check_thread();
        Self::require_dir(path)?;
        if let Relation::Parent { toplevel_ids, .. } = self.relation(path)? {
            for id in toplevel_ids {
                if let Some(d) = self.inner.db.directory(id)? {
                    self.inner.db.remove_toplevel(id)?;
                    if let Some(w) = self.inner.watcher.lock().unwrap().as_mut() {
                        w.unwatch(Path::new(&d.absolute_path));
                    }
                    self.emit(BackendEvent::DirectoryRemoved { path: d.absolute_path });
                }
            }
            rebuild_names(&self.inner.db, &self.inner.names);
        }
        self.add_directory(path)
    }

    pub fn remove_directory(&self, path: &str) -> Result<Value> {
        check_thread();
        let Some(d) = self.inner.db.directory_by_path(path)?.filter(|d| d.is_toplevel()) else {
            return Err(BackendError::NotImplemented(format!("{path} is not a library")));
        };
        self.inner.indexer.send(Job::Remove(PathBuf::from(&d.absolute_path)));
        if let Some(w) = self.inner.watcher.lock().unwrap().as_mut() {
            w.unwatch(Path::new(&d.absolute_path));
        }
        Ok(json!({"path": path}))
    }

    /// Port of `relocate_toplevel_directory`.
    pub fn relocate(&self, old_path: &str, new_path: &str) -> Result<Value> {
        check_thread();
        let Some(old) = self.inner.db.directory_by_path(old_path)?.filter(|d| d.is_toplevel()) else {
            return Ok(json!({"action": "none"}));
        };
        self.inner.db.remove_toplevel(old.id)?;
        rebuild_names(&self.inner.db, &self.inner.names);
        self.emit(BackendEvent::DirectoryRemoved { path: old.absolute_path });
        if new_path.is_empty() {
            return Ok(json!({"action": "removed", "old_path": old_path}));
        }
        match self.relation(new_path)? {
            Relation::Child { .. } => Ok(json!({"action": "child", "old_path": old_path, "new_path": new_path})),
            Relation::Parent { .. } => Ok(json!({"action": "parent", "old_path": old_path, "new_path": new_path})),
            Relation::Exists { toplevel_id } => {
                Ok(json!({"action": "toplevel", "old_path": old_path, "new_path": new_path, "toplevel_dir_id": toplevel_id}))
            }
            Relation::Excluded => Err(BackendError::InvalidRequest("Cannot add a folder that Polydex writes to".into())),
            Relation::New => {
                Self::require_dir(new_path)?;
                let id = self.inner.db.add_toplevel_directory(Path::new(new_path))?;
                self.inner.indexer.send(Job::AddLibrary(PathBuf::from(new_path)));
                Ok(json!({"action": "toplevel", "old_path": old_path, "new_path": new_path, "toplevel_dir_id": id}))
            }
        }
    }

    /// Rescans one folder (library or subfolder).
    pub fn refresh(&self, path: &str) -> Result<()> {
        check_thread();
        match self.inner.db.directory_by_path(path)? {
            Some(d) => self.inner.indexer.send(Job::Refresh(d.id)),
            None => self.inner.indexer.send(Job::FsEvents(vec![PathBuf::from(path)])),
        }
        Ok(())
    }

    pub fn refresh_id(&self, dir_id: i64) {
        self.inner.indexer.send(Job::Refresh(dir_id));
    }

    pub fn detect_changes(&self) {
        self.inner.indexer.send(Job::DetectChanges);
    }

    /// Clears the index (optionally keeping the libraries). A concurrent
    /// reset gets `Conflict` (HTTP 409).
    pub fn reset(&self, retain_directories: bool) -> Result<()> {
        check_thread();
        let Ok(_guard) = self.inner.reset_lock.try_lock() else {
            return Err(BackendError::Conflict("A reset is already in progress".into()));
        };
        self.inner.indexer.send(Job::Reset { retain_directories });
        self.inner.indexer.wait_idle(Duration::from_secs(600));
        Ok(())
    }

    // ---- assets ----

    /// API item for one asset (`AssetData` plus the fields the UI parses).
    pub fn asset_item(asset: &Asset, libraries: &HashMap<i64, String>) -> Value {
        json!({
            "asset_id": asset.id,
            "asset_name": asset.name,
            "type": asset.asset_type,
            "library_id": asset.toplevel_dir_id,
            "library_path": libraries.get(&asset.toplevel_dir_id).cloned().unwrap_or_default(),
            "directory_id": asset.directory_id,
            "directory_path": asset.directory_path,
            "added_to_tray": asset.tray_order.is_some(),
            "thumbnail_path": asset.thumbnail_path,
            "thumbnail_path_override": asset.thumbnail_path_override,
            "import_groups": asset.metadata.import_groups,
            "provider_source": asset.provider_source,
            "resolution": asset.metadata.resolution,
            "extensions": asset.metadata.extensions,
            "file_count": asset.metadata.file_count,
            "byte_size": asset.metadata.byte_size,
            "newest_mtime_ms": asset.metadata.newest_mtime_ms,
            "is_hidden": asset.hide_toplevel_auto || asset.hide_toplevel_user,
        })
    }

    fn items(&self, assets: &[Asset], source: Option<&str>) -> Result<Vec<Value>> {
        let libs = self.toplevel_paths()?;
        Ok(assets
            .iter()
            .map(|a| {
                let mut v = Self::asset_item(a, &libs);
                if let Some(s) = source {
                    v["source"] = json!(s);
                }
                v
            })
            .collect())
    }

    /// Typed page of assets for the UI (`POST /assets` logic).
    pub fn asset_page(&self, req: &AssetsRequest) -> Result<openpoly_index::AssetPage> {
        check_thread();
        openpoly_index::validate_paging(req.page_number, req.assets_per_page)?;
        let mut q = req.query(self.inner.settings.display_hidden_assets());
        let Some(text) = req.text() else {
            return Ok(self.inner.db.query_assets(&q)?);
        };
        let scope: HashSet<i64> = self.inner.db.asset_ids(&q)?.into_iter().collect();
        let hits = self.inner.names.load().name_scores(text, Some(&scope), SEARCH_LIMIT);
        if req.sort_option.is_some() {
            q.ids = Some(hits.iter().map(|h| h.id).collect());
            return Ok(self.inner.db.query_assets(&q)?);
        }
        // No sort option: rank by name score.
        let start = ((req.page_number - 1) * req.assets_per_page) as usize;
        if req.page_number > 1 && start >= hits.len() {
            return Err(BackendError::InvalidRequest("Page number is out of range".into()));
        }
        let ids: Vec<i64> = hits.iter().skip(start).take(req.assets_per_page as usize).map(|h| h.id).collect();
        let available_extensions = if q.list_extensions {
            let all: HashSet<i64> = hits.iter().map(|h| h.id).collect();
            let mut exts: Vec<String> = self
                .inner
                .db
                .assets_by_ids(&all.into_iter().collect::<Vec<_>>())?
                .into_iter()
                .flat_map(|a| a.metadata.extensions)
                .collect::<HashSet<_>>()
                .into_iter()
                .collect();
            exts.sort();
            Some(exts)
        } else {
            None
        };
        Ok(openpoly_index::AssetPage { assets: self.inner.db.assets_by_ids(&ids)?, total: hits.len() as u64, available_extensions })
    }

    /// `POST /assets`: a page of the folder, with the folder search box's
    /// name filter.
    pub fn assets(&self, req: &AssetsRequest) -> Result<Value> {
        let page = self.asset_page(req)?;
        let mut v = json!({
            "is_processing": self.inner.indexer.is_busy(),
            "number_of_assets": page.total,
            "assets": self.items(&page.assets, None)?,
        });
        if let Some(exts) = page.available_extensions {
            v["available_extensions"] = json!(exts);
        }
        if req.list_tilings.unwrap_or(false) {
            v["available_tilings"] = json!(self.available_tilings(req)?);
        }
        Ok(v)
    }

    /// `POST /assets/search` (`service.py` `search`). Online sources are
    /// always empty in OpenPoly.
    pub fn search(&self, req: &AssetsRequest, client_name: Option<&str>) -> Result<Value> {
        check_thread();
        openpoly_index::validate_paging(req.page_number, req.assets_per_page)?;
        let sources: HashSet<String> =
            req.sources.clone().unwrap_or_else(|| vec!["local".into()]).into_iter().map(|s| s.to_lowercase()).collect();
        let local = sources.contains("local");
        if req.image.is_some() && self.inner.semantic.status() != SemanticStatus::Ready {
            return Err(BackendError::SemanticUnavailable("Image search needs semantic search, which is not available (see Settings → About)".into()));
        }
        let include_hidden = self.inner.settings.display_hidden_assets();
        let query_vector = self.query_vector(req)?;
        let result = if req.text().is_some() || query_vector.is_some() {
            let text = req.text().unwrap_or_default();
            // _search_page
            let mut scope_q = req.query(include_hidden);
            scope_q.sort = SortOption::Name;
            let scope: HashSet<i64> = self.inner.db.asset_ids(&scope_q)?.into_iter().collect();
            let hits = self.inner.names.load().name_scores(text, Some(&scope), SEARCH_LIMIT);
            let local_total = hits.len();
            let names: Vec<(i64, f64, String)> =
                if local { hits.iter().map(|h| (h.id, h.score, h.tier.to_string())).collect() } else { Vec::new() };
            let params = self.fusion_params();
            let vectors: Vec<(i64, f64)> = match (&query_vector, local) {
                (Some(v), true) => self
                    .inner
                    .semantic
                    .search(v, SEARCH_LIMIT)
                    .into_iter()
                    .filter(|(id, _)| scope.contains(id))
                    .map(|(id, s)| (id, f64::from(s)))
                    .collect(),
                _ => Vec::new(),
            };
            let local_total = local_total.max(vectors.len());
            let candidates = fuse(&names, &vectors, &[], &[], &params);
            let start = ((req.page_number - 1) * req.assets_per_page) as usize;
            let page: Vec<&openpoly_search::Candidate> = candidates.iter().skip(start).take(req.assets_per_page as usize).collect();
            let ids: Vec<i64> = page
                .iter()
                .filter_map(|c| match c.id {
                    openpoly_search::CandidateId::Local(id) => Some(id),
                    _ => None,
                })
                .collect();
            let assets = self.inner.db.assets_by_ids(&ids)?;
            let mut items = self.items(&assets, Some("local"))?;
            for (item, c) in items.iter_mut().zip(page.iter()) {
                item["search_score"] = json!(c.score);
                item["search_tier"] = json!(c.tier);
                item["search_fused"] = json!(c.fused);
            }
            json!({
                "assets": items,
                "number_of_assets": candidates.len(),
                "counts": {"local": local_total, "online": 0},
            })
        } else {
            // _newest_page
            let mut q = req.query(include_hidden);
            q.sort = SortOption::RecentlyModified;
            q.reverse = false;
            let total_q = AssetQuery { page: 1, per_page: 1, ..q.clone() };
            let total = self.inner.db.query_assets(&total_q)?.total;
            let assets = if local {
                match self.inner.db.query_assets(&q) {
                    Ok(p) => p.assets,
                    Err(openpoly_index::IndexError::InvalidRequest(_)) => Vec::new(),
                    Err(e) => return Err(e.into()),
                }
            } else {
                Vec::new()
            };
            json!({
                "assets": self.items(&assets, Some("local"))?,
                "number_of_assets": if local { total } else { 0 },
                "counts": {"local": total, "online": 0},
            })
        };
        if SearchHistory::should_record(req.page_number, req.text(), client_name) {
            self.inner.history.record(req.text().unwrap_or_default());
        }
        Ok(result)
    }

    /// The image's vector for an image search, else the text's when the
    /// semantic provider is ready (a text failure falls back to names only).
    fn query_vector(&self, req: &AssetsRequest) -> Result<Option<Vec<f32>>> {
        let semantic = &self.inner.semantic;
        if let Some(image) = &req.image {
            let bytes = openpoly_search::decode_image_arg(image)
                .ok_or_else(|| BackendError::InvalidRequest("image is not valid base64".into()))?;
            return semantic.image_vector(&bytes).map(Some).map_err(|e| BackendError::SemanticUnavailable(e.to_string()));
        }
        if semantic.status() != SemanticStatus::Ready {
            return Ok(None);
        }
        Ok(req.text().and_then(|t| match semantic.text_vector(t) {
            Ok(v) => Some(v),
            Err(err) => {
                tracing::warn!("text vector failed: {err}");
                None
            }
        }))
    }

    /// "Find similar": the assets closest to `id` in the semantic index, best
    /// first. Empty while the SigLIP model is not loaded.
    pub fn similar(&self, id: i64, limit: usize) -> Result<Vec<Asset>> {
        check_thread();
        let mut out = Vec::new();
        for (aid, _) in self.inner.semantic.similar(id, limit) {
            if let Some(a) = self.inner.db.asset(aid)? {
                out.push(a);
            }
        }
        Ok(out)
    }
    pub fn semantic_detail(&self) -> Option<String> {
        self.inner.semantic.detail()
    }

    pub fn history(&self) -> Vec<openpoly_search::SearchEntry> {
        self.inner.history.entries()
    }

    pub fn asset(&self, id: i64) -> Result<Asset> {
        check_thread();
        self.inner.db.asset(id)?.ok_or_else(|| BackendError::NotFound(format!("asset {id} not found")))
    }

    pub fn asset_files(&self, asset: &Asset) -> Result<Vec<DataFile>> {
        check_thread();
        Ok(self.inner.db.files_for_asset(asset)?)
    }

    /// `POST /assets/details`.
    pub fn asset_details(&self, id: i64) -> Result<Value> {
        let asset = self.asset(id)?;
        let files = self.asset_files(&asset)?;
        let libs = self.toplevel_paths()?;
        let mut v = Self::asset_item(&asset, &libs);
        v["asset_directory_path"] = json!(asset.directory_path);
        v["toplevel_directory_path"] = v["library_path"].clone();
        v["sub_type"] = json!(asset.metadata.sub_type);
        v["file_extension"] = json!(asset.metadata.extensions.first());
        v["file_path"] = json!(files.first().map(|f| f.path().to_string_lossy().into_owned()));
        v["files"] = json!(files
            .iter()
            .map(|f| json!({
                "file_id": f.id,
                "file_name": f.file_name,
                "file_path": f.path().to_string_lossy(),
                "extension": f.extension,
                "type": f.file_type,
                "sub_type": f.sub_type,
                "resolution": f.resolution,
                "import_group": f.import_group,
                "byte_size": f.byte_size,
                "last_modified_time_in_ms": f.last_modified_time_in_ms,
            }))
            .collect::<Vec<_>>());
        Ok(v)
    }

    /// `POST /assets/count`.
    pub fn asset_counts(&self, paths: &[String]) -> Result<HashMap<String, u64>> {
        check_thread();
        Ok(self.inner.db.count_by_prefix(paths, self.inner.settings.display_hidden_assets())?)
    }

    /// Total byte size and asset count of a folder.
    pub fn directory_asset_size(&self, path: &str) -> Result<Value> {
        check_thread();
        let q = AssetQuery { folder: Some(path.to_string()), include_hidden: true, ..Default::default() };
        let ids = self.inner.db.asset_ids(&q)?;
        let assets = self.inner.db.assets_by_ids(&ids)?;
        let size: u64 = assets.iter().map(|a| a.metadata.byte_size).sum();
        Ok(json!({"byte_size": size, "asset_count": assets.len()}))
    }

    pub fn set_active_asset(&self, id: Option<i64>) {
        *self.inner.active_asset.lock().unwrap() = id;
        self.emit(BackendEvent::ActiveLocalAssetChanged { asset_id: id });
    }

    pub fn active_asset(&self) -> Option<i64> {
        *self.inner.active_asset.lock().unwrap()
    }

    // ---- tray and DCC ----

    /// Assets in the importer tray, in insertion order.
    pub fn tray_assets(&self) -> Result<Vec<Asset>> {
        check_thread();
        Ok(openpoly_dcc::tray::list(&self.inner.db)?)
    }

    /// `POST /assets/tray` items.
    pub fn tray(&self) -> Result<Vec<Value>> {
        let assets = self.tray_assets()?;
        self.items(&assets, Some("local"))
    }

    pub fn tray_add(&self, id: i64) -> Result<()> {
        check_thread();
        openpoly_dcc::tray::add(&self.inner.db, id)?;
        Ok(())
    }

    pub fn tray_remove(&self, id: i64) -> Result<()> {
        check_thread();
        openpoly_dcc::tray::remove(&self.inner.db, id)?;
        Ok(())
    }

    fn connected_metadata_list(&self) -> Vec<Value> {
        self.inner.sessions.connected_metadata().into_iter().map(|(_, v)| v).collect()
    }

    /// Disk scan + stored records + live sessions, per DCC.
    pub fn dcc_statuses(&self) -> Vec<DccStatus> {
        self.inner.dcc.statuses(&self.connected_metadata_list())
    }

    /// `GET /dcc_clients/status`.
    pub fn dcc_status(&self) -> Value {
        self.inner.dcc.status_json(&self.connected_metadata_list())
    }

    /// Remembers a connecting DCC version (`record_connection`).
    pub fn dcc_record_connection(&self, metadata: &Value) {
        self.inner.dcc.record_connection(metadata);
    }

    /// Installs a plugin package the user picked (`.zip` or `.mzp`).
    pub fn dcc_install(&self, kind: DccKind, version: &str, package: &Path) -> Result<Vec<PathBuf>> {
        check_thread();
        Ok(self.inner.dcc.install(kind, version, package)?)
    }

    /// The `import_asset` results payload (layout inferred).
    pub fn import_payload(&self, id: i64) -> Result<Value> {
        let asset = self.asset(id)?;
        let files = self.asset_files(&asset)?;
        Ok(json!({
            "asset_id": asset.id,
            "asset_name": asset.name,
            "type": asset.asset_type,
            "directory_path": asset.directory_path,
            "import_groups": asset.metadata.import_groups,
            "files": files.iter().map(|f| f.path().to_string_lossy().into_owned()).collect::<Vec<_>>(),
            "method": "default",
            "trigger": "polydex_send",
        }))
    }

    /// "Send to <DCC>": `import_asset` to every connected session of that
    /// DCC, and the asset joins the tray. With no session it only joins the
    /// tray (`Queued`); a full tray then fails with `TrayFull`.
    pub fn send_to_dcc(&self, id: i64, kind: DccKind) -> Result<SendOutcome> {
        check_thread();
        let payload = self.import_payload(id)?;
        let sessions = self.inner.sessions.find(|name| DccKind::from_client(name) == Some(kind));
        let tray = openpoly_dcc::tray::add(&self.inner.db, id);
        let msg = json!({"message_type": "import_asset", "results": payload});
        let sent = sessions.iter().filter(|s| self.inner.sessions.send_to(s, &msg)).count();
        if sent > 0 {
            if let Err(err) = tray {
                tracing::info!("sent asset {id} to {} but not added to the tray: {err}", kind.label());
            }
            return Ok(SendOutcome::Sent(sent));
        }
        tray?;
        Ok(SendOutcome::Queued)
    }

    // ---- plugin preferences ----

    fn session_client(&self, session_id: Option<&str>) -> Result<String> {
        session_id.and_then(|id| self.inner.sessions.client_name(id)).ok_or(BackendError::UnknownSession)
    }

    pub fn preferences_all(&self, session_id: Option<&str>) -> Result<Value> {
        let client = self.session_client(session_id)?;
        Ok(json!({"preferences": self.inner.prefs.get_all(&client)}))
    }

    pub fn preference_get(&self, session_id: Option<&str>, key: &str) -> Result<Value> {
        let client = self.session_client(session_id)?;
        let value = self.inner.prefs.get(&client, key);
        Ok(json!({"key": key, "is_set": value.is_some(), "value": value}))
    }

    pub fn preference_set(&self, session_id: Option<&str>, key: &str, value: Option<&str>) -> Result<Value> {
        let client = self.session_client(session_id)?;
        match value {
            Some(v) => self.inner.prefs.set(&client, key, v)?,
            None => {
                if !openpoly_core::preferences::is_valid_key(key) {
                    return Err(BackendError::InvalidPreference("invalid key".into()));
                }
                self.inner.prefs.remove(&client, key)?
            }
        }
        Ok(json!({"key": key, "is_set": value.is_some(), "value": value}))
    }

    // ---- file operations (each queues a rescan of what it touched) ----

    fn rescan(&self, paths: Vec<PathBuf>) {
        if !paths.is_empty() {
            self.inner.indexer.send(Job::FsEvents(paths));
        }
    }

    fn parent_of(p: &Path) -> PathBuf {
        p.parent().map(Path::to_path_buf).unwrap_or_else(|| p.to_path_buf())
    }

    pub fn reveal(&self, path: &Path) -> Result<()> {
        Ok(openpoly_fileops::reveal(path)?)
    }

    pub fn open_path(&self, path: &Path) -> Result<()> {
        Ok(openpoly_fileops::open(path)?)
    }

    pub fn rename_path(&self, path: &Path, new_name: &str) -> Result<PathBuf> {
        check_thread();
        let out = openpoly_fileops::rename(path, new_name)?;
        self.rescan(vec![Self::parent_of(path)]);
        Ok(out)
    }

    pub fn delete_path(&self, path: &Path) -> Result<()> {
        check_thread();
        openpoly_fileops::delete(path)?;
        self.rescan(vec![Self::parent_of(path)]);
        Ok(())
    }

    /// Pastes the clipboard into `dest`; returns the created paths and the
    /// error messages of failed items.
    pub fn paste(&self, clipboard: &FileClipboard, dest: &Path) -> (Vec<PathBuf>, Vec<String>) {
        check_thread();
        let mut ok = Vec::new();
        let mut errors = Vec::new();
        for r in clipboard.paste(dest) {
            match r {
                Ok(p) => ok.push(p),
                Err(e) => {
                    tracing::warn!("paste failed: {e}");
                    errors.push(e.to_string());
                }
            }
        }
        let mut touched = vec![dest.to_path_buf()];
        if clipboard.mode == openpoly_fileops::ClipboardMode::Cut {
            touched.extend(clipboard.paths.iter().map(|p| Self::parent_of(p)));
        }
        self.rescan(touched);
        (ok, errors)
    }

    /// Cheap usage figures (`system_usage.py` without psutil).
    pub fn system_usage(&self) -> Value {
        json!({
            "cpu_count": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
            "pid": std::process::id(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backend() -> (tempfile::TempDir, Backend) {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_root(&dir.path().join("data"));
        std::fs::create_dir_all(&paths.data).unwrap();
        std::fs::write(paths.settings_ini(), "[standalone]\nuse_filewatcher = False\nauto_add_known_libraries = False\n").unwrap();
        (dir, Backend::new(paths).unwrap())
    }

    #[test]
    fn add_search_and_history() {
        let (dir, b) = backend();
        let lib = dir.path().join("lib");
        std::fs::create_dir_all(lib.join("Wood")).unwrap();
        for f in ["Wood_COL_4K.jpg", "Wood_NRM_4K.jpg"] {
            std::fs::write(lib.join("Wood").join(f), "x").unwrap();
        }
        std::fs::write(lib.join("Old Wood.png"), "x").unwrap();
        std::fs::write(lib.join("brick.png"), "x").unwrap();
        let lib_s = lib.display().to_string();
        let v = b.add_directory(&lib_s).unwrap();
        assert_eq!(v["relation"], "new");
        assert_eq!(v["is_first_library"], true);
        assert!(b.wait_idle(Duration::from_secs(30)));
        assert_eq!(b.add_directory(&lib_s).unwrap()["relation"], "exists");
        assert_eq!(b.check_directory(&lib.join("Wood").display().to_string()).unwrap()["relation"], "child");
        assert_eq!(b.directories().unwrap()[0]["asset_count"], 3);

        let req = AssetsRequest { search_query: Some("wood".into()), ..Default::default() };
        let r = b.search(&req, Some(STANDALONE_CLIENT)).unwrap();
        assert_eq!(r["number_of_assets"], 2);
        assert_eq!(r["assets"][0]["asset_name"], "Wood");
        assert_eq!(r["assets"][0]["source"], "local");
        assert_eq!(r["counts"]["online"], 0);
        assert_eq!(b.history()[0].query, "wood");
        b.search(&AssetsRequest { search_query: Some("brick".into()), ..Default::default() }, Some("blender")).unwrap();
        assert_eq!(b.history().len(), 1);

        let newest = b.search(&AssetsRequest::default(), None).unwrap();
        assert_eq!(newest["number_of_assets"], 3);
        let folder = b.assets(&AssetsRequest { search_query: Some("woo".into()), ..Default::default() }).unwrap();
        assert_eq!(folder["number_of_assets"], 2);
        let id = folder["assets"][0]["asset_id"].as_i64().unwrap();
        let details = b.asset_details(id).unwrap();
        assert!(details["files"].as_array().unwrap().len() >= 1);
        let img = AssetsRequest { image: Some("AAAA".into()), ..Default::default() };
        assert!(matches!(b.search(&img, None), Err(BackendError::SemanticUnavailable(_))));
        b.reset(true).unwrap();
        b.detect_changes();
        assert!(b.wait_idle(Duration::from_secs(30)));
        assert_eq!(b.db().asset_count().unwrap(), 3);
    }
}
