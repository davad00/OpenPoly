//! File options and download jobs shared by every online source
//! (`poliigon_online_library.py`: `_pick_default_file_options`,
//! `submit_download_job`, `_run_download_job`, `_place_download`).
//!
//! A source describes an asset's choices in its detail answer:
//! `file_options: [{group, label?, default?, values?: [{id, label}]}]` and
//! `option_sets: [[value per group], ...]` (the combinations it offers).
//! `download(asset_id, file_options)` answers `{"files": [{name, path, url,
//! bytes, container}]}`. `DownloadManager` then runs the job: files are
//! fetched smallest first into a staging folder with byte progress, zips are
//! extracted, the per-source file fixes run, and the folder is moved to
//! `<destination>/<source>/<Textures|Models|HDRIs>/<clean name>` (" (2)" on a
//! clash). Finished jobs are kept as prior downloads in
//! `<data_dir>/online_downloads.json`.
use crate::{OnlineDownloadRequest, OnlineError, OnlineLibrary, WATERMARK_RESOLUTION, extract_zip, path_inside};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// `DOWNLOAD_ASSET_WORKERS`.
pub const DOWNLOAD_ASSET_WORKERS: usize = 2;
/// `DOWNLOAD_FILE_WORKERS`.
pub const DOWNLOAD_FILE_WORKERS: usize = 8;
/// `DOWNLOAD_MAX_RETRIES` (an expired url is re-requested this often).
pub const DOWNLOAD_MAX_RETRIES: usize = 3;
/// `ASSET_NAME_MAX_LEN`.
const NAME_MAX_LEN: usize = 40;
/// `DETECTION_TIMEOUT_SECONDS`: how long a placed download waits for the index.
pub const DETECTION_TIMEOUT: Duration = Duration::from_secs(120);
const FILE_TIMEOUT: Duration = Duration::from_secs(60 * 60);

// ------------------------------------------------------------ file options

#[derive(Debug, Clone, PartialEq)]
pub struct OptionValue {
    pub id: Value,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OptionGroup {
    pub group: String,
    pub label: String,
    pub values: Vec<OptionValue>,
}

/// The option groups and the combinations (`option_sets`) of one asset.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FileOptionsModel {
    pub groups: Vec<OptionGroup>,
    pub sets: Vec<Vec<Value>>,
}

fn value_label(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "Default".into(),
        v => v.to_string(),
    }
}

fn title(group: &str) -> String {
    match group {
        "resolution" => "Resolution".into(),
        "file_type" => "File type".into(),
        "software" => "Software".into(),
        g => {
            let s = g.replace('_', " ");
            let mut c = s.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    }
}

impl FileOptionsModel {
    pub fn from_detail(detail: &Value) -> Self {
        let sets: Vec<Vec<Value>> =
            detail.get("option_sets").and_then(Value::as_array).into_iter().flatten().filter_map(|r| r.as_array().cloned()).collect();
        let groups = detail
            .get("file_options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(i, g)| {
                let group = g.get("group").and_then(Value::as_str).unwrap_or_default().to_string();
                let label = g.get("label").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| title(&group));
                let mut values: Vec<OptionValue> = g
                    .get("values")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|v| match v {
                        Value::Object(o) => {
                            let id = o.get("id").cloned().unwrap_or(Value::Null);
                            let label = o.get("label").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| value_label(&id));
                            OptionValue { id, label }
                        }
                        v => OptionValue { id: v.clone(), label: value_label(v) },
                    })
                    .collect();
                if values.is_empty() {
                    // No value list: the values the option sets use, in order.
                    for row in &sets {
                        if let Some(v) = row.get(i) {
                            if !values.iter().any(|o| &o.id == v) {
                                values.push(OptionValue { id: v.clone(), label: value_label(v) });
                            }
                        }
                    }
                }
                OptionGroup { group, label, values }
            })
            .collect();
        Self { groups, sets }
    }

    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    fn matches_before(&self, row: &[Value], sel: &Map<String, Value>, upto: usize) -> bool {
        self.groups[..upto].iter().enumerate().all(|(j, g)| sel.get(&g.group).is_none_or(|v| row.get(j) == Some(v)))
    }

    /// The ids of group `gi` no option set offers together with the choices
    /// of the groups above it (shown greyed out, like `disabledIds`).
    pub fn disabled(&self, gi: usize, sel: &Map<String, Value>) -> Vec<Value> {
        let Some(g) = self.groups.get(gi) else { return Vec::new() };
        if self.sets.is_empty() {
            return Vec::new();
        }
        g.values
            .iter()
            .filter(|v| !self.sets.iter().any(|r| self.matches_before(r, sel, gi) && r.get(gi) == Some(&v.id)))
            .map(|v| v.id.clone())
            .collect()
    }

    /// Picks `value` for group `gi`; the groups below keep their choice when
    /// an option set still offers it, else take the first one offered.
    pub fn select(&self, sel: &Map<String, Value>, gi: usize, value: &Value) -> Map<String, Value> {
        let mut out = sel.clone();
        let Some(g) = self.groups.get(gi) else { return out };
        out.insert(g.group.clone(), value.clone());
        if self.sets.is_empty() {
            return out;
        }
        let mut rows: Vec<&Vec<Value>> = self.sets.iter().filter(|r| self.matches_before(r, sel, gi) && r.get(gi) == Some(value)).collect();
        if rows.is_empty() {
            rows = self.sets.iter().filter(|r| r.get(gi) == Some(value)).collect();
        }
        for (j, later) in self.groups.iter().enumerate().skip(gi + 1) {
            if let Some(cur) = sel.get(&later.group) {
                let keep: Vec<&Vec<Value>> = rows.iter().copied().filter(|r| r.get(j) == Some(cur)).collect();
                if !keep.is_empty() {
                    rows = keep;
                }
            }
        }
        if let Some(row) = rows.first() {
            for (j, g) in self.groups.iter().enumerate() {
                if let Some(v) = row.get(j) {
                    out.insert(g.group.clone(), v.clone());
                }
            }
        }
        out
    }
}

