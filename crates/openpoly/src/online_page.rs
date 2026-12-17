//! Online page: browse and text-search the online libraries. Sources are
//! Poliigon (anonymous API v2, `/online-libraries*`; downloads need a login),
//! Poly Haven and ambientCG (public APIs, `openpoly-online-public`; downloads
//! go into the first library folder under `Online Downloads/<source>`).
//! Clicking a card opens the asset's web page.
use gpui::{AnyElement, AnyView, AppContext, Context, Entity, IntoElement, ObjectFit, ParentElement, Styled, Task, Window, div, img, prelude::*, px};
use openpoly_online::{DownloadManager, DownloadSpec, FileOptionsModel, JobStatus, NullOnline, OnlineAsset, OnlineLibrary, OnlinePage, OnlineSearchRequest};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::tasks::ThumbState;
use crate::text_input::TextInput;
use crate::theme;
use crate::toast::ToastKind;
use crate::workspace::Workspace;

pub const ONLINE_PAGE_SIZE: u64 = 60;
/// Pointer travel (px, Manhattan) that turns a press on a card into a drag.
const ONLINE_DRAG_THRESHOLD: f32 = 6.;
const MAX_ONLINE_THUMB_WORKERS: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnlineSource {
    Poliigon,
    PolyHaven,
    AmbientCg,
}

impl OnlineSource {
    pub const ALL: [OnlineSource; 3] = [Self::Poliigon, Self::PolyHaven, Self::AmbientCg];

    pub fn label(self) -> &'static str {
        match self {
            Self::Poliigon => "Poliigon",
            Self::PolyHaven => "Poly Haven",
            Self::AmbientCg => "ambientCG",
        }
    }

}

/// The download options panel of one asset (`OnlineAssetDetailsViewer`).
pub struct OnlineDetail {
    pub asset: OnlineAsset,
    pub source: OnlineSource,
    pub detail: Option<Value>,
    pub model: FileOptionsModel,
    pub selection: Map<String, Value>,
    pub error: Option<String>,
    _task: Option<Task<()>>,
}

fn progress_bar(percent: u8) -> gpui::Div {
    div()
        .w(px(120.))
        .h(px(6.))
        .rounded(px(3.))
        .bg(theme::bg(theme::SURFACE_4))
        .child(div().h_full().rounded(px(3.)).w(px(120. * percent as f32 / 100.)).bg(theme::bg(theme::ACCENT)))
}

pub struct OnlineData {
    pub input: Entity<TextInput>,
    pub source: OnlineSource,
    /// (library_id, name, asset_count)
    pub libraries: Vec<(String, String, u64)>,
    pub libraries_loaded: bool,
    pub library: Option<String>,
    pub free_only: bool,
    pub assets: Vec<OnlineAsset>,
    pub total: u64,
    pub loading: bool,
    pub error: Option<String>,
    pub last_query: Option<String>,
    pub task: Option<Task<()>>,
    /// POLIIGON LOGIN PANEL MOUNT POINT: set this to the Poliigon login view
    /// (stream C, `online_login.rs`); it is shown above the filters while the
    /// Poliigon source is selected.
    pub poliigon_login_panel: Option<AnyView>,
    libs_task: Option<Task<()>>,
    polyhaven: Option<Arc<dyn OnlineLibrary>>,
    ambientcg: Option<Arc<dyn OnlineLibrary>>,
    downloading: HashSet<String>,
    downloads: Option<DownloadManager>,
    /// Assets dragged while their download ran; a toast says when they can be
    /// dragged into a DCC.
    pending_drags: HashSet<String>,
    /// Where an online card drag started (card index, position).
    drag_origin: Option<(usize, gpui::Point<gpui::Pixels>)>,
    /// The asset whose download options are open.
    pub detail: Option<OnlineDetail>,
    poll: Option<Task<()>>,
    thumbs: HashMap<String, ThumbState>,
    thumb_queue: Vec<(String, Arc<dyn OnlineLibrary>)>,
    thumb_active: usize,
}

