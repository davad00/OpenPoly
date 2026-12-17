//! The `indexer` thread: discovery, classification, grouping and a diff
//! against the stored rows, one transaction per directory.

use crate::classify::{FileClass, classify_name};
use crate::db::{DIR_COLS, DatabaseApi, Result, clean_path, dir_from_row};
use crate::group::{group, promote_previews, provider_for};
use openpoly_core::{AssetMetadata, AssetType, BackendEvent, DataFile, DirState, Directory};
use rusqlite::{Transaction, params};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    AddLibrary(PathBuf),
    Refresh(i64),
    DetectChanges,
    Reset { retain_directories: bool },
    Remove(PathBuf),
    FsEvents(Vec<PathBuf>),
}

#[derive(Clone)]
pub struct Callbacks {
    pub event: Arc<dyn Fn(BackendEvent) + Send + Sync>,
    /// Called after jobs that changed rows (the backend rebuilds its name index).
    pub committed: Arc<dyn Fn() + Send + Sync>,
}

impl Callbacks {
    pub fn noop() -> Self {
        Self { event: Arc::new(|_| {}), committed: Arc::new(|| {}) }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ScanStats {
    pub directories: u64,
    pub files: u64,
    pub changed_directories: u64,
}

pub const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

/// Folder names whose assets are hidden unless `display_hidden_assets` is on.
pub fn is_hidden_name(name: &str) -> bool {
    name.starts_with('.') || name.eq_ignore_ascii_case("__MACOSX") || name.eq_ignore_ascii_case("$RECYCLE.BIN")
}

fn is_hidden_dir(path: &Path, toplevel: &Path) -> bool {
    path.strip_prefix(toplevel)
        .map(|rel| rel.components().any(|c| is_hidden_name(&c.as_os_str().to_string_lossy())))
        .unwrap_or(false)
}

fn ms(t: std::io::Result<std::time::SystemTime>) -> i64 {
    t.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Handle to the indexer thread.
#[derive(Clone)]
pub struct IndexerHandle {
    tx: crossbeam_channel::Sender<Job>,
    pending: Arc<AtomicUsize>,
}

impl IndexerHandle {
    pub fn send(&self, job: Job) {
        self.pending.fetch_add(1, Ordering::SeqCst);
        if self.tx.send(job).is_err() {
            self.pending.fetch_sub(1, Ordering::SeqCst);
            tracing::error!("indexer thread is gone; job dropped");
        }
    }

    pub fn is_busy(&self) -> bool {
        self.pending.load(Ordering::SeqCst) > 0
    }

    /// Blocks until no job is queued or running, or `timeout` passes.
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let end = Instant::now() + timeout;
        while self.is_busy() {
            if Instant::now() > end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }
}

pub struct Indexer {
    pub db: Arc<DatabaseApi>,
    /// Lower-cased folders never indexed (app data and cache).
    excluded: Vec<String>,
    cb: Callbacks,
    /// Mirrors the `use_tiling_detection` setting.
    detect_tiling: Arc<AtomicBool>,
}

impl Indexer {
    pub fn new(db: Arc<DatabaseApi>, excluded: &[PathBuf], cb: Callbacks) -> Self {
        let excluded = excluded.iter().map(|p| clean_path(&p.to_string_lossy()).to_lowercase()).collect();
        Self { db, excluded, cb, detect_tiling: Arc::new(AtomicBool::new(false)) }
    }

    /// Shares the tiling-detection switch (materials and textures get a
    /// `tiling` flag in their metadata while it is on).
    pub fn with_tiling_flag(mut self, flag: Arc<AtomicBool>) -> Self {
        self.detect_tiling = flag;
        self
    }

    /// Starts the `indexer` thread.
    pub fn spawn(self) -> IndexerHandle {
        let (tx, rx) = crossbeam_channel::unbounded::<Job>();
        let pending = Arc::new(AtomicUsize::new(0));
        let p = pending.clone();
        std::thread::Builder::new()
            .name("indexer".into())
            .spawn(move || {
                for job in rx {
                    if let Err(err) = self.run(job.clone()) {
                        tracing::error!("indexer job {job:?} failed: {err}");
                    }
                    p.fetch_sub(1, Ordering::SeqCst);
                }
            })
            .expect("spawn indexer thread");
        IndexerHandle { tx, pending }
    }

    fn emit(&self, e: BackendEvent) {
        (self.cb.event)(e);
    }

    pub fn run(&self, job: Job) -> Result<()> {
        self.emit(BackendEvent::EngineStatusChanged { busy: true });
        let result = self.run_inner(job);
        (self.cb.committed)();
        self.emit(BackendEvent::EngineStatusChanged { busy: false });
        result
    }

    fn run_inner(&self, job: Job) -> Result<()> {
        match job {
            Job::AddLibrary(path) => {
                let id = self.db.add_toplevel_directory(&path)?;
                let dir = self.db.directory(id)?.expect("just added");
                self.emit(BackendEvent::DirectoryAdded { dir_id: id, path: dir.absolute_path.clone() });
                self.scan(&dir)?;
            }
            Job::Refresh(id) => {
                if let Some(dir) = self.db.directory(id)? {
                    self.scan(&dir)?;
                }
            }
            Job::DetectChanges => {
                for dir in self.db.toplevel_directories()? {
                    self.scan(&dir)?;
                }
            }
            Job::Reset { retain_directories } => {
                self.db.reset(retain_directories)?;
                if retain_directories {
                    for dir in self.db.toplevel_directories()? {
                        self.scan(&dir)?;
                    }
                }
            }
            Job::Remove(path) => {
                if let Some(dir) = self.db.directory_by_path(&path.to_string_lossy())?.filter(|d| d.is_toplevel()) {
                    self.db.remove_toplevel(dir.id)?;
                    self.emit(BackendEvent::DirectoryRemoved { path: dir.absolute_path });
                }
            }
            Job::FsEvents(paths) => {
                let mut targets: Vec<Directory> = Vec::new();
                for p in paths {
                    let mut cur: Option<&Path> = Some(p.as_path());
                    while let Some(c) = cur {
                        if let Some(mut d) = self.db.directory_by_path(&c.to_string_lossy())? {
                            // A change in a preview folder updates the
                            // thumbnails of the models beside it.
                            if openpoly_thumbs::select::PREVIEW_FOLDERS.contains(&d.name.to_lowercase().as_str())
                                && let Some(parent) = c.parent()
                                && let Some(pd) = self.db.directory_by_path(&parent.to_string_lossy())?
                            {
                                d = pd;
                            }
                            if !targets.iter().any(|t| t.id == d.id) {
                                targets.push(d);
                            }
                            break;
                        }
                        cur = c.parent();
                    }
                }
                // Drop targets inside another target; the outer scan covers them.
                let lower: Vec<String> = targets.iter().map(|t| t.absolute_path.to_lowercase()).collect();
                for (i, t) in targets.iter().enumerate() {
                    let inner = lower.iter().enumerate().any(|(j, o)| j != i && crate::relation::is_within(&lower[i], o) && lower[i] != *o);
                    if !inner {
                        self.scan(t)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn is_excluded(&self, path: &Path) -> bool {
        let p = path.to_string_lossy().to_lowercase();
        self.excluded.iter().any(|e| crate::relation::is_within(&p, e))
    }

    /// Rescans `dir` and everything below it.
    pub fn scan(&self, dir: &Directory) -> Result<ScanStats> {
        let root = PathBuf::from(&dir.absolute_path);
        let top_id = dir.toplevel_dir_id;
        let top_path = PathBuf::from(&dir.toplevel_dir_path);
        if !root.is_dir() {
            if dir.is_toplevel() {
                self.db.set_dir_state(dir.id, DirState::Error)?;
                self.emit(BackendEvent::DirectoryError {
                    dir_id: dir.id,
                    path: dir.absolute_path.clone(),
                    message: "Folder not found".into(),
                });
            } else {
                let p = dir.absolute_path.clone();
                self.db.write(|c| {
                    let tx = c.transaction()?;
                    delete_subtree(&tx, &p)?;
                    tx.commit()
                })?;
                self.emit(BackendEvent::DirectoryChanged { dir_id: top_id });
            }
            return Ok(ScanStats::default());
        }
        if dir.is_toplevel() {
            self.db.set_dir_state(dir.id, DirState::Scanning)?;
            self.emit(BackendEvent::DirectoryChanged { dir_id: top_id });
        }

        // Discovery.
        let mut found: Vec<PathBuf> = Vec::new();
        let walker = walkdir::WalkDir::new(&root).follow_links(false).into_iter().filter_entry(|e| e.file_type().is_dir() && !self.is_excluded(e.path()));
        for entry in walker {
            match entry {
                Ok(e) => found.push(e.into_path()),
                Err(err) => tracing::warn!("skipping unreadable entry: {err}"),
            }
        }
        let rows = self.sync_directories(dir, &found)?;

        // Processing.
        let mut stats = ScanStats { directories: rows.len() as u64, ..Default::default() };
        let total = rows.len() as u64;
        let mut last = Instant::now();
        // Network volumes: pause between folders so browsing stays responsive.
        let slow = crate::volume::is_slow_volume(&root);
        for (i, (d, path)) in rows.iter().enumerate() {
            if slow && i > 0 {
                std::thread::sleep(crate::volume::SLOW_VOLUME_PAUSE);
            }
            let hidden = is_hidden_dir(path, &top_path);
            match self.process_directory(d, path, hidden) {
                Ok((files, changed)) => {
                    stats.files += files;
                    stats.changed_directories += u64::from(changed);
                }
                Err(err) => tracing::warn!("failed to index {}: {err}", path.display()),
            }
            if last.elapsed() >= PROGRESS_INTERVAL {
                last = Instant::now();
                self.emit(BackendEvent::DirectoryProgressUpdated { dir_id: top_id, done: i as u64 + 1, total });
                (self.cb.committed)();
            }
        }
        self.emit(BackendEvent::DirectoryProgressUpdated { dir_id: top_id, done: total, total });
        if dir.is_toplevel() {
            self.db.set_dir_state(dir.id, DirState::Ready)?;
        }
        self.emit(BackendEvent::DirectoryChanged { dir_id: top_id });
        Ok(stats)
    }

    /// Upserts `directories` rows for the discovered folders and deletes rows
    /// (with their assets and files) for folders that are gone.
    fn sync_directories(&self, dir: &Directory, found: &[PathBuf]) -> Result<Vec<(Directory, PathBuf)>> {
        let root_path = dir.absolute_path.clone();
        self.db.write(|c| {
            let tx = c.transaction()?;
            let mut existing: HashMap<String, Directory> = HashMap::new();
            {
                let mut st = tx.prepare(&format!(
                    "SELECT {DIR_COLS} FROM directories WHERE absolute_path = ?1 COLLATE NOCASE OR absolute_path LIKE ?2 ESCAPE '!'"
                ))?;
                let like = subtree_like(&root_path);
                for d in st.query_map(params![root_path, like], dir_from_row)? {
                    let d = d?;
                    existing.insert(d.absolute_path.to_lowercase(), d);
                }
            }
            let mut out: Vec<(Directory, PathBuf)> = Vec::new();
            let mut by_path: HashMap<String, Directory> = HashMap::new();
            let mut keep: HashSet<String> = HashSet::new();
            for p in found {
                let ps = clean_path(&p.to_string_lossy());
                let key = ps.to_lowercase();
                keep.insert(key.clone());
                let row = if let Some(d) = existing.get(&key) {
                    d.clone()
                } else {
                    let parent_key = p.parent().map(|pp| clean_path(&pp.to_string_lossy()).to_lowercase());
                    let Some(parent) = parent_key.and_then(|k| by_path.get(&k).or_else(|| existing.get(&k)).cloned()) else {
                        continue;
                    };
                    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let mut names = parent.hierarchy_names.clone();
                    names.push(name.clone());
                    tx.execute(
                        "INSERT INTO directories(name, display_name, parent_id, hierarchy_ids, hierarchy_names, toplevel_dir_id, toplevel_dir_path, absolute_path, state, process_start_ms, process_end_ms, priority)
                         VALUES (?1, ?1, ?2, '[]', ?3, ?4, ?5, ?6, ?7, 0, 0, 0)",
                        params![name, parent.id, serde_json::to_string(&names).unwrap(), parent.toplevel_dir_id, parent.toplevel_dir_path, ps, DirState::Ready.to_i64()],
                    )?;
                    let id = tx.last_insert_rowid();
                    let mut ids = parent.hierarchy_ids.clone();
                    ids.push(id);
                    tx.execute("UPDATE directories SET hierarchy_ids = ?1 WHERE id = ?2", params![serde_json::to_string(&ids).unwrap(), id])?;
                    Directory {
                        id,
                        name: name.clone(),
                        display_name: name,
                        parent_id: Some(parent.id),
                        hierarchy_ids: ids,
                        hierarchy_names: names,
                        toplevel_dir_id: parent.toplevel_dir_id,
                        toplevel_dir_path: parent.toplevel_dir_path.clone(),
                        absolute_path: ps.clone(),
                        state: DirState::Ready,
                        process_start_ms: 0,
                        process_end_ms: 0,
                        priority: 0,
                    }
                };
                by_path.insert(key, row.clone());
                out.push((row, p.clone()));
            }
            for (key, d) in &existing {
                if !keep.contains(key) {
                    tx.execute("DELETE FROM assets WHERE directory_id = ?1", [d.id])?;
                    tx.execute("DELETE FROM data_files WHERE directory_id = ?1", [d.id])?;
                    tx.execute("DELETE FROM directories WHERE id = ?1 AND id != toplevel_dir_id", [d.id])?;
                }
            }
            tx.commit()?;
            Ok(out)
        })
    }

    /// Smart preview detection for an otherwise unchanged folder: true when a
    /// model without its own preview would now get a different image from
    /// the preview folders beside it (an image was added, renamed or removed
    /// there), so the folder's assets are rewritten without a reset.
    fn folder_previews_stale(&self, d: &Directory, path: &Path) -> Result<bool> {
        let models: Vec<(String, String)> = self.db.read(|c| {
            let mut st = c.prepare("SELECT name, COALESCE(thumbnail_path, '') FROM assets WHERE directory_id = ?1 AND type = ?2")?;
            st.query_map(params![d.id, AssetType::Model.to_i64()], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()
        })?;
        if models.is_empty() {
            return Ok(false);
        }
        let images = openpoly_thumbs::select::preview_folder_images(path);
        let dir_key = path.to_string_lossy().to_lowercase();
        let parent_key = |p: &Path| p.parent().map(|q| q.to_string_lossy().to_lowercase());
        for (name, thumb) in &models {
            let t = Path::new(thumb);
            let in_own_folder = !thumb.is_empty() && parent_key(t).as_deref() == Some(dir_key.as_str());
            let own_preview = in_own_folder
                && !openpoly_thumbs::is_renderable_model(t)
                && t.file_name().is_some_and(|n| classify_name(&n.to_string_lossy()).file_type != openpoly_core::FileType::MapType);
            if own_preview {
                continue;
            }
            let in_preview_folder = t.parent().and_then(parent_key).as_deref() == Some(dir_key.as_str());
            let picked = openpoly_thumbs::pick_preview_in(name, &images, models.len() == 1);
            let same = picked.as_ref().is_some_and(|p| p.to_string_lossy().eq_ignore_ascii_case(thumb));
            if !same && (picked.is_some() || in_preview_folder) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Diffs one folder's files against the stored rows and rewrites its
    /// assets when anything changed. Returns (file count, changed).
    fn process_directory(&self, d: &Directory, path: &Path, hidden: bool) -> Result<(u64, bool)> {
        struct Listed {
            name: String,
            mtime: i64,
            ctime: i64,
            size: u64,
        }
        let mut listed: Vec<Listed> = Vec::new();
        match std::fs::read_dir(path) {
            Ok(rd) => {
                for e in rd {
                    let Ok(e) = e else { continue };
                    let Ok(meta) = e.metadata() else { continue };
                    if !meta.is_file() {
                        continue;
                    }
                    let name = e.file_name();
                    let name_s = name.to_string_lossy().into_owned();
                    if name.to_str().is_none() {
                        tracing::warn!("non-UTF-8 file name stored lossily: {name_s}");
                    }
                    listed.push(Listed { name: name_s, mtime: ms(meta.modified()), ctime: ms(meta.created()), size: meta.len() });
                }
            }
            Err(err) => {
                tracing::warn!("cannot list {}: {err}", path.display());
                return Ok((0, false));
            }
        }
        listed.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        let n_files = listed.len() as u64;

        let (old_files, old_assets, old_hidden, tiling_missing) = self.db.read(|c| {
            let mut st = c.prepare("SELECT id, file_name, last_modified_time_in_ms, byte_size FROM data_files WHERE directory_id = ?1")?;
            let files: HashMap<String, (i64, i64, u64)> = st
                .query_map([d.id], |r| Ok((r.get::<_, String>(1)?, (r.get(0)?, r.get(2)?, r.get::<_, i64>(3)? as u64))))?
                .collect::<rusqlite::Result<_>>()?;
            let mut st = c.prepare("SELECT id, name, type, COALESCE(hide_toplevel_auto, 0), metadata FROM assets WHERE directory_id = ?1")?;
            let rows: Vec<(i64, String, i64, i64, Option<String>)> =
                st.query_map([d.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?.collect::<rusqlite::Result<_>>()?;
            let old_hidden = rows.first().map(|r| r.3 != 0);
            let tiling_missing = rows.iter().any(|r| {
                AssetType::from_i64(r.2).is_some_and(tiling_candidate)
                    && r.4.as_deref().and_then(|m| serde_json::from_str::<AssetMetadata>(m).ok()).is_none_or(|m| m.tiling.is_none())
            });
            Ok((files, rows.into_iter().map(|r| (r.0, r.1, r.2)).collect::<Vec<_>>(), old_hidden, tiling_missing))
        })?;
        let detect_tiling = self.detect_tiling.load(Ordering::Relaxed);

        let unchanged = listed.len() == old_files.len()
            && listed.iter().all(|l| old_files.get(&l.name).is_some_and(|(_, m, s)| *m == l.mtime && *s == l.size))
            && (listed.is_empty() || !old_assets.is_empty())
            && old_hidden.is_none_or(|h| h == hidden)
            && !(detect_tiling && tiling_missing);
        if unchanged && !self.folder_previews_stale(d, path)? {
            return Ok((n_files, false));
        }

        let mut classes: Vec<FileClass> = listed.iter().map(|l| classify_name(&l.name)).collect();
        promote_previews(&mut classes);
        let groups = group(&classes);
        let dir_path = d.absolute_path.clone();
        let provider_base = format!("{}{}", dir_path, std::path::MAIN_SEPARATOR);
        // Tiling detection decodes images, so it runs before the write lock.
        let tilings: Vec<Option<bool>> = groups
            .iter()
            .map(|g| {
                if !detect_tiling || !tiling_candidate(g.asset_type) {
                    return None;
                }
                // No analysable image (previews only): recorded as not tiling.
                let Some(src) = tiling_source(&classes, &g.members) else { return Some(false) };
                match openpoly_thumbs::detect_tiling_file(&path.join(&listed[src].name)) {
                    Ok(r) => Some(r.is_tiling()),
                    Err(err) => {
                        tracing::debug!("tiling detection failed for {}: {err}", listed[src].name);
                        Some(false)
                    }
                }
            })
            .collect();
        // Smart preview detection: renders in a preview folder next to models.
        let needs_preview =
            groups.iter().any(|g| g.asset_type == AssetType::Model && !g.members.iter().any(|&i| classes[i].is_preview));
        let preview_images = if needs_preview { openpoly_thumbs::select::preview_folder_images(path) } else { Vec::new() };
        let model_count = groups.iter().filter(|g| g.asset_type == AssetType::Model).count();

        self.db.write(|c| {
            let tx = c.transaction()?;
            // Files: keep ids of unchanged files, update changed, insert new, delete gone.
            let mut files: Vec<DataFile> = Vec::with_capacity(listed.len());
            for (l, fc) in listed.iter().zip(&classes) {
                let mut df = DataFile {
                    id: 0,
                    file_name: l.name.clone(),
                    toplevel_dir_id: d.toplevel_dir_id,
                    directory_id: d.id,
                    absolute_directory: dir_path.clone(),
                    sub_file_path: l.name.clone(),
                    extension: fc.ext,
                    file_type: fc.file_type,
                    sub_type: fc.sub_type,
                    created_time_in_ms: l.ctime,
                    last_modified_time_in_ms: l.mtime,
                    import_group: fc.import_group.clone(),
                    resolution: fc.resolution.clone().unwrap_or_default(),
                    has_asset_reference: true,
                    byte_size: l.size,
                };
                df.id = upsert_file(&tx, old_files.get(&l.name).map(|o| o.0), &df)?;
                files.push(df);
            }
            let listed_names: HashSet<&str> = listed.iter().map(|l| l.name.as_str()).collect();
            for (name, (id, _, _)) in &old_files {
                if !listed_names.contains(name.as_str()) {
                    tx.execute("DELETE FROM data_files WHERE id = ?1", [id])?;
                }
            }
            // Assets: reuse ids by (name, type) so tray entries survive rescans.
            let mut unused: Vec<(i64, String, i64)> = old_assets.clone();
            for (g, tiling) in groups.iter().zip(&tilings) {
                let members: Vec<DataFile> = g.members.iter().map(|&i| files[i].clone()).collect();
                let own_preview = members.iter().any(|f| f.file_type == openpoly_core::FileType::Preview);
                let folder_preview = (g.asset_type == AssetType::Model && !own_preview)
                    .then(|| openpoly_thumbs::pick_preview_in(&g.name, &preview_images, model_count == 1))
                    .flatten();
                let thumb = folder_preview
                    .or_else(|| openpoly_thumbs::pick_thumbnail(&g.name, &members))
                    // No preview image: the thumbnailer renders the model file.
                    .or_else(|| {
                        matches!(g.asset_type, AssetType::Model | AssetType::Project)
                            .then(|| members.iter().map(DataFile::path).find(|p| openpoly_thumbs::is_renderable_model(p)))
                            .flatten()
                    })
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let mut exts: Vec<String> = Vec::new();
                let mut groups_list: Vec<String> = Vec::new();
                for &i in &g.members {
                    if !classes[i].ext_str.is_empty() && !exts.contains(&classes[i].ext_str) {
                        exts.push(classes[i].ext_str.clone());
                    }
                    if !groups_list.contains(&classes[i].import_group) {
                        groups_list.push(classes[i].import_group.clone());
                    }
                }
                let mut resolutions: Vec<&str> = members.iter().map(|f| f.resolution.as_str()).filter(|r| !r.is_empty()).collect();
                resolutions.sort_by_key(|r| openpoly_core::naming::resolution_rank(Some(r)));
                let sub_type = if g.asset_type == AssetType::Image || members.len() == 1 {
                    members.first().filter(|f| f.sub_type != openpoly_core::SubType::None).map(|f| f.sub_type.name().to_string())
                } else {
                    None
                };
                let meta = AssetMetadata {
                    sub_type,
                    resolution: resolutions.last().map(|r| r.to_string()),
                    extensions: exts,
                    import_groups: groups_list,
                    newest_mtime_ms: members.iter().map(|f| f.last_modified_time_in_ms).max().unwrap_or(0),
                    file_count: members.len() as u32,
                    byte_size: members.iter().map(|f| f.byte_size).sum(),
                    tiling: *tiling,
                };
                let file_ids: Vec<i64> = members.iter().map(|f| f.id).collect();
                let member_names: Vec<&str> = g.members.iter().map(|&i| listed[i].name.as_str()).collect();
                let provider = provider_for(&format!("{provider_base}{}", g.name), &member_names);
                let reuse = unused.iter().position(|(_, n, t)| *n == g.name && *t == g.asset_type.to_i64()).map(|i| unused.remove(i).0);
                let values = params![
                    g.name,
                    g.asset_type.to_i64(),
                    thumb,
                    d.toplevel_dir_id,
                    d.id,
                    dir_path,
                    serde_json::to_string(&file_ids).unwrap(),
                    i64::from(hidden),
                    provider,
                    serde_json::to_string(&meta).unwrap(),
                ];
                match reuse {
                    Some(id) => {
                        tx.execute(
                            "UPDATE assets SET name=?1, type=?2, thumbnail_path=?3, toplevel_dir_id=?4, directory_id=?5, directory_path=?6, data_files=?7, hide_toplevel_auto=?8, provider_source=?9, metadata=?10 WHERE id=?11",
                            rusqlite::params_from_iter(values.iter().copied().chain(std::iter::once(&id as &dyn rusqlite::ToSql))),
                        )?;
                    }
                    None => {
                        tx.execute(
                            "INSERT INTO assets(name, type, thumbnail_path, thumbnail_path_override, toplevel_dir_id, directory_id, directory_path, sub_assets, data_files, hide_toplevel_auto, hide_toplevel_user, provider_source, is_parent, metadata, needs_link)
                             VALUES (?1, ?2, ?3, '', ?4, ?5, ?6, '[]', ?7, ?8, 0, ?9, 0, ?10, 0)",
                            values,
                        )?;
                    }
                }
            }
            for (id, _, _) in unused {
                tx.execute("DELETE FROM assets WHERE id = ?1", [id])?;
            }
            tx.commit()
        })?;
        Ok((n_files, true))
    }
}

/// Asset types that get a tiling flag.
fn tiling_candidate(t: AssetType) -> bool {
    // Models are judged on their own colour map when the folder has one.
    matches!(t, AssetType::Material | AssetType::Image | AssetType::Model)
}

/// The member image tiling is judged on: the lowest-resolution colour map,
/// else the first non-preview image.
fn tiling_source(classes: &[FileClass], members: &[usize]) -> Option<usize> {
    let images = || members.iter().copied().filter(|&i| classes[i].ext.is_image() && !classes[i].is_preview);
    images()
        .filter(|&i| matches!(classes[i].sub_type, openpoly_core::SubType::Col | openpoly_core::SubType::Diff))
        .min_by_key(|&i| openpoly_core::naming::resolution_rank(classes[i].resolution.as_deref()))
        .or_else(|| images().next())
}

fn upsert_file(tx: &Transaction, existing: Option<i64>, f: &DataFile) -> rusqlite::Result<i64> {
    let values = params![
        f.file_name,
        f.toplevel_dir_id,
        f.directory_id,
        f.absolute_directory,
        f.sub_file_path,
        f.extension.to_i64(),
        f.file_type.to_i64(),
        f.sub_type.to_i64(),
        f.created_time_in_ms,
        f.last_modified_time_in_ms,
        f.import_group,
        f.resolution,
        i64::from(f.has_asset_reference),
        f.byte_size as i64,
    ];
    match existing {
        Some(id) => {
            tx.execute(
                "UPDATE data_files SET file_name=?1, toplevel_dir_id=?2, directory_id=?3, absolute_directory=?4, sub_file_path=?5, extension=?6, type=?7, sub_type=?8, created_time_in_ms=?9, last_modified_time_in_ms=?10, import_group=?11, resolution=?12, has_asset_reference=?13, byte_size=?14 WHERE id=?15",
                rusqlite::params_from_iter(values.iter().copied().chain(std::iter::once(&id as &dyn rusqlite::ToSql))),
            )?;
            Ok(id)
        }
        None => {
            tx.execute(
                "INSERT INTO data_files(file_name, toplevel_dir_id, directory_id, absolute_directory, sub_file_path, extension, type, sub_type, created_time_in_ms, last_modified_time_in_ms, import_group, resolution, has_asset_reference, byte_size)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                values,
            )?;
            Ok(tx.last_insert_rowid())
        }
    }
}

/// `LIKE ... ESCAPE '!'` pattern for the folders below `path`, with the
/// platform's path separator.
fn subtree_like(path: &str) -> String {
    let base = path.trim_end_matches(['\\', '/']).replace('!', "!!").replace('%', "!%").replace('_', "!_");
    format!("{base}{}%", std::path::MAIN_SEPARATOR)
}

/// Deletes the rows of `path` and everything below it.
fn delete_subtree(tx: &Transaction, path: &str) -> rusqlite::Result<()> {
    let like = subtree_like(path);
    let sel = "SELECT id FROM directories WHERE (absolute_path = ?1 COLLATE NOCASE OR absolute_path LIKE ?2 ESCAPE '!') AND id != toplevel_dir_id";
    tx.execute(&format!("DELETE FROM assets WHERE directory_id IN ({sel})"), params![path, like])?;
    tx.execute(&format!("DELETE FROM data_files WHERE directory_id IN ({sel})"), params![path, like])?;
    tx.execute(&format!("DELETE FROM directories WHERE id IN ({sel})"), params![path, like])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::AssetQuery;
    use std::sync::Mutex;

    fn setup() -> (tempfile::TempDir, Arc<DatabaseApi>, Indexer, Arc<Mutex<Vec<BackendEvent>>>) {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(DatabaseApi::open(&dir.path().join("data").join("library.sqlite")).unwrap());
        let events = Arc::new(Mutex::new(Vec::new()));
        let ev = events.clone();
        let cb = Callbacks { event: Arc::new(move |e| ev.lock().unwrap().push(e)), committed: Arc::new(|| {}) };
        let idx = Indexer::new(db.clone(), &[dir.path().join("data")], cb);
        (dir, db, idx, events)
    }

    fn names(db: &DatabaseApi) -> Vec<(String, AssetType)> {
        let q = AssetQuery { per_page: 500, include_hidden: true, ..Default::default() };
        db.query_assets(&q).unwrap().assets.into_iter().map(|a| (a.name, a.asset_type)).collect()
    }

    #[test]
    fn scan_adds_modifies_and_deletes() {
        let (dir, db, idx, events) = setup();
        let lib = dir.path().join("lib");
        let wood = lib.join("Wood");
        let models = lib.join("models");
        let hidden = lib.join(".git");
        for d in [&wood, &models, &hidden] {
            std::fs::create_dir_all(d).unwrap();
        }
        for f in ["Wood_COL_4K.jpg", "Wood_NRM_4K.jpg", "Wood_ROUGH_4K.jpg"] {
            std::fs::write(wood.join(f), f).unwrap();
        }
        std::fs::write(models.join("chair.fbx"), "fbx").unwrap();
        std::fs::write(models.join("chair_preview.png"), "png").unwrap();
        std::fs::write(hidden.join("notes.zip"), "zip").unwrap();
        std::fs::write(lib.join("sky.hdr"), "hdr").unwrap();

        idx.run(Job::AddLibrary(lib.clone())).unwrap();
        let mut got = names(&db);
        got.sort();
        assert_eq!(
            got,
            vec![
                ("Wood".into(), AssetType::Material),
                ("chair".into(), AssetType::Model),
                ("notes".into(), AssetType::Unknown),
                ("sky".into(), AssetType::Hdri)
            ]
        );
        let visible = db.query_assets(&AssetQuery::default()).unwrap();
        assert_eq!(visible.total, 3, "assets under .git are hidden");
        let chair = visible.assets.iter().find(|a| a.name == "chair").unwrap().clone();
        assert!(chair.thumbnail_path.ends_with("chair_preview.png"));
        let wood_asset = visible.assets.iter().find(|a| a.name == "Wood").unwrap();
        let files = db.files_for_asset(wood_asset).unwrap();
        assert_eq!(files.len(), 3);
        assert!(files.iter().all(|f| f.resolution == "4K"));
        assert_eq!(db.all_directories().unwrap().len(), 4);
        let tops = db.toplevel_directories().unwrap();
        assert_eq!(tops[0].state, DirState::Ready);
        {
            let ev = events.lock().unwrap();
            assert!(ev.iter().any(|e| matches!(e, BackendEvent::DirectoryAdded { .. })));
            assert!(ev.iter().any(|e| matches!(e, BackendEvent::DirectoryProgressUpdated { done, total, .. } if done == total)));
        }
        let counts = db.count_by_prefix(&[lib.display().to_string(), models.display().to_string()], false).unwrap();
        assert_eq!(counts[&lib.display().to_string()], 3);
        assert_eq!(counts[&models.display().to_string()], 1);

        // Modify: add a map to Wood, remove the HDR, delete the models folder.
        std::fs::write(wood.join("Wood_AO_4K.jpg"), "ao").unwrap();
        std::fs::remove_file(lib.join("sky.hdr")).unwrap();
        std::fs::remove_dir_all(&models).unwrap();
        let wood_id = wood_asset.id;
        idx.run(Job::Refresh(tops[0].id)).unwrap();
        let mut got = names(&db);
        got.sort();
        assert_eq!(got, vec![("Wood".into(), AssetType::Material), ("notes".into(), AssetType::Unknown)]);
        let wood_asset = db.asset(wood_id).unwrap().expect("asset id kept across rescans");
        assert_eq!(wood_asset.data_files.len(), 4);
        assert_eq!(db.all_directories().unwrap().len(), 3);

        // Unchanged rescan touches nothing.
        let stats = idx.scan(&tops[0]).unwrap();
        assert_eq!(stats.changed_directories, 0);

        // Missing root → Error state and event.
        idx.run(Job::Remove(lib.clone())).unwrap();
        assert!(db.toplevel_directories().unwrap().is_empty());
        assert_eq!(db.asset_count().unwrap(), 0);
        let gone = dir.path().join("gone");
        std::fs::create_dir_all(&gone).unwrap();
        let id = db.add_toplevel_directory(&gone).unwrap();
        std::fs::remove_dir_all(&gone).unwrap();
        idx.run(Job::Refresh(id)).unwrap();
        assert_eq!(db.directory(id).unwrap().unwrap().state, DirState::Error);
        assert!(events.lock().unwrap().iter().any(|e| matches!(e, BackendEvent::DirectoryError { .. })));
    }

    #[test]
    fn tiling_detection_filter_and_preview_folders() {
        let (dir, db, idx, _) = setup();
        let flag = Arc::new(AtomicBool::new(false));
        let idx = idx.with_tiling_flag(flag.clone());
        let lib = dir.path().join("lib");
        let (tile, photo, models) = (lib.join("Tile"), lib.join("Photo"), lib.join("models"));
        for d in [&tile, &photo, &models.join("renders")] {
            std::fs::create_dir_all(d).unwrap();
        }
        let periodic = image::RgbImage::from_fn(128, 128, |x, y| {
            let s = (std::f32::consts::TAU * 2.0 * x as f32 / 128.0).sin() + (std::f32::consts::TAU * y as f32 / 128.0).cos();
            image::Rgb([(128.0 + s * 60.0) as u8; 3])
        });
        periodic.save(tile.join("Tile_COL_1K.png")).unwrap();
        std::fs::write(tile.join("Tile_NRM_1K.png"), "x").unwrap();
        image::RgbImage::from_fn(128, 128, |x, y| image::Rgb([x as u8 * 2, y as u8 * 2, 0])).save(photo.join("Photo_COL_1K.png")).unwrap();
        std::fs::write(photo.join("Photo_ROUGH_1K.png"), "x").unwrap();
        std::fs::write(models.join("chair.fbx"), "fbx").unwrap();
        std::fs::write(models.join("renders").join("chair_render.jpg"), "jpg").unwrap();

        idx.run(Job::AddLibrary(lib.clone())).unwrap();
        let all = db.query_assets(&AssetQuery::default()).unwrap().assets;
        assert!(all.iter().all(|a| a.metadata.tiling.is_none()), "detection is off by default");
        let chair = all.iter().find(|a| a.name == "chair").unwrap();
        assert!(chair.thumbnail_path.ends_with("chair_render.jpg"), "{}", chair.thumbnail_path);

        // Turning detection on re-analyses unchanged folders.
        flag.store(true, Ordering::Relaxed);
        idx.run(Job::DetectChanges).unwrap();
        let only = |t| {
            let q = AssetQuery { tiling: Some(t), ..Default::default() };
            db.query_assets(&q).unwrap().assets.into_iter().map(|a| a.name).collect::<Vec<_>>()
        };
        let all = db.query_assets(&AssetQuery::default()).unwrap().assets;
        assert_eq!(only(true), vec!["Tile".to_string()], "{:?}", all.iter().map(|a| (&a.name, a.asset_type, a.metadata.tiling)).collect::<Vec<_>>());
        let not_tiling = only(false);
        assert!(not_tiling.contains(&"Photo".to_string()) && !not_tiling.contains(&"Tile".to_string()), "{not_tiling:?}");
        let stats = idx.scan(&db.toplevel_directories().unwrap()[0]).unwrap();
        assert_eq!(stats.changed_directories, 0, "analysed folders are not redone");
    }

    #[test]
    fn tiling_detection_covers_model_textures() {
        let (dir, db, idx, _) = setup();
        let flag = Arc::new(AtomicBool::new(true));
        let idx = idx.with_tiling_flag(flag);
        let lib = dir.path().join("lib");
        let crate_dir = lib.join("Crate");
        std::fs::create_dir_all(&crate_dir).unwrap();
        let periodic = image::RgbImage::from_fn(128, 128, |x, y| {
            let s = (std::f32::consts::TAU * 2.0 * x as f32 / 128.0).sin() + (std::f32::consts::TAU * y as f32 / 128.0).cos();
            image::Rgb([(128.0 + s * 60.0) as u8; 3])
        });
        periodic.save(crate_dir.join("Crate_COL_1K.png")).unwrap();
        std::fs::write(crate_dir.join("Crate.obj"), "o").unwrap();
        idx.run(Job::AddLibrary(lib)).unwrap();
        let all = db.query_assets(&AssetQuery::default()).unwrap().assets;
        let c = all.iter().find(|a| a.name == "Crate").unwrap();
        assert_eq!(c.asset_type, AssetType::Model);
        assert_eq!(c.metadata.tiling, Some(true));
        let stats = idx.scan(&db.toplevel_directories().unwrap()[0]).unwrap();
        assert_eq!(stats.changed_directories, 0);
    }
    #[test]
    fn new_preview_folder_image_is_picked_up_without_reset() {
        let (dir, db, idx, _) = setup();
        let lib = dir.path().join("lib");
        let models = lib.join("models");
        let renders = models.join("renders");
        std::fs::create_dir_all(&renders).unwrap();
        std::fs::write(models.join("chair.fbx"), "fbx").unwrap();
        std::fs::write(models.join("table.obj"), "obj").unwrap();
        idx.run(Job::AddLibrary(lib.clone())).unwrap();
        let thumb = |n: &str| db.query_assets(&AssetQuery::default()).unwrap().assets.into_iter().find(|a| a.name == n).unwrap().thumbnail_path;
        // No preview image yet: the model file is rendered as the thumbnail.
        assert!(thumb("chair").ends_with("chair.fbx"), "{}", thumb("chair"));
        // The watcher reports the render folder; the models beside it update.
        std::fs::write(renders.join("chair_render.jpg"), "jpg").unwrap();
        idx.run(Job::FsEvents(vec![renders.clone()])).unwrap();
        assert!(thumb("chair").ends_with("chair_render.jpg"), "{}", thumb("chair"));
        assert!(thumb("table").ends_with("table.obj"), "{}", thumb("table"));
        // A plain refresh (no watcher) picks up a second render too.
        std::fs::write(renders.join("table_01.png"), "png").unwrap();
        idx.run(Job::DetectChanges).unwrap();
        assert!(thumb("table").ends_with("table_01.png"), "{}", thumb("table"));
        // Removing the render falls back to the rendered model.
        std::fs::remove_file(renders.join("chair_render.jpg")).unwrap();
        idx.run(Job::DetectChanges).unwrap();
        assert!(thumb("chair").ends_with("chair.fbx"), "{}", thumb("chair"));
        let stats = idx.scan(&db.toplevel_directories().unwrap()[0]).unwrap();
        assert_eq!(stats.changed_directories, 0, "settled folders are not redone");
    }

    #[test]
    fn ambientcg_folder_scans_as_one_material() {
        let (dir, db, idx, _) = setup();
        let lib = dir.path().join("lib");
        let a = lib.join("Bricks059_1K-JPG");
        std::fs::create_dir_all(&a).unwrap();
        for f in ["Bricks059.png", "Bricks059_1K-JPG.mtlx", "Bricks059_1K-JPG.usdc", "Bricks059_1K-JPG_Color.jpg", "Bricks059_1K-JPG_NormalGL.jpg", "Bricks059_1K-JPG_Roughness.jpg"] {
            std::fs::write(a.join(f), f).unwrap();
        }
        idx.run(Job::AddLibrary(lib.clone())).unwrap();
        let all = db.query_assets(&AssetQuery::default()).unwrap().assets;
        assert_eq!(all.len(), 1, "{:?}", all.iter().map(|a| (&a.name, a.asset_type)).collect::<Vec<_>>());
        assert_eq!((all[0].name.as_str(), all[0].asset_type), ("Bricks059", AssetType::Material));
        assert_eq!(all[0].provider_source, "AMBIENTCG");
        assert!(all[0].thumbnail_path.ends_with("Bricks059.png"), "{}", all[0].thumbnail_path);
    }

    /// Real SMB share: set OPX_SMB_DIR to an empty folder reached over UNC
    /// (e.g. \\localhost\H$\opx-runs\index\share) and run with --ignored.
    #[test]
    #[ignore]
    fn scans_real_smb_share() {
        let Ok(share) = std::env::var("OPX_SMB_DIR") else { return };
        let lib = PathBuf::from(&share).join("lib");
        assert!(crate::volume::is_slow_volume(&lib));
        for i in 0..20 {
            let d = lib.join(format!("Mat{i:02}"));
            std::fs::create_dir_all(&d).unwrap();
            for m in ["COL", "NRM", "ROUGH"] {
                std::fs::write(d.join(format!("Mat{i:02}_{m}_1K.jpg")), "x").unwrap();
            }
        }
        let (_dir, db, idx, _) = setup();
        let t = Instant::now();
        idx.run(Job::AddLibrary(lib.clone())).unwrap();
        let first = t.elapsed();
        assert_eq!(db.asset_count().unwrap(), 20);
        let t = Instant::now();
        let stats = idx.scan(&db.toplevel_directories().unwrap()[0]).unwrap();
        eprintln!("smb scan: first {first:?}, rescan {:?}, changed {}", t.elapsed(), stats.changed_directories);
        assert_eq!(stats.changed_directories, 0);
        std::fs::remove_dir_all(&lib).unwrap();
    }

    #[test]
    fn fs_events_and_paging() {
        let (dir, db, idx, _) = setup();
        let lib = dir.path().join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        for i in 0..5 {
            std::fs::write(lib.join(format!("img{i}.png")), "x").unwrap();
        }
        idx.run(Job::AddLibrary(lib.clone())).unwrap();
        let sub = lib.join("new");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("rock.obj"), "o").unwrap();
        idx.run(Job::FsEvents(vec![sub.clone()])).unwrap();
        assert_eq!(db.asset_count().unwrap(), 6);

        let q = AssetQuery { per_page: 4, page: 2, ..Default::default() };
        assert_eq!(db.query_assets(&q).unwrap().assets.len(), 2);
        let q = AssetQuery { per_page: 4, page: 3, ..Default::default() };
        assert!(matches!(db.query_assets(&q), Err(crate::db::IndexError::InvalidRequest(_))));
        let q = AssetQuery { per_page: 501, ..Default::default() };
        assert!(db.query_assets(&q).is_err());
        let q = AssetQuery { page: 0, ..Default::default() };
        assert!(db.query_assets(&q).is_err());
        let q = AssetQuery { types: vec![AssetType::Model], list_extensions: true, ..Default::default() };
        let page = db.query_assets(&q).unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.available_extensions.unwrap(), vec!["obj".to_string()]);
        let q = AssetQuery { extensions: vec!["png".into()], folder: Some(lib.display().to_string()), ..Default::default() };
        assert_eq!(db.query_assets(&q).unwrap().total, 5);
        let q = AssetQuery { folder: Some(sub.display().to_string()), ..Default::default() };
        assert_eq!(db.query_assets(&q).unwrap().total, 1);
        let q = AssetQuery { text: Some("img3".into()), ..Default::default() };
        assert_eq!(db.query_assets(&q).unwrap().total, 1);
    }
}