/// `_pick_default_file_options` without the connected-DCC preference: the
/// groups narrow the option sets in order to the last-used value, else the
/// asset's default, and the first set left wins. A watermark default only
/// allows watermark rows and vice versa.
pub fn pick_file_options(detail: &Value, last_used: &Map<String, Value>) -> Map<String, Value> {
    pick_file_options_for(detail, last_used, &[])
}

/// `ModelFormat` with its aliases: a `software`/`file_type` value to its
/// format key, `None` when it is no known model format.
pub fn model_format(value: &str) -> Option<&'static str> {
    Some(match value.to_lowercase().as_str() {
        "fbx" | "generic" => "fbx",
        "blend" | "blender" => "blend",
        "max" | "3dsmax" => "max",
        "c4d" | "cinema4d" => "c4d",
        "skp" | "sketchup" => "skp",
        "gltf" | "glb" => "gltf",
        "usd" | "usda" | "usdc" | "usdz" => "usd",
        "obj" => "obj",
        "3ds" => "3ds",
        "dae" => "dae",
        "stl" => "stl",
        _ => return None,
    })
}

/// `DccType.get_preferred_formats`: the model formats a connected DCC opens,
/// best first, by its client name (add-on name or DCC key). Empty for a
/// client Polydex picks nothing for.
pub fn dcc_preferred_formats(client_name: &str) -> &'static [&'static str] {
    match client_name {
        "polydex_extension_blender" | "blender" => &["gltf", "usd", "fbx", "blend", "obj"],
        "polydex-plugin-3dsmax" | "3dsmax" => &["fbx", "max", "gltf", "skp"],
        "polydex-plugin-cinema4d" | "cinema4d" => &["gltf", "fbx", "c4d"],
        "polydex-extension-sketchup" | "sketchup" => &["skp", "usd", "gltf", "3ds", "dae", "stl"],
        _ => &[],
    }
}

/// `_connected_dccs`: one entry per DCC however many sessions it has.
fn connected_dcc_formats(clients: &[String]) -> Vec<&'static [&'static str]> {
    let mut out: Vec<&'static [&'static str]> = Vec::new();
    for c in clients {
        let f = dcc_preferred_formats(c);
        if !f.is_empty() && !out.contains(&f) {
            out.push(f);
        }
    }
    out
}

/// `_pick_default_file_options` with the connected DCCs (client names): the
/// group the DCC picks (`software`, else a model's `file_type`) narrows
/// first, to the offered values in the DCC's format order; with several
/// DCCs connected a drag's target is unknown, so that group only takes the
/// asset's default. The other groups take the last-used value, else the
/// default.
pub fn pick_file_options_for(detail: &Value, last_used: &Map<String, Value>, connected_clients: &[String]) -> Map<String, Value> {
    let model = FileOptionsModel::from_detail(detail);
    let defaults = detail.get("default_file_options").and_then(Value::as_object).cloned().unwrap_or_default();
    let names: Vec<&str> = model.groups.iter().map(|g| g.group.as_str()).collect();
    let mut rows: Vec<Map<String, Value>> =
        model.sets.iter().map(|r| names.iter().map(|g| g.to_string()).zip(r.iter().cloned()).collect()).collect();
    let watermarked = defaults.get("resolution").and_then(Value::as_str) == Some(WATERMARK_RESOLUTION);
    let allowed: Vec<_> = rows
        .iter()
        .filter(|r| (r.get("resolution").and_then(Value::as_str) == Some(WATERMARK_RESOLUTION)) == watermarked)
        .cloned()
        .collect();
    if !allowed.is_empty() {
        rows = allowed;
    }
    if rows.is_empty() {
        return defaults;
    }
    let asset_type = detail.get("polydex_asset_type").or(detail.get("asset_type")).and_then(Value::as_str).unwrap_or_default();
    let dcc_group = if names.contains(&"software") {
        Some("software")
    } else if asset_type == "model" && names.contains(&"file_type") {
        Some("file_type")
    } else {
        None
    };
    let dccs = if dcc_group.is_some() { connected_dcc_formats(connected_clients) } else { Vec::new() };
    let mut order: Vec<&str> = names.iter().copied().filter(|g| Some(*g) == dcc_group).collect();
    order.extend(names.iter().copied().filter(|g| Some(*g) != dcc_group));
    for g in &order {
        let mut prefs: Vec<Value> = Vec::new();
        if Some(*g) == dcc_group && !dccs.is_empty() {
            if dccs.len() == 1 {
                // `values_in_format_order` over the values the asset offers.
                let gi = names.iter().position(|n| n == g).unwrap_or(0);
                let mut vals: Vec<Value> = Vec::new();
                for r in &model.sets {
                    if let Some(v) = r.get(gi).filter(|v| !vals.contains(v)) {
                        vals.push(v.clone());
                    }
                }
                let rank = |v: &Value| v.as_str().and_then(model_format).and_then(|f| dccs[0].iter().position(|p| *p == f));
                let mut ranked: Vec<(usize, Value)> = vals.into_iter().filter_map(|v| rank(&v).map(|r| (r, v))).collect();
                ranked.sort_by_key(|(r, _)| *r);
                prefs.extend(ranked.into_iter().map(|(_, v)| v));
            }
        } else if let Some(v) = last_used.get(*g) {
            prefs.push(v.clone());
        }
        prefs.extend(defaults.get(*g).cloned());
        for value in &prefs {
            let matching: Vec<_> = rows.iter().filter(|r| r.get(*g) == Some(value)).cloned().collect();
            if !matching.is_empty() {
                rows = matching;
                break;
            }
        }
    }
    rows.swap_remove(0)
}

// ------------------------------------------------------------ names

/// `_clean_name`: drops `<>:"/\|?*`, collapses spaces, at most 40 chars, no
/// trailing dots or spaces.
pub fn clean_name(raw: &str) -> String {
    let kept: String = raw.chars().filter(|c| !"<>:\"/\\|?*".contains(*c) && !c.is_control()).collect();
    let name = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = name.chars().take(NAME_MAX_LEN).collect();
    cut.trim_end_matches([' ', '.']).to_string()
}