impl OnlineData {
    pub fn new(input: Entity<TextInput>) -> Self {
        Self {
            input,
            source: OnlineSource::Poliigon,
            libraries: Vec::new(),
            libraries_loaded: false,
            library: None,
            free_only: false,
            assets: Vec::new(),
            total: 0,
            loading: false,
            error: None,
            last_query: None,
            task: None,
            poliigon_login_panel: None,
            libs_task: None,
            polyhaven: None,
            ambientcg: None,
            downloading: HashSet::new(),
            downloads: None,
            pending_drags: HashSet::new(),
            drag_origin: None,
            detail: None,
            poll: None,
            thumbs: HashMap::new(),
            thumb_queue: Vec::new(),
            thumb_active: 0,
        }
    }
}

/// The indexed assets in a download folder (and below), the one a drag
/// imports first (`PRIOR_DOWNLOAD_TYPE_ORDER`: model, project, material,
/// HDRI, image). Empty until the index lists the folder. Blocks.
fn indexed_assets(backend: &openpoly_server::Backend, folder: &str) -> Vec<i64> {
    let req = openpoly_server::AssetsRequest { folder_path: Some(folder.to_string()), assets_per_page: 100, ..Default::default() };
    let Ok(page) = backend.asset_page(&req) else { return Vec::new() };
    let mut assets = page.assets;
    let rank = |t: &str| ["model", "project", "material", "hdri"].iter().position(|k| t.to_lowercase().contains(k)).unwrap_or(4);
    assets.sort_by_key(|a| rank(&format!("{:?}", a.asset_type)));
    assets.into_iter().map(|a| a.id).collect()
}

fn public_source(r: Result<impl OnlineLibrary + 'static, openpoly_online::OnlineError>, name: &str) -> Arc<dyn OnlineLibrary> {
    match r {
        Ok(o) => Arc::new(o),
        Err(err) => {
            tracing::warn!("{name} unavailable: {err}");
            Arc::new(NullOnline)
        }
    }
}

impl Workspace {
    /// The client of the selected source (public ones are built on first use).
    fn online_source(&mut self) -> Arc<dyn OnlineLibrary> {
        let cache = self.backend.paths().cache.clone();
        match self.online.source {
            OnlineSource::Poliigon => self.backend.online(),
            OnlineSource::PolyHaven => self
                .online
                .polyhaven
                .get_or_insert_with(|| public_source(openpoly_online_public::PolyHavenOnline::new(&cache), "Poly Haven"))
                .clone(),
            OnlineSource::AmbientCg => self
                .online
                .ambientcg
                .get_or_insert_with(|| public_source(openpoly_online_public::AmbientCgOnline::new(&cache), "ambientCG"))
                .clone(),
        }
    }

    pub fn set_online_source(&mut self, source: OnlineSource, cx: &mut Context<Self>) {
        if self.online.source == source {
            return;
        }
        let o = &mut self.online;
        o.source = source;
        o.libraries.clear();
        o.libraries_loaded = false;
        o.libs_task = None;
        o.library = None;
        o.assets.clear();
        o.total = 0;
        o.error = None;
        o.last_query = None;
        o.task = None;
        self.open_online(cx);
        cx.notify();
    }