/// `_allocate_name`: `base`, else `base (2)` .. `base (99)`.
pub fn allocate_name(folder: &Path, base: &str) -> Result<String, OnlineError> {
    if !folder.join(base).exists() {
        return Ok(base.to_string());
    }
    (2..100)
        .map(|n| format!("{base} ({n})"))
        .find(|c| !folder.join(c).exists())
        .ok_or_else(|| OnlineError::Other(format!("no free name for {base} in {}", folder.display())))
}

/// `ASSET_TYPE_FOLDER_NAMES`, else the type title-cased.
pub fn asset_type_folder(asset_type: &str) -> String {
    match asset_type {
        "texture" => "Textures".into(),
        "model" => "Models".into(),
        "hdri" => "HDRIs".into(),
        t => t.split('_').filter(|w| !w.is_empty()).map(|w| title(w)).collect::<Vec<_>>().join(" "),
    }
}

// ------------------------------------------------------------ jobs

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Downloading,
    /// Placed, waiting for the index to list its assets.
    Downloaded,
    /// The index lists assets in the download folder (`SUCCEEDED`).
    Succeeded,
    Failed,
}

impl JobStatus {
    pub fn is_running(self) -> bool {
        matches!(self, Self::Queued | Self::Downloading)
    }

    /// The files are in the library (`Downloaded` or `Succeeded`).
    pub fn is_placed(self) -> bool {
        matches!(self, Self::Downloaded | Self::Succeeded)
    }
}

/// One download (`OnlineDownloadJob` plus its prior-download row).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DownloadJob {
    pub job_id: String,
    pub asset_id: String,
    pub asset_name: String,
    /// The source label (`Poliigon`, `Poly Haven`, `ambientCG`).
    pub source: String,
    pub library_id: String,
    pub asset_type: String,
    pub status: JobStatus,
    pub file_options: Map<String, Value>,
    pub files_total: usize,
    pub files_done: usize,
    pub bytes_total: u64,
    pub bytes_done: u64,
    pub local_path: Option<String>,
    #[serde(default)]
    pub file_names: Vec<String>,
    pub error: Option<String>,
    pub error_code: Option<String>,
    /// The indexed assets of the folder once `Succeeded`.
    #[serde(default)]
    pub asset_ids: Vec<i64>,
    /// Unix milliseconds.
    pub downloaded_at: u64,
}

impl DownloadJob {
    /// 0..=100, by bytes when sizes are known, else by files.
    pub fn percent(&self) -> u8 {
        let p = if self.bytes_total > 0 {
            self.bytes_done.min(self.bytes_total) * 100 / self.bytes_total
        } else if self.files_total > 0 {
            (self.files_done * 100 / self.files_total) as u64
        } else {
            0
        };
        p.min(100) as u8
    }
}

/// What to download and where.
#[derive(Debug, Clone)]
pub struct DownloadSpec {
    /// The source label, also the provider subfolder.
    pub source: String,
    /// The asset detail (`asset_details`): `name`, `folder_name`,
    /// `library_id`, `asset_type`/`polydex_asset_type`, options.
    pub detail: Value,
    pub asset_id: String,
    /// Empty means `pick_file_options`.
    pub file_options: Map<String, Value>,
    pub destination: PathBuf,
    pub provider_subfolders: bool,
    pub asset_type_subfolders: bool,
}

struct Inner {
    jobs: Mutex<Vec<DownloadJob>>,
    last_used: Mutex<Map<String, Value>>,
    staging_root: PathBuf,
    record: PathBuf,
    slots: (Mutex<usize>, Condvar),
    http: reqwest::blocking::Client,
}

/// Runs downloads on background threads (two assets at a time); the UI
/// polls `jobs()` for progress.
#[derive(Clone)]
pub struct DownloadManager {
    inner: Arc<Inner>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn io_err(e: impl std::fmt::Display) -> OnlineError {
    OnlineError::Other(e.to_string())
}

impl DownloadManager {
    /// Loads the prior downloads of `data_dir`, marks the ones a previous run
    /// left unfinished as failed (`update_unfinished_downloads_status`) and
    /// clears the staging folder (`clear_staging`).
    pub fn new(data_dir: &Path) -> Self {
        let record = data_dir.join("online_downloads.json");
        let staging_root = data_dir.join("online_downloads");
        let mut jobs: Vec<DownloadJob> = std::fs::read(&record).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        for j in &mut jobs {
            if j.status.is_running() {
                j.status = JobStatus::Failed;
                j.error.get_or_insert_with(|| "OpenPoly closed during the download.".into());
            }
        }
        let _ = std::fs::remove_dir_all(&staging_root);
        let http = reqwest::blocking::Client::builder()
            .timeout(FILE_TIMEOUT)
            .user_agent(concat!("OpenPoly/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new());
        let last = jobs.iter().rev().find(|j| j.status.is_placed()).map(|j| j.file_options.clone()).unwrap_or_default();
        Self {
            inner: Arc::new(Inner {
                jobs: Mutex::new(jobs),
                last_used: Mutex::new(last),
                staging_root,
                record,
                slots: (Mutex::new(0), Condvar::new()),
                http,
            }),
        }
    }

    /// Every job, newest first.
    pub fn jobs(&self) -> Vec<DownloadJob> {
        self.inner.jobs.lock().unwrap().iter().rev().cloned().collect()
    }

    pub fn job(&self, job_id: &str) -> Option<DownloadJob> {
        self.inner.jobs.lock().unwrap().iter().find(|j| j.job_id == job_id).cloned()
    }

    /// The running job of an asset (`getRunningDownload`).
    pub fn running(&self, source: &str, asset_id: &str) -> Option<DownloadJob> {
        self.inner.jobs.lock().unwrap().iter().rev().find(|j| j.source == source && j.asset_id == asset_id && j.status.is_running()).cloned()
    }

    /// Finished downloads of an asset whose folder still exists, newest first
    /// (`get_prior_downloads_by_asset_id`).
    pub fn prior_downloads(&self, source: &str, asset_id: &str) -> Vec<DownloadJob> {
        self.jobs()
            .into_iter()
            .filter(|j| j.source == source && j.asset_id == asset_id && j.status.is_placed())
            .filter(|j| j.local_path.as_deref().is_some_and(|p| Path::new(p).is_dir()))
            .collect()
    }

    /// The last options used (`_last_file_options`).
    pub fn last_used(&self) -> Map<String, Value> {
        self.inner.last_used.lock().unwrap().clone()
    }

    /// The options a download sent without any uses, also preselected in the
    /// details panel (`pick_default_file_options`).
    pub fn default_options(&self, detail: &Value) -> Map<String, Value> {
        pick_file_options(detail, &self.last_used())
    }

    /// `default_options` for the connected DCCs (client names).
    pub fn default_options_for(&self, detail: &Value, connected_clients: &[String]) -> Map<String, Value> {
        pick_file_options_for(detail, &self.last_used(), connected_clients)
    }

    /// `_mark_succeeded_if_usable`: a `Downloaded` job whose folder the index
    /// lists assets for becomes `Succeeded`. False when it was not waiting.
    pub fn mark_succeeded(&self, job_id: &str, asset_ids: Vec<i64>) -> bool {
        if asset_ids.is_empty() {
            return false;
        }
        let mut ok = false;
        self.update(job_id, |j| {
            if j.status == JobStatus::Downloaded {
                j.status = JobStatus::Succeeded;
                j.asset_ids = asset_ids;
                ok = true;
            }
        });
        if ok {
            self.save();
        }
        ok
    }

    /// `_mark_failed_if_still_downloaded` (after `DETECTION_TIMEOUT`).
    pub fn mark_detection_timeout(&self, job_id: &str) -> bool {
        let mut ok = false;
        self.update(job_id, |j| {
            if j.status == JobStatus::Downloaded {
                j.status = JobStatus::Failed;
                j.error_code = Some("detection_timeout".into());
                j.error = Some("Timed out waiting for asset detection".into());
                ok = true;
            }
        });
        if ok {
            self.save();
        }
        ok
    }

    /// Queues a download and returns its job id at once.
    pub fn submit(&self, online: Arc<dyn OnlineLibrary>, spec: DownloadSpec) -> Result<String, OnlineError> {
        std::fs::create_dir_all(&spec.destination).map_err(io_err)?;
        let s = |k: &str| spec.detail.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
        let folder_name = clean_name(s("folder_name").or(s("name")).unwrap_or(&spec.asset_id));
        if folder_name.is_empty() {
            return Err(OnlineError::Other(format!("online asset {} has no usable folder name", spec.asset_id)));
        }
        let file_options = if spec.file_options.is_empty() { self.default_options(&spec.detail) } else { spec.file_options.clone() };
        if file_options.get("resolution").and_then(Value::as_str) != Some(WATERMARK_RESOLUTION) {
            self.inner.last_used.lock().unwrap().extend(file_options.iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), v.clone())));
        }
        let job = DownloadJob {
            job_id: uuid::Uuid::new_v4().simple().to_string(),
            asset_id: spec.asset_id.clone(),
            asset_name: s("name").unwrap_or(&spec.asset_id).to_string(),
            source: spec.source.clone(),
            library_id: s("library_id").unwrap_or_default().to_string(),
            asset_type: s("polydex_asset_type").or(s("asset_type")).unwrap_or("texture").to_string(),
            status: JobStatus::Queued,
            file_options,
            files_total: 0,
            files_done: 0,
            bytes_total: 0,
            bytes_done: 0,
            local_path: None,
            file_names: Vec::new(),
            error: None,
            error_code: None,
            asset_ids: Vec::new(),
            downloaded_at: now_ms(),
        };
        let id = job.job_id.clone();
        let ret = id.clone();
        self.inner.jobs.lock().unwrap().push(job);
        self.save();
        let this = self.clone();
        std::thread::Builder::new()
            .name("online-download-asset".into())
            .spawn(move || {
                this.acquire();
                let r = this.run(&*online, &id, &spec, &folder_name);
                this.release();
                this.update(&id, |j| match r {
                    Ok((path, names)) => {
                        j.status = JobStatus::Downloaded;
                        j.local_path = Some(path.to_string_lossy().into_owned());
                        j.file_names = names;
                    }
                    Err(err) => {
                        tracing::warn!("online download {id} failed: {err}");
                        j.status = JobStatus::Failed;
                        let (_, code) = err.status_and_code();
                        j.error_code = Some(code.to_string());
                        j.error = Some(err.to_string());
                    }
                });
                this.save();
            })
            .map_err(io_err)?;
        Ok(ret)
    }

    fn acquire(&self) {
        let (m, cv) = &self.inner.slots;
        let mut n = m.lock().unwrap();
        while *n >= DOWNLOAD_ASSET_WORKERS {
            n = cv.wait(n).unwrap();
        }
        *n += 1;
    }

    fn release(&self) {
        let (m, cv) = &self.inner.slots;
        *m.lock().unwrap() -= 1;
        cv.notify_one();
    }

    fn update(&self, id: &str, f: impl FnOnce(&mut DownloadJob)) {
        if let Some(j) = self.inner.jobs.lock().unwrap().iter_mut().find(|j| j.job_id == id) {
            f(j);
        }
    }

    fn save(&self) {
        let jobs = self.inner.jobs.lock().unwrap().clone();
        if let Some(p) = self.inner.record.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        let tmp = self.inner.record.with_extension("json.part");
        let r = serde_json::to_vec_pretty(&jobs).map_err(io_err).and_then(|b| std::fs::write(&tmp, b).map_err(io_err)).and_then(|_| std::fs::rename(&tmp, &self.inner.record).map_err(io_err));
        if let Err(err) = r {
            tracing::warn!("cannot save the online download list: {err}");
        }
    }

    fn files_for(online: &dyn OnlineLibrary, asset_id: &str, opts: &Map<String, Value>) -> Result<Vec<Value>, OnlineError> {
        let v = online.download(&OnlineDownloadRequest { asset_id: asset_id.to_string(), file_options: Value::Object(opts.clone()) })?;
        Ok(v.get("files").and_then(Value::as_array).cloned().unwrap_or_default())
    }