    /// First visit: load the library list and the first browse page.
    pub fn open_online(&mut self, cx: &mut Context<Self>) {
        if !self.backend.online().is_enabled() {
            return;
        }
        if self.online.poliigon_login_panel.is_none() {
            let online = self.backend.online();
            let login = cx.new(|cx| crate::online_login::OnlineLogin::new(online, cx));
            self.online.poliigon_login_panel = Some(login.into());
        }
        if !self.online.libraries_loaded && self.online.libs_task.is_none() {
            let online = self.online_source();
            self.online.libs_task = Some(cx.spawn(async move |this, cx| {
                let r = cx.background_spawn(async move { online.libraries() }).await;
                let _ = this.update(cx, |this, cx| {
                    this.online.libs_task = None;
                    if let Ok(v) = r {
                        this.online.libraries_loaded = true;
                        this.online.libraries = v
                            .get("data")
                            .and_then(Value::as_array)
                            .map(|d| {
                                d.iter()
                                    .filter_map(|l| {
                                        Some((
                                            l.get("library_id")?.as_str()?.to_string(),
                                            l.get("name").and_then(Value::as_str).unwrap_or_default().to_string(),
                                            l.get("asset_count").and_then(Value::as_u64).unwrap_or(0),
                                        ))
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                    }
                    cx.notify();
                });
            }));
        }
        if self.online.last_query.is_none() {
            let q = self.online.input.read(cx).text();
            self.run_online_search(q, false, false, cx);
        }
    }

    /// Latest request wins. `more` appends the next page.
    pub fn run_online_search(&mut self, query: String, force: bool, more: bool, cx: &mut Context<Self>) {
        let query = query.trim().to_string();
        if !force && !more && self.online.last_query.as_deref() == Some(query.as_str()) {
            return;
        }
        self.online.last_query = Some(query.clone());
        self.online.loading = true;
        self.online.error = None;
        let req = OnlineSearchRequest {
            query: Some(query.clone()).filter(|q| !q.is_empty()),
            library_id: self.online.library.iter().cloned().collect(),
            is_free: self.online.free_only.then_some(true),
            offset: Some(if more { self.online.assets.len() as u64 } else { 0 }),
            limit: Some(ONLINE_PAGE_SIZE),
            ..Default::default()
        };
        let online = self.online_source();
        let delay = if force || more || query.is_empty() { 0 } else { 350 };
        self.online.task = Some(cx.spawn(async move |this, cx| {
            if delay > 0 {
                cx.background_executor().timer(Duration::from_millis(delay)).await;
            }
            let r = cx.background_spawn(async move { online.search(&req) }).await;
            let _ = this.update(cx, |this, cx| {
                this.online.loading = false;
                match r {
                    Ok(v) => {
                        let page = OnlinePage::from_json(&v, theme::CARD_IMAGE as u64);
                        if more {
                            this.online.assets.extend(page.assets);
                        } else {
                            this.online.assets = page.assets;
                        }
                        this.online.total = page.total;
                    }
                    Err(err) => this.online.error = Some(err.to_string()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// `<first library folder>/Online Downloads`; each download goes into
    /// `<source>/<Textures|Models|HDRIs>/<name>` below it
    /// (`provider_subfolders`, `asset_type_subfolders`).
    fn online_download_dir(&self) -> Option<PathBuf> {
        let root = self.dirs.iter().find(|d| d.parent_id.is_none())?;
        Some(PathBuf::from(&root.absolute_path).join("Online Downloads"))
    }

    /// The client names of the connected DCC sessions (`_connected_dccs`).
    fn connected_client_names(&self) -> Vec<String> {
        self.connected.iter().map(|(_, name)| name.clone()).collect()
    }

    /// A drag on an online card (`drag while downloading`): an indexed
    /// download drags its first asset's files out like a local card; one
    /// still downloading or waiting for the index is remembered and a toast
    /// says when it is ready; one never downloaded starts a quick download.
    fn drag_online_asset(&mut self, asset: &OnlineAsset, cx: &mut Context<Self>) {
        let mgr = self.online_downloads();
        let label = self.online.source.label();
        let jobs: Vec<_> = mgr.jobs().into_iter().filter(|j| j.source == label && j.asset_id == asset.asset_id).collect();
        let indexed = jobs.iter().find(|j| j.status == JobStatus::Succeeded && j.local_path.as_deref().is_some_and(|p| std::path::Path::new(p).is_dir()));
        if let Some(&id) = indexed.and_then(|j| j.asset_ids.first()) {
            // DRAG-OUT HOOK: the local card drag (stream DND owns it).
            self.start_drag_out(id, String::new(), cx);
            return;
        }
        self.online.pending_drags.insert(asset.asset_id.clone());
        if jobs.iter().any(|j| j.status.is_running() || j.status == JobStatus::Downloaded) {
            self.toast(ToastKind::Info, format!("{} is still downloading; drag it again once it is in your library.", asset.name), cx);
        } else {
            self.toast(ToastKind::Info, format!("Downloading {}; drag it again once it is in your library.", asset.name), cx);
            self.download_online_asset(asset, Map::new(), None, cx);
        }
    }

    fn online_downloads(&mut self) -> DownloadManager {
        let data = self.backend.paths().data.clone();
        self.online.downloads.get_or_insert_with(|| DownloadManager::new(&data)).clone()
    }

    /// Opens the download options of `asset` (fetches its detail).
    pub fn open_online_detail(&mut self, asset: &OnlineAsset, cx: &mut Context<Self>) {
        let online = self.online_source();
        let id = asset.asset_id.clone();
        let mgr = self.online_downloads();
        let task = cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { online.asset_details(&id) }).await;
            let _ = this.update(cx, |this, cx| {
                let clients = this.connected_client_names();
                if let Some(d) = this.online.detail.as_mut() {
                    match r {
                        Ok(v) => {
                            d.model = FileOptionsModel::from_detail(&v);
                            d.selection = mgr.default_options_for(&v, &clients);
                            d.detail = Some(v);
                        }
                        Err(err) => d.error = Some(err.to_string()),
                    }
                }
                cx.notify();
            });
        });
        self.online.detail = Some(OnlineDetail {
            asset: asset.clone(),
            source: self.online.source,
            detail: None,
            model: FileOptionsModel::default(),
            selection: Map::new(),
            error: None,
            _task: Some(task),
        });
        cx.notify();
    }

    /// Queues a download. Empty `options` means the picked defaults (quick
    /// download from the card).
    fn download_online_asset(&mut self, asset: &OnlineAsset, options: Map<String, Value>, detail: Option<Value>, cx: &mut Context<Self>) {
        let source = self.online.source;
        let mgr = self.online_downloads();
        if mgr.running(source.label(), &asset.asset_id).is_some() || self.online.downloading.contains(&asset.asset_id) {
            return;
        }
        let Some(dest) = self.online_download_dir() else {
            self.toast(ToastKind::Error, "Add a library folder first; online downloads are saved inside it.", cx);
            return;
        };
        let online = self.online_source();
        if source == OnlineSource::Poliigon && !online.account_status().logged_in {
            self.toast(ToastKind::Error, "Log in to Poliigon to download its assets.", cx);
            return;
        }
        let id = asset.asset_id.clone();
        let name = asset.name.clone();
        let clients = self.connected_client_names();
        let options = if options.is_empty() { None } else { Some(options) };
        self.online.downloading.insert(id.clone());
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    let detail = match detail {
                        Some(d) => d,
                        None => online.asset_details(&id)?,
                    };
                    // Quick download: the defaults for the connected DCCs.
                    let file_options = options.unwrap_or_else(|| mgr.default_options_for(&detail, &clients));
                    let spec = DownloadSpec {
                        source: source.label().into(),
                        detail,
                        asset_id: id,
                        file_options,
                        destination: dest,
                        provider_subfolders: true,
                        asset_type_subfolders: true,
                    };
                    mgr.submit(online, spec)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.online.downloading.clear();
                if let Err(err) = r {
                    this.toast(ToastKind::Error, format!("Download of {name} failed: {err}"), cx);
                }
                this.poll_online_downloads(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Repaints while downloads run; toasts each one that finishes.
    fn poll_online_downloads(&mut self, cx: &mut Context<Self>) {
        if self.online.poll.is_some() {
            return;
        }
        let mgr = self.online_downloads();
        let backend = self.backend.clone();
        self.online.poll = Some(cx.spawn(async move |this, cx| {
            let mut running: Vec<String> = mgr.jobs().iter().filter(|j| j.status.is_running()).map(|j| j.job_id.clone()).collect();
            // Placed downloads waiting for the index, with when they were placed
            // (`_mark_succeeded_if_usable` / `_mark_failed_if_still_downloaded`).
            let mut waiting: Vec<(String, std::time::Instant)> = Vec::new();
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let mut done = Vec::new();
                running.retain(|id| match mgr.job(id) {
                    Some(j) if !j.status.is_running() => {
                        if j.status == JobStatus::Downloaded {
                            waiting.push((j.job_id.clone(), std::time::Instant::now()));
                            // Ask the index to pick the new folder up now.
                            let b = backend.clone();
                            cx.background_spawn(async move { b.detect_changes() }).detach();
                        }
                        done.push(j);
                        false
                    }
                    _ => true,
                });
                for j in mgr.jobs().iter().filter(|j| j.status.is_running()) {
                    if !running.contains(&j.job_id) {
                        running.push(j.job_id.clone());
                    }
                }
                if !waiting.is_empty() {
                    let (b, m, w) = (backend.clone(), mgr.clone(), waiting.clone());
                    let finished: Vec<openpoly_online::DownloadJob> = cx
                        .background_spawn(async move {
                            let mut out = Vec::new();
                            for (id, since) in w {
                                let Some(j) = m.job(&id) else { continue };
                                let ids = j.local_path.as_deref().map(|p| indexed_assets(&b, p)).unwrap_or_default();
                                if m.mark_succeeded(&id, ids) || (since.elapsed() >= openpoly_online::DETECTION_TIMEOUT && m.mark_detection_timeout(&id)) {
                                    out.extend(m.job(&id));
                                } else if m.job(&id).is_some_and(|j| j.status != JobStatus::Downloaded) {
                                    out.extend(m.job(&id));
                                }
                            }
                            out
                        })
                        .await;
                    waiting.retain(|(id, _)| !finished.iter().any(|j| &j.job_id == id));
                    done.extend(finished);
                }
                let stop = running.is_empty() && waiting.is_empty();
                let ok = this.update(cx, |this, cx| {
                    for j in done {
                        match j.status {
                            JobStatus::Downloaded => this.toast(ToastKind::Info, format!("Downloaded {} to {}; waiting for the index", j.asset_name, j.local_path.unwrap_or_default()), cx),
                            JobStatus::Succeeded => {
                                let ready = if this.online.pending_drags.remove(&j.asset_id) { " It is ready to drag into your software." } else { "" };
                                this.toast(ToastKind::Info, format!("{} is in your library.{ready}", j.asset_name), cx)
                            }
                            _ => this.toast(ToastKind::Error, format!("Download of {} failed: {}", j.asset_name, j.error.unwrap_or_default()), cx),
                        }
                    }
                    if stop {
                        this.online.poll = None;
                    }
                    cx.notify();
                });
                if stop || ok.is_err() {
                    break;
                }
            }
        }));
    }

    fn render_online_detail(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let d = self.online.detail.as_ref()?;
        if d.source != self.online.source {
            return None;
        }
        let mgr = self.online_downloads();
        let d = self.online.detail.as_ref()?;
        let job = mgr.running(d.source.label(), &d.asset.asset_id).or_else(|| mgr.jobs().into_iter().find(|j| j.source == d.source.label() && j.asset_id == d.asset.asset_id));
        let mut col = div().flex().flex_col().gap(px(6.)).p(px(10.)).rounded(px(10.)).bg(theme::bg(theme::SURFACE_2)).text_size(px(12.));
        let mut head = div().flex().flex_row().gap(px(8.)).items_center().child(div().text_size(px(14.)).text_color(theme::text()).child(d.asset.name.clone()));
        if let Some(u) = d.asset.asset_url.clone() {
            head = head.child(div().id("online-detail-web").cursor_pointer().px(px(8.)).rounded(px(6.)).bg(theme::bg(theme::SURFACE_3)).child("Open on web").on_click(move |_, _, cx| cx.open_url(&u)));
        }
        head = head.child(
            div().id("online-detail-close").cursor_pointer().px(px(8.)).rounded(px(6.)).bg(theme::bg(theme::SURFACE_3)).child("Close").on_click(cx.listener(|this, _, _, cx| {
                this.online.detail = None;
                cx.notify();
            })),
        );
        col = col.child(head);
        if let Some(err) = &d.error {
            col = col.child(div().text_color(theme::error_text()).child(err.clone()));
        } else if d.detail.is_none() {
            col = col.child(div().text_color(theme::text_tertiary()).child("Loading download options…"));
        }
        for (gi, g) in d.model.groups.iter().enumerate() {
            let disabled = d.model.disabled(gi, &d.selection);
            let mut pills = div().flex().flex_row().flex_wrap().gap(px(4.));
            for (vi, v) in g.values.iter().enumerate() {
                let selected = d.selection.get(&g.group) == Some(&v.id);
                let off = disabled.contains(&v.id);
                let id = v.id.clone();
                pills = pills.child(
                    div()
                        .id(gpui::SharedString::from(format!("online-opt-{gi}-{vi}")))
                        .px(px(10.))
                        .py(px(2.))
                        .rounded(px(10.))
                        .cursor_pointer()
                        .bg(theme::bg(if selected { theme::ACCENT } else { theme::SURFACE_3 }))
                        .text_color(if off { theme::text_tertiary() } else { theme::text() })
                        .child(v.label.clone())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(d) = this.online.detail.as_mut() {
                                d.selection = d.model.select(&d.selection, gi, &id);
                            }
                            cx.notify();
                        })),
                );
            }
            col = col.child(div().flex().flex_row().gap(px(8.)).items_center().child(div().w(px(80.)).text_color(theme::text_tertiary()).child(g.label.clone())).child(pills));
        }
        let mut foot = div().flex().flex_row().gap(px(8.)).items_center();
        match &job {
            Some(j) if j.status.is_running() => {
                foot = foot.child(progress_bar(j.percent())).child(format!("Downloading… {}% ({} of {} files)", j.percent(), j.files_done, j.files_total));
            }
            _ => {
                let ready = d.detail.is_some();
                foot = foot.child(
                    div()
                        .id("online-detail-download")
                        .px(px(14.))
                        .py(px(4.))
                        .rounded(px(8.))
                        .cursor_pointer()
                        .bg(theme::bg(if ready { theme::ACCENT } else { theme::SURFACE_4 }))
                        .child("Download")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let Some(d) = this.online.detail.as_ref() else { return };
                            let Some(detail) = d.detail.clone() else { return };
                            let (asset, sel) = (d.asset.clone(), d.selection.clone());
                            this.download_online_asset(&asset, sel, Some(detail), cx);
                        })),
                );
                if let Some(j) = job {
                    let msg = match j.status {
                        JobStatus::Downloaded => format!("Downloaded to {}; waiting for the index", j.local_path.unwrap_or_default()),
                        JobStatus::Succeeded => format!("In your library at {}", j.local_path.unwrap_or_default()),
                        _ => format!("Last download failed: {}", j.error.unwrap_or_default()),
                    };
                    foot = foot.child(div().text_color(theme::text_secondary()).child(msg));
                }
            }
        }
        Some(col.child(foot).into_any_element())
    }
    fn online_thumb(&mut self, url: &str, cx: &mut Context<Self>) -> ThumbState {
        if let Some(s) = self.online.thumbs.get(url) {
            return s.clone();
        }
        self.online.thumbs.insert(url.to_string(), ThumbState::Pending);
        let online = self.online_source();
        self.online.thumb_queue.push((url.to_string(), online));
        self.pump_online_thumbs(cx);
        ThumbState::Pending
    }

    fn pump_online_thumbs(&mut self, cx: &mut Context<Self>) {
        while self.online.thumb_active < MAX_ONLINE_THUMB_WORKERS {
            let Some((url, online)) = self.online.thumb_queue.pop() else { break };
            self.online.thumb_active += 1;
            let u = url.clone();
            let task = cx.background_spawn(async move { online.thumbnail(&u) });
            cx.spawn(async move |this, cx| {
                let r = task.await;
                let _ = this.update(cx, |this, cx| {
                    this.online.thumb_active -= 1;
                    let state = match r {
                        Ok(p) => ThumbState::Ready(p),
                        Err(err) => {
                            tracing::debug!("online preview failed for {url}: {err}");
                            ThumbState::Failed
                        }
                    };
                    this.online.thumbs.insert(url, state);
                    this.pump_online_thumbs(cx);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    fn online_chip(&self, id: &'static str, label: String, active: bool, cx: &mut Context<Self>, f: impl Fn(&mut Self, &mut Context<Self>) + 'static) -> AnyElement {
        div()
            .id(gpui::SharedString::from(format!("online-chip-{id}-{label}")))
            .px(px(12.))
            .py(px(4.))
            .rounded(px(14.))
            .cursor_pointer()
            .bg(theme::bg(if active { theme::ACCENT } else { theme::SURFACE_3 }))
            .text_size(px(12.))
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| f(this, cx)))
            .into_any_element()
    }

    fn render_online_card(&mut self, i: usize, asset: &OnlineAsset, cx: &mut Context<Self>) -> AnyElement {
        let side = theme::CARD_IMAGE;
        let thumb = match asset.thumbnail_url.as_deref().map(|u| self.online_thumb(u, cx)) {
            Some(ThumbState::Ready(path)) => img(path).size(px(side)).rounded(px(10.)).object_fit(ObjectFit::Cover).into_any_element(),
            _ => div().size(px(side)).rounded(px(10.)).bg(theme::bg(theme::SURFACE_3)).into_any_element(),
        };
        let library = self
            .online
            .libraries
            .iter()
            .find(|l| l.0 == asset.library_id)
            .map(|l| l.1.clone())
            .unwrap_or_else(|| asset.library_id.clone());
        let mut badges = div().flex().flex_row().gap(px(4.)).text_size(px(11.)).text_color(theme::text_secondary());
        for b in [library, asset.polydex_asset_type.clone()].into_iter().filter(|s| !s.is_empty()) {
            badges = badges.child(div().px(px(6.)).py(px(1.)).rounded(px(6.)).bg(theme::bg(theme::SURFACE_4)).child(b));
        }
        if asset.is_free {
            badges = badges.child(div().px(px(6.)).py(px(1.)).rounded(px(6.)).bg(theme::bg(theme::ACCENT)).text_color(theme::text()).child("Free"));
        }
        let mgr = self.online_downloads();
        let label = self.online.source.label();
        let running = mgr.running(label, &asset.asset_id);
        if running.is_none() {
            let prior = mgr.prior_downloads(label, &asset.asset_id);
            if let Some(j) = prior.first() {
                let text = if j.status == JobStatus::Succeeded { "In library" } else { "Indexing…" };
                badges = badges.child(div().px(px(6.)).py(px(1.)).rounded(px(6.)).bg(theme::bg(theme::SURFACE_4)).child(text));
            }
        }
        let download = {
            let busy = running.is_some() || self.online.downloading.contains(&asset.asset_id);
            let busy_label = running.as_ref().map(|j| format!("{}%", j.percent())).unwrap_or_else(|| "…".into());
            let a = asset.clone();
            div()
                .id(("online-download", i))
                .flex_none()
                .px(px(8.))
                .py(px(1.))
                .rounded(px(6.))
                .text_size(px(11.))
                .cursor_pointer()
                .bg(theme::bg(if busy { theme::SURFACE_4 } else { theme::ACCENT }))
                .child(if busy { busy_label } else { "Download".to_string() })
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.download_online_asset(&a, Map::new(), None, cx);
                }))
        };
        let open = asset.clone();
        let dragged = asset.clone();
        div()
            .id(("online-card", i))
            .w(px(theme::CARD_WIDTH))
            .h(px(theme::ROW_HEIGHT - 8.))
            .p(px(8.))
            .rounded(px(12.))
            .bg(theme::bg(theme::SURFACE_1))
            .hover(|s| s.bg(theme::hover()))
            .cursor_pointer()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(thumb)
            .child(div().flex().flex_row().justify_between().items_center().gap(px(4.)).child(badges).child(download))
            .child(div().overflow_hidden().text_ellipsis().whitespace_nowrap().child(asset.name.clone()))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, _, _| this.online.drag_origin = Some((i, ev.position))),
            )
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(|this, _: &gpui::MouseUpEvent, _, _| this.online.drag_origin = None))
            .on_mouse_move(cx.listener(move |this, ev: &gpui::MouseMoveEvent, _, cx| {
                let Some((origin_i, origin)) = this.online.drag_origin else { return };
                if origin_i != i || ev.pressed_button != Some(gpui::MouseButton::Left) {
                    return;
                }
                let d = ev.position - origin;
                if f32::from(d.x).abs() + f32::from(d.y).abs() >= ONLINE_DRAG_THRESHOLD {
                    this.online.drag_origin = None;
                    this.drag_online_asset(&dragged, cx);
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.open_online_detail(&open, cx)))
            .into_any_element()
    }

    pub fn render_online_page(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if !self.backend.online().is_enabled() {
            return crate::stub_pages::online_disabled_page();
        }
        let source = self.online.source;
        let mut sources = div().flex().flex_row().gap(px(6.));
        for s in OnlineSource::ALL {
            sources = sources.child(self.online_chip("source", s.label().into(), s == source, cx, move |this, cx| this.set_online_source(s, cx)));
        }
        let mut chips = div().flex().flex_row().flex_wrap().gap(px(6.));
        let current = self.online.library.clone();
        chips = chips.child(self.online_chip("lib", "All libraries".into(), current.is_none(), cx, |this, cx| {
            this.online.library = None;
            let q = this.online.input.read(cx).text();
            this.run_online_search(q, true, false, cx);
        }));
        for (id, name, count) in self.online.libraries.clone() {
            let active = current.as_deref() == Some(id.as_str());
            chips = chips.child(self.online_chip("lib", format!("{name} ({count})"), active, cx, move |this, cx| {
                this.online.library = Some(id.clone());
                let q = this.online.input.read(cx).text();
                this.run_online_search(q, true, false, cx);
            }));
        }
        if source == OnlineSource::Poliigon {
            chips = chips.child(self.online_chip("free", "Free only".into(), self.online.free_only, cx, |this, cx| {
                this.online.free_only = !this.online.free_only;
                let q = this.online.input.read(cx).text();
                this.run_online_search(q, true, false, cx);
            }));
        }
        let header = if let Some(err) = &self.online.error {
            format!("Online library error: {err}")
        } else if self.online.loading {
            "Loading…".to_string()
        } else {
            let to = self.online_download_dir().map(|d| d.display().to_string()).unwrap_or_else(|| "your first library folder (add one first)".into());
            let login = if source == OnlineSource::Poliigon { " Poliigon downloads need a login." } else { "" };
            format!(
                "{} of {} asset(s). Click a card to pick resolution and format; Download saves into {to}.{login}",
                self.online.assets.len(),
                self.online.total
            )
        };
        let detail_panel = self.render_online_detail(cx);
        // POLIIGON LOGIN PANEL MOUNT POINT (see `OnlineData::poliigon_login_panel`).
        let login_panel = (source == OnlineSource::Poliigon).then(|| self.online.poliigon_login_panel.clone()).flatten();
        let assets = self.online.assets.clone();
        let cards: Vec<AnyElement> = assets.iter().enumerate().map(|(i, a)| self.render_online_card(i, a, cx)).collect();
        let more = (!self.online.loading && (self.online.assets.len() as u64) < self.online.total).then(|| {
            div()
                .id("online-more")
                .w_full()
                .p(px(12.))
                .flex()
                .justify_center()
                .child(
                    div()
                        .px(px(20.))
                        .py(px(8.))
                        .rounded(px(18.))
                        .bg(theme::bg(theme::SURFACE_3))
                        .cursor_pointer()
                        .child("Load more"),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    let q = this.online.input.read(cx).text();
                    this.run_online_search(q, false, true, cx);
                }))
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .p(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(theme::border())
                    .child(sources)
                    .children(login_panel)
                    .child(self.online.input.clone())
                    .child(chips)
                    .children(detail_panel)
                    .child(div().text_size(px(12.)).text_color(if self.online.error.is_some() { theme::error_text() } else { theme::text_tertiary() }).child(header)),
            )
            .child(
                div()
                    .id("online-results")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(8.))
                    .child(div().flex().flex_row().flex_wrap().gap(px(theme::CARD_GAP)).children(cards))
                    .children(more),
            )
            .into_any_element()
    }
}