    /// `_run_download_job`: download, extract, fix, place.
    fn run(&self, online: &dyn OnlineLibrary, id: &str, spec: &DownloadSpec, folder_name: &str) -> Result<(PathBuf, Vec<String>), OnlineError> {
        let job = self.job(id).ok_or_else(|| OnlineError::Other("job vanished".into()))?;
        self.update(id, |j| j.status = JobStatus::Downloading);
        let mut files = Self::files_for(online, &spec.asset_id, &job.file_options)?;
        // `_is_polyhaven_directx_normal_map`: OpenGL normals only.
        let ph_texture = spec.source == "Poly Haven" && job.asset_type == "texture";
        files.retain(|f| !(ph_texture && f.get("name").and_then(Value::as_str).unwrap_or_default().to_lowercase().contains("_nor_dx")));
        if files.is_empty() {
            return Err(OnlineError::Other("the download has no files".into()));
        }
        let size = |f: &Value| f.get("bytes").and_then(Value::as_u64).unwrap_or(0);
        files.sort_by_key(size);
        let total: u64 = files.iter().map(size).sum();
        self.update(id, |j| {
            j.files_total = files.len();
            j.bytes_total = total;
        });
        let staging = self.inner.staging_root.join(id);
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging).map_err(io_err)?;
        let r = self.fetch_all(online, id, spec, &job.file_options, files, &staging).and_then(|names| {
            let names = Self::file_operations(&spec.source, &job.asset_type, &staging, names);
            let mut parent = spec.destination.clone();
            if spec.provider_subfolders {
                parent.push(clean_name(&spec.source));
            }
            if spec.asset_type_subfolders {
                parent.push(asset_type_folder(&job.asset_type));
            }
            std::fs::create_dir_all(&parent).map_err(io_err)?;
            let final_dir = parent.join(allocate_name(&parent, folder_name)?);
            move_dir(&staging, &final_dir)?;
            Ok((final_dir, names))
        });
        if r.is_err() {
            let _ = std::fs::remove_dir_all(&staging);
        }
        r
    }

    /// Fetches every file (up to `DOWNLOAD_FILE_WORKERS` at once) and
    /// extracts the zips; returns the file names left in staging.
    fn fetch_all(&self, online: &dyn OnlineLibrary, id: &str, spec: &DownloadSpec, opts: &Map<String, Value>, files: Vec<Value>, staging: &Path) -> Result<Vec<String>, OnlineError> {
        let files = Mutex::new(files);
        let next = AtomicUsize::new(0);
        let n = files.lock().unwrap().len();
        let first_err: Mutex<Option<OnlineError>> = Mutex::new(None);
        let archives: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
        let refresh = Mutex::new(());
        std::thread::scope(|s| {
            for _ in 0..DOWNLOAD_FILE_WORKERS.min(n) {
                s.spawn(|| loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    if i >= n || first_err.lock().unwrap().is_some() {
                        break;
                    }
                    let file = files.lock().unwrap()[i].clone();
                    let get = |k: &str| file.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
                    let rel = get("path").or(get("name")).unwrap_or_default();
                    let r = path_inside(staging, &rel).and_then(|target| {
                        let mut url = get("url").ok_or_else(|| OnlineError::Other("a download file has no url".into()))?;
                        for attempt in 0..DOWNLOAD_MAX_RETRIES {
                            match self.fetch_file(id, &url, &target, file.get("bytes").and_then(Value::as_u64), get("checksum").as_deref()) {
                                Ok(()) => return Ok(target),
                                Err(OnlineError::Api { code, .. }) if code == "url_expired" && attempt + 1 < DOWNLOAD_MAX_RETRIES => {
                                    // `_fresh_url`: once per expiry wave.
                                    let _g = refresh.lock().unwrap();
                                    let cur = files.lock().unwrap()[i].get("url").and_then(Value::as_str).unwrap_or_default().to_string();
                                    if cur == url {
                                        let fresh = Self::files_for(online, &spec.asset_id, opts)?;
                                        let mut fl = files.lock().unwrap();
                                        for e in fl.iter_mut() {
                                            let key = |v: &Value| (v.get("name").cloned(), v.get("path").cloned());
                                            if let Some(u) = fresh.iter().find(|f| key(f) == key(e)).and_then(|f| f.get("url").cloned()) {
                                                e["url"] = u;
                                            }
                                        }
                                    }
                                    url = files.lock().unwrap()[i].get("url").and_then(Value::as_str).unwrap_or_default().to_string();
                                }
                                Err(e) => return Err(e),
                            }
                        }
                        Err(OnlineError::Other("download retries exhausted".into()))
                    });
                    match r {
                        Ok(target) => {
                            if get("container").as_deref() == Some("zip") {
                                archives.lock().unwrap().push(target);
                            }
                            self.update(id, |j| j.files_done += 1);
                        }
                        Err(e) => {
                            first_err.lock().unwrap().get_or_insert(e);
                        }
                    }
                });
            }
        });
        if let Some(e) = first_err.into_inner().unwrap() {
            return Err(e);
        }
        for a in archives.into_inner().unwrap() {
            extract_zip(&a)?;
        }
        Ok(walk_names(staging))
    }

    /// `download_asset_file`: one file through `.part`, adding to the job's
    /// byte count as it goes (taken back on failure).
    fn fetch_file(&self, id: &str, url: &str, target: &Path, expected: Option<u64>, checksum: Option<&str>) -> Result<(), OnlineError> {
        let secure = url.starts_with("https://") || url.starts_with("http://127.0.0.1");
        if !secure {
            return Err(OnlineError::Other("only https download URLs are fetched".into()));
        }
        let mut res = self.inner.http.get(url).send().map_err(|e| OnlineError::Connection(e.to_string()))?;
        if !res.status().is_success() {
            let status = res.status().as_u16();
            let code = if status == 403 || status == 410 { "url_expired" } else { "external_provider_error" };
            return Err(OnlineError::Api { status, code: code.into(), message: "The provider couldn't deliver the files. Try again.".into() });
        }
        if let Some(p) = target.parent() {
            std::fs::create_dir_all(p).map_err(io_err)?;
        }
        let part = target.with_extension("part");
        let mut done = 0u64;
        let mut digest = checksum.and_then(Digest::for_checksum);
        let r = (|| -> Result<(), OnlineError> {
            use std::io::Write;
            let mut f = std::fs::File::create(&part).map_err(io_err)?;
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let n = res.read(&mut buf).map_err(|e| OnlineError::Connection(e.to_string()))?;
                if n == 0 {
                    break;
                }
                f.write_all(&buf[..n]).map_err(io_err)?;
                if let Some(d) = digest.as_mut() {
                    d.update(&buf[..n]);
                }
                done += n as u64;
                self.update(id, |j| j.bytes_done += n as u64);
            }
            f.sync_all().map_err(io_err)?;
            match expected {
                Some(e) if e > 0 && e != done => return Err(OnlineError::Connection(format!("incomplete download ({done} of {e} bytes)"))),
                _ => {}
            }
            // `ERR_CHECKSUM_MISMATCH`; an algorithm we lack is not checked.
            if let (Some(d), Some(want)) = (digest.take(), checksum) {
                let actual = d.finish();
                if actual != want.to_lowercase() {
                    return Err(OnlineError::Api { status: 0, code: "download_incomplete".into(), message: format!("Download checksum mismatch ({actual} != {want})") });
                }
            }
            Ok(())
        })();
        if let Err(e) = r {
            let _ = std::fs::remove_file(&part);
            self.update(id, |j| j.bytes_done = j.bytes_done.saturating_sub(done));
            return Err(e);
        }
        std::fs::rename(&part, target).map_err(io_err)
    }

    /// `_get_file_operations` local overrides: ambientCG materials lose
    /// their DirectX normal map.
    fn file_operations(source: &str, asset_type: &str, staging: &Path, names: Vec<String>) -> Vec<String> {
        if source == "ambientCG" && asset_type == "texture" {
            remove_matching(staging, "NormalDX");
            return walk_names(staging);
        }
        names
    }
}

/// The `<algorithm>:<hex>` checksum of a download file (md5, sha256).
enum Digest {
    Md5(md5::Md5),
    Sha256(sha2::Sha256),
}

impl Digest {
    fn for_checksum(checksum: &str) -> Option<Self> {
        match checksum.split(':').next()?.to_lowercase().as_str() {
            "md5" => Some(Self::Md5(md5::Digest::new())),
            "sha256" => Some(Self::Sha256(sha2::Digest::new())),
            _ => None,
        }
    }

    fn update(&mut self, data: &[u8]) {
        match self {
            Self::Md5(d) => md5::Digest::update(d, data),
            Self::Sha256(d) => sha2::Digest::update(d, data),
        }
    }

    fn finish(self) -> String {
        let (name, bytes): (&str, Vec<u8>) = match self {
            Self::Md5(d) => ("md5", md5::Digest::finalize(d).to_vec()),
            Self::Sha256(d) => ("sha256", sha2::Digest::finalize(d).to_vec()),
        };
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        format!("{name}:{hex}")
    }
}

fn walk_names(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Some(n) = p.file_name() {
                out.push(n.to_string_lossy().into_owned());
            }
        }
    }
    out.sort();
    out
}

fn remove_matching(dir: &Path, needle: &str) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            remove_matching(&p, needle);
        } else if p.file_name().is_some_and(|n| n.to_string_lossy().contains(needle)) {
            let _ = std::fs::remove_file(&p);
        }
    }
}

/// `shutil.move`: rename, else copy and delete (staging may be on another
/// drive than the library).
fn move_dir(from: &Path, to: &Path) -> Result<(), OnlineError> {
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            let t = to.join(e.file_name());
            if e.file_type()?.is_dir() {
                copy(&e.path(), &t)?;
            } else {
                std::fs::copy(e.path(), t)?;
            }
        }
        Ok(())
    }
    if let Err(e) = copy(from, to) {
        let _ = std::fs::remove_dir_all(to);
        return Err(io_err(e));
    }
    let _ = std::fs::remove_dir_all(from);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn detail() -> Value {
        json!({
            "name": "Brick Wall: 02?", "library_id": "polyhaven-textures", "asset_type": "texture",
            "file_options": [
                {"group": "resolution", "values": [{"id": "1k", "label": "1K"}, {"id": "2k", "label": "2K"}, {"id": "4k", "label": "4K"}]},
                {"group": "file_type"}
            ],
            "option_sets": [["1k", "jpg"], ["1k", "png"], ["2k", "jpg"], ["4k", "exr"]],
            "default_file_options": {"resolution": "1k", "file_type": "jpg"}
        })
    }

    #[test]
    fn model_values_disabled_and_select() {
        let m = FileOptionsModel::from_detail(&detail());
        assert_eq!(m.groups[0].label, "Resolution");
        assert_eq!(m.groups[0].values[1].label, "2K");
        assert_eq!(m.groups[1].label, "File type");
        assert_eq!(m.groups[1].values.iter().map(|v| v.label.as_str()).collect::<Vec<_>>(), ["jpg", "png", "exr"]);
        let sel: Map<String, Value> = serde_json::from_value(json!({"resolution": "2k", "file_type": "jpg"})).unwrap();
        assert_eq!(m.disabled(1, &sel), vec![json!("png"), json!("exr")]);
        assert!(m.disabled(0, &sel).is_empty());
        // 4k only comes as exr: the file type follows.
        let s = m.select(&sel, 0, &json!("4k"));
        assert_eq!(Value::Object(s), json!({"resolution": "4k", "file_type": "exr"}));
        // 1k keeps jpg.
        let s = m.select(&sel, 0, &json!("1k"));
        assert_eq!(s["file_type"], "jpg");
    }

    #[test]
    fn pick_prefers_last_used_then_default() {
        let d = detail();
        assert_eq!(Value::Object(pick_file_options(&d, &Map::new())), json!({"resolution": "1k", "file_type": "jpg"}));
        let last: Map<String, Value> = serde_json::from_value(json!({"resolution": "4k"})).unwrap();
        assert_eq!(Value::Object(pick_file_options(&d, &last)), json!({"resolution": "4k", "file_type": "exr"}));
        let wm = json!({"file_options": [{"group": "resolution"}], "option_sets": [["watermark"], ["2K"]], "default_file_options": {"resolution": "watermark"}});
        let last: Map<String, Value> = serde_json::from_value(json!({"resolution": "2K"})).unwrap();
        assert_eq!(pick_file_options(&wm, &last)["resolution"], "watermark");
    }

    #[test]
    fn connected_dcc_picks_model_format() {
        let d = json!({"asset_type": "model", "file_options": [{"group": "file_type"}, {"group": "resolution"}],
            "option_sets": [["fbx", "1k"], ["blend", "1k"], ["glb", "2k"], ["max", "1k"]],
            "default_file_options": {"file_type": "fbx", "resolution": "1k"}});
        let none = Map::new();
        assert_eq!(pick_file_options_for(&d, &none, &[])["file_type"], "fbx");
        // Blender prefers glTF; the resolution follows what glTF offers.
        let p = pick_file_options_for(&d, &none, &["polydex_extension_blender".into()]);
        assert_eq!(Value::Object(p), json!({"file_type": "glb", "resolution": "2k"}));
        assert_eq!(pick_file_options_for(&d, &none, &["3dsmax".into(), "3dsmax".into()])["file_type"], "fbx");
        // Several DCCs: only the default.
        assert_eq!(pick_file_options_for(&d, &none, &["blender".into(), "3dsmax".into()])["file_type"], "fbx");
        // A software group wins over file_type, also for textures.
        let s = json!({"asset_type": "texture", "file_options": [{"group": "software"}],
            "option_sets": [["generic"], ["cinema4d"]], "default_file_options": {"software": "generic"}});
        assert_eq!(pick_file_options_for(&s, &none, &["polydex-plugin-cinema4d".into()])["software"], "generic");
        let max = pick_file_options_for(&s, &none, &["polydex-plugin-3dsmax".into()]);
        assert_eq!(max["software"], "generic");
        // A texture file type is never picked by the DCC.
        let t = json!({"asset_type": "texture", "file_options": [{"group": "file_type"}], "option_sets": [["png"], ["gltf"]], "default_file_options": {"file_type": "png"}});
        assert_eq!(pick_file_options_for(&t, &none, &["blender".into()])["file_type"], "png");
    }

    #[test]
    fn names_and_folders() {
        assert_eq!(clean_name("Brick Wall: 02?"), "Brick Wall 02");
        assert_eq!(clean_name("  a   b.. "), "a b");
        assert_eq!(clean_name(&"x".repeat(60)).len(), 40);
        assert_eq!(asset_type_folder("hdri"), "HDRIs");
        assert_eq!(asset_type_folder("brush_set"), "Brush Set");
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(allocate_name(dir.path(), "A").unwrap(), "A");
        std::fs::create_dir(dir.path().join("A")).unwrap();
        assert_eq!(allocate_name(dir.path(), "A").unwrap(), "A (2)");
    }

    /// A source whose files live on a loopback server.
    struct Fake {
        base: String,
        calls: Mutex<Vec<Value>>,
        expire_first: bool,
        /// The checksum sent for `x_diff_1k.jpg`.
        checksum: Option<String>,
    }

    impl OnlineLibrary for Fake {
        fn libraries(&self) -> Result<Value, OnlineError> {
            Ok(json!({"data": []}))
        }
        fn search(&self, _: &crate::OnlineSearchRequest) -> Result<Value, OnlineError> {
            Ok(json!({"data": []}))
        }
        fn asset_details(&self, _: &str) -> Result<Value, OnlineError> {
            Ok(detail())
        }
        fn download(&self, req: &OnlineDownloadRequest) -> Result<Value, OnlineError> {
            let mut calls = self.calls.lock().unwrap();
            calls.push(req.file_options.clone());
            let color = if self.expire_first && calls.len() == 1 { "expired" } else { "color" };
            Ok(json!({"files": [
                {"name": "x_diff_1k.jpg", "path": null, "url": format!("{}/{color}", self.base), "bytes": 5, "container": null, "checksum": self.checksum},
                {"name": "x_nor_dx_1k.jpg", "path": null, "url": format!("{}/color", self.base), "bytes": 5, "container": null},
                {"name": "maps.zip", "path": null, "url": format!("{}/zip", self.base), "bytes": null, "container": "zip"}
            ]}))
        }
        fn thumbnail(&self, _: &str) -> Result<PathBuf, OnlineError> {
            Err(OnlineError::Unavailable)
        }
        fn is_enabled(&self) -> bool {
            true
        }
    }

    fn serve() -> String {
        use std::io::{BufRead, BufReader, Write};
        let mut zip_bytes = Vec::new();
        {
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut zip_bytes));
            w.start_file("x_rough_1k.jpg", zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(b"rough").unwrap();
            w.finish().unwrap();
        }
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                let _ = r.read_line(&mut line);
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                }
                let path = line.split_whitespace().nth(1).unwrap_or_default().to_string();
                let (status, body): (u16, Vec<u8>) = match path.as_str() {
                    "/color" => (200, b"color".to_vec()),
                    "/zip" => (200, zip_bytes.clone()),
                    "/expired" => (403, Vec::new()),
                    _ => (404, Vec::new()),
                };
                let _ = write!(s, "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(&body);
            }
        });
        base
    }

    fn wait(m: &DownloadManager, id: &str) -> DownloadJob {
        for _ in 0..500 {
            let j = m.job(id).unwrap();
            if !j.status.is_running() {
                // The job thread saves the record right after the update.
                std::thread::sleep(Duration::from_millis(100));
                return j;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("download did not finish");
    }

    #[test]
    fn job_downloads_extracts_places_and_records() {
        let data = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        // md5 of b"color": the checksum is checked and passes.
        let md5 = { let d: Vec<u8> = md5::Digest::finalize(<md5::Md5 as md5::Digest>::new_with_prefix(b"color")).to_vec(); d.iter().map(|b| format!("{b:02x}")).collect::<String>() };
        let fake = Arc::new(Fake { base: serve(), calls: Mutex::new(Vec::new()), expire_first: true, checksum: Some(format!("MD5:{}", md5.to_uppercase())) });
        let m = DownloadManager::new(data.path());
        let spec = DownloadSpec {
            source: "Poly Haven".into(),
            detail: detail(),
            asset_id: "brick_wall_02".into(),
            file_options: Map::new(),
            destination: dest.path().to_path_buf(),
            provider_subfolders: true,
            asset_type_subfolders: true,
        };
        let id = m.submit(fake.clone(), spec.clone()).unwrap();
        let j = wait(&m, &id);
        assert_eq!(j.status, JobStatus::Downloaded, "{:?}", j.error);
        let folder = dest.path().join("Poly Haven").join("Textures").join("Brick Wall 02");
        assert_eq!(j.local_path.as_deref(), Some(folder.to_string_lossy().as_ref()));
        assert_eq!(j.file_names, ["x_diff_1k.jpg", "x_rough_1k.jpg"]);
        assert_eq!(std::fs::read(folder.join("x_diff_1k.jpg")).unwrap(), b"color");
        assert!(!folder.join("maps.zip").exists());
        assert_eq!((j.files_total, j.files_done, j.percent()), (2, 2, 100));
        // Default options were used and the expired url re-requested once.
        let calls = fake.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0], json!({"resolution": "1k", "file_type": "jpg"}));
        assert_eq!(m.prior_downloads("Poly Haven", "brick_wall_02").len(), 1);
        assert_eq!(m.last_used()["resolution"], "1k");

        // A second download gets " (2)"; a reload keeps both.
        let mut spec2 = spec;
        spec2.file_options = serde_json::from_value(json!({"resolution": "2k", "file_type": "jpg"})).unwrap();
        let id2 = m.submit(fake.clone(), spec2).unwrap();
        let j2 = wait(&m, &id2);
        assert!(j2.local_path.unwrap().ends_with("Brick Wall 02 (2)"));
        let again = DownloadManager::new(data.path());
        assert_eq!(again.prior_downloads("Poly Haven", "brick_wall_02").len(), 2);
        assert_eq!(again.last_used()["resolution"], "2k");
    }

    #[test]
    fn checksum_mismatch_fails_and_indexed_download_succeeds() {
        let data = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        let spec = DownloadSpec {
            source: "Poly Haven".into(),
            detail: detail(),
            asset_id: "brick_wall_02".into(),
            file_options: Map::new(),
            destination: dest.path().to_path_buf(),
            provider_subfolders: false,
            asset_type_subfolders: false,
        };
        let m = DownloadManager::new(data.path());
        let bad = Arc::new(Fake { base: serve(), calls: Mutex::new(Vec::new()), expire_first: false, checksum: Some("md5:00".into()) });
        let j = wait(&m, &m.submit(bad, spec.clone()).unwrap());
        assert_eq!(j.status, JobStatus::Failed);
        assert_eq!(j.error_code.as_deref(), Some("download_incomplete"));
        assert!(j.error.unwrap().contains("checksum mismatch"));
        assert!(std::fs::read_dir(dest.path()).unwrap().next().is_none());

        // An unknown algorithm is not checked; the job waits for the index.
        let odd = Arc::new(Fake { base: serve(), calls: Mutex::new(Vec::new()), expire_first: false, checksum: Some("crc32:1".into()) });
        let id = m.submit(odd, spec).unwrap();
        let j = wait(&m, &id);
        assert_eq!(j.status, JobStatus::Downloaded);
        assert!(!m.mark_succeeded(&id, Vec::new()));
        assert!(m.mark_succeeded(&id, vec![7]));
        assert!(!m.mark_detection_timeout(&id));
        let j = DownloadManager::new(data.path()).job(&id).unwrap();
        assert_eq!((j.status, j.asset_ids), (JobStatus::Succeeded, vec![7]));
        assert_eq!(m.prior_downloads("Poly Haven", "brick_wall_02").len(), 1);
    }

    #[test]
    fn failed_job_reports_and_cleans_staging() {
        let data = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        struct Bad;
        impl OnlineLibrary for Bad {
            fn libraries(&self) -> Result<Value, OnlineError> {
                Ok(Value::Null)
            }
            fn search(&self, _: &crate::OnlineSearchRequest) -> Result<Value, OnlineError> {
                Ok(Value::Null)
            }
            fn asset_details(&self, _: &str) -> Result<Value, OnlineError> {
                Ok(Value::Null)
            }
            fn download(&self, _: &OnlineDownloadRequest) -> Result<Value, OnlineError> {
                Ok(json!({"files": [{"name": "a.jpg", "url": "http://example.com/a.jpg"}]}))
            }
            fn thumbnail(&self, _: &str) -> Result<PathBuf, OnlineError> {
                Err(OnlineError::Unavailable)
            }
            fn is_enabled(&self) -> bool {
                true
            }
        }
        let m = DownloadManager::new(data.path());
        let spec = DownloadSpec {
            source: "ambientCG".into(),
            detail: json!({"name": "Wood 099"}),
            asset_id: "Wood099".into(),
            file_options: Map::new(),
            destination: dest.path().to_path_buf(),
            provider_subfolders: true,
            asset_type_subfolders: true,
        };
        let id = m.submit(Arc::new(Bad), spec).unwrap();
        let j = wait(&m, &id);
        assert_eq!(j.status, JobStatus::Failed);
        assert!(j.error.unwrap().contains("https"));
        assert!(!data.path().join("online_downloads").join(&id).exists());
        assert!(m.prior_downloads("ambientCG", "Wood099").is_empty());
    }

    #[test]
    fn unfinished_jobs_become_failed_on_load() {
        let data = tempfile::tempdir().unwrap();
        let job = DownloadJob {
            job_id: "j".into(),
            asset_id: "a".into(),
            asset_name: "A".into(),
            source: "Poliigon".into(),
            library_id: String::new(),
            asset_type: "texture".into(),
            status: JobStatus::Downloading,
            file_options: Map::new(),
            files_total: 1,
            files_done: 0,
            bytes_total: 0,
            bytes_done: 0,
            local_path: None,
            file_names: vec![],
            error: None,
            error_code: None,
            asset_ids: Vec::new(),
            downloaded_at: 0,
        };
        std::fs::write(data.path().join("online_downloads.json"), serde_json::to_vec(&vec![job]).unwrap()).unwrap();
        let m = DownloadManager::new(data.path());
        assert_eq!(m.job("j").unwrap().status, JobStatus::Failed);
    }
}
