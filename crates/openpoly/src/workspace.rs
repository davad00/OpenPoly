//! Root view: top bar, sidebar, page stack, overlays (context menu, rename,
//! settings, preview) and toasts. Also dispatches backend events.

use gpui::{
    AnyElement, Context, Entity, ExternalPaths, FocusHandle, Focusable, IntoElement, ParentElement, Render, Styled,
    Task, Window, div, prelude::*, px,
};
use openpoly_core::{AssetType, BackendEvent, Directory};
use openpoly_fileops::FileClipboard;
use openpoly_search::SearchEntry;
use openpoly_server::{Backend, ServerHandle};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::Startup;
use crate::asset_grid::GridData;
use crate::context_menu::ContextMenu;
use crate::details_panel::Details;
use crate::rename_dialog::RenameDialog;
use crate::search_page::SearchData;
use crate::settings_modal::SettingsData;
use crate::state::{AppState, Tab};
use crate::tasks::ThumbLoader;
use crate::text_input::{TextInput, TextInputEvent};
use crate::theme;
use crate::toast::Toast;

/// Per-type fallback icons, converted to PNG on disk at startup.
#[derive(Debug, Clone, Default)]
pub struct FallbackIcons(HashMap<&'static str, PathBuf>);

impl FallbackIcons {
    pub fn create(dir: &Path) -> Self {
        let mut map = HashMap::new();
        for t in [AssetType::Model, AssetType::Material, AssetType::Hdri, AssetType::Image, AssetType::Unknown, AssetType::Project]
        {
            let png = dir.join(format!("fallback_{}.png", t.name().to_lowercase()));
            if !png.is_file() {
                match openpoly_thumbs::fallback_icon_path(dir, t)
                    .map_err(|e| e.to_string())
                    .and_then(|webp| openpoly_thumbs::cache::make_thumbnail(&webp, 256).map_err(|e| e.to_string()))
                    .and_then(|img| img.save(&png).map_err(|e| e.to_string()))
                {
                    Ok(()) => {}
                    Err(err) => {
                        tracing::warn!("fallback icon for {t:?}: {err}");
                        continue;
                    }
                }
            }
            map.insert(t.name(), png);
        }
        Self(map)
    }
    pub fn get(&self, t: AssetType) -> Option<PathBuf> {
        self.0.get(t.name()).or_else(|| self.0.get(AssetType::Unknown.name())).cloned()
    }
}

pub struct Workspace {
    pub backend: Backend,
    pub _server: Option<ServerHandle>,
    pub focus: FocusHandle,
    pub state: AppState,
    pub banner: Option<String>,
    pub busy: bool,
    pub fallback: FallbackIcons,

    // navigation tree
    pub dirs: Vec<Directory>,
    pub dirs_loaded: bool,
    pub counts: HashMap<String, u64>,
    pub expanded: HashSet<i64>,
    pub dirs_task: Option<Task<()>>,

    pub grid: GridData,
    pub thumbs: ThumbLoader,
    pub details: Option<Details>,
    pub details_task: Option<Task<()>>,
    pub search: SearchData,
    pub online: crate::online_page::OnlineData,
    pub history: Vec<SearchEntry>,
    pub folder_input: Entity<TextInput>,

    pub toasts: Vec<Toast>,
    pub next_toast: u64,
    pub context_menu: Option<ContextMenu>,
    pub rename: Option<RenameDialog>,
    pub preview: Option<i64>,
    pub viewer: Option<crate::viewer3d::Viewer3d>,
    pub settings: Option<SettingsData>,
    pub clipboard: Option<FileClipboard>,
    pub connected: Vec<(String, String)>,
    pub dcc_popup: Option<crate::dcc_popup::DccPopup>,
    /// Card pressed with the left button and where: a move past the drag
    /// threshold starts an OLE drag-out of the asset's files.
    pub drag_origin: Option<(i64, gpui::Point<gpui::Pixels>)>,

    // Create, Cloud Sync and Team pages (see extra_pages.rs)
    pub create_mode: crate::state::CreateMode,
    pub create_texture: Entity<crate::create_texture_page::CreateTexturePage>,
    pub create_model: crate::create_model_page::CreateModelData,
    pub create_model_input: Entity<TextInput>,
    pub create_model_timer: Option<Task<()>>,
    pub sync: crate::sync_page::SyncPageData,
    pub sync_task: Option<Task<()>>,
    pub team: crate::team_page::TeamPageData,
    pub team_task: Option<Task<()>>,

    refresh_task: Option<Task<()>>,
    _events: Task<()>,
    _subscriptions: Vec<gpui::Subscription>,
}

impl Workspace {
    pub fn new(s: Startup, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let rx = crate::bridge::start(&s.backend);
        let events = cx.spawn_in(window, async move |this, cx| {
            while let Ok(ev) = rx.recv().await {
                if this.update_in(cx, |this, window, cx| this.on_backend_event(ev, window, cx)).is_err() {
                    break;
                }
            }
        });
        let folder_input = cx.new(|cx| TextInput::new("Search this folder", cx));
        let search_input = cx.new(|cx| TextInput::new("Search all your assets", cx));
        let online_input = cx.new(|cx| TextInput::new("Search the online libraries", cx));
        let create_model_input = cx.new(|cx| TextInput::new("Describe a model, e.g. wooden barrel", cx));
        let created_dir = Self::created_dir();
        let create_texture = cx.new(|cx| crate::create_texture_page::CreateTexturePage::new(created_dir.clone(), cx));
        let subs = vec![
            cx.subscribe(&folder_input, |this: &mut Self, input, ev: &TextInputEvent, cx| match ev {
                TextInputEvent::Changed => {
                    let text = input.read(cx).text();
                    if text != this.state.folder_query {
                        this.state.folder_query = text;
                        this.reload_grid(cx);
                    }
                }
                TextInputEvent::Submitted | TextInputEvent::Cancelled => {}
            }),
            cx.subscribe(&search_input, |this: &mut Self, input, ev: &TextInputEvent, cx| match ev {
                TextInputEvent::Changed => {
                    let text = input.read(cx).text();
                    this.run_search(text, false, cx);
                }
                TextInputEvent::Submitted => {
                    let text = input.read(cx).text();
                    this.run_search(text, true, cx);
                }
                TextInputEvent::Cancelled => {}
            }),
            cx.subscribe(&online_input, |this: &mut Self, input, ev: &TextInputEvent, cx| match ev {
                TextInputEvent::Changed => {
                    let text = input.read(cx).text();
                    this.run_online_search(text, false, false, cx);
                }
                TextInputEvent::Submitted => {
                    let text = input.read(cx).text();
                    this.run_online_search(text, true, false, cx);
                }
                TextInputEvent::Cancelled => {}
            }),
            cx.subscribe(&create_model_input, |this: &mut Self, _, ev: &TextInputEvent, cx| {
                if matches!(ev, TextInputEvent::Submitted) {
                    this.create_model_start(cx);
                    cx.notify();
                }
            }),
            cx.subscribe(&create_texture, |this: &mut Self, _, _: &crate::create_texture_page::TextureGenerated, cx| {
                this.index_created(cx);
            }),
        ];
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let data_dir = s.backend.paths().data.clone();
        let mut this = Self {
            backend: s.backend,
            _server: s.server,
            focus,
            state: AppState::default(),
            banner: s.banner,
            busy: false,
            fallback: s.fallback_icons,
            dirs: Vec::new(),
            dirs_loaded: false,
            counts: HashMap::new(),
            expanded: HashSet::new(),
            dirs_task: None,
            grid: GridData::default(),
            thumbs: ThumbLoader::default(),
            details: None,
            details_task: None,
            search: SearchData::new(search_input),
            online: crate::online_page::OnlineData::new(online_input),
            history: Vec::new(),
            folder_input,
            toasts: Vec::new(),
            next_toast: 0,
            context_menu: None,
            rename: None,
            preview: None,
            drag_origin: None,
            viewer: None,
            settings: None,
            clipboard: None,
            connected: Vec::new(),
            dcc_popup: None,
            create_mode: crate::state::CreateMode::Texture,
            create_texture,
            create_model: crate::create_model_page::CreateModelData::new(Some(created_dir)),
            create_model_input,
            create_model_timer: None,
            sync: crate::sync_page::SyncPageData::load(&data_dir),
            sync_task: None,
            team: Default::default(),
            team_task: None,
            refresh_task: None,
            _events: events,
            _subscriptions: subs,
        };
        this.reload_dirs(cx);
        this.reload_grid(cx);
        this.reload_history(cx);
        this
    }

    pub fn on_backend_event(&mut self, ev: BackendEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            BackendEvent::DirectoryAdded { .. }
            | BackendEvent::DirectoryChanged { .. }
            | BackendEvent::DirectoryRemoved { .. }
            | BackendEvent::DirectoryProgressUpdated { .. }
            | BackendEvent::PreviewGenerated { .. } => self.schedule_refresh(cx),
            BackendEvent::DirectoryError { path, message, .. } => {
                self.error(format!("Could not index {path}: {message}"), cx);
                self.schedule_refresh(cx);
            }
            BackendEvent::EngineStatusChanged { busy } => {
                self.busy = busy;
                self.schedule_refresh(cx);
            }
            BackendEvent::SoftwareConnected { session_id, client_name } => {
                self.info(format!("{client_name} connected"), cx);
                self.connected.push((session_id, client_name));
                self.reload_dcc(cx);
            }
            BackendEvent::SoftwareDisconnected { session_id, client_name } => {
                self.info(format!("{client_name} disconnected"), cx);
                self.connected.retain(|(id, _)| *id != session_id);
                self.reload_dcc(cx);
            }
            BackendEvent::FocusWindow => window.activate_window(),
            BackendEvent::ActiveLocalAssetChanged { .. } | BackendEvent::ImportAsset { .. } => {}
        }
        cx.notify();
    }

    /// Reloads tree and grid at most every 300 ms while events keep coming.
    pub fn schedule_refresh(&mut self, cx: &mut Context<Self>) {
        if self.refresh_task.is_some() {
            return;
        }
        self.refresh_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(300)).await;
            let _ = this.update(cx, |this, cx| {
                this.refresh_task = None;
                this.reload_dirs(cx);
                this.reload_grid(cx);
                if this.state.tab == Tab::Search && this.search.similar_to.is_none() {
                    let q = this.search.last_query.clone();
                    this.search.last_query = String::from("\u{0}");
                    this.run_search(q, false, cx);
                }
            });
        }));
    }

    pub fn set_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.state.tab = tab;
        self.context_menu = None;
        if tab == Tab::Search {
            self.reload_history(cx);
            if self.search.results.is_empty() {
                let q = self.search.input.read(cx).text();
                self.run_search(q, false, cx);
            }
            let fh = self.search.input.focus_handle(cx);
            window.focus(&fh, cx);
        } else if tab == Tab::Online && self.backend.online().is_enabled() {
            self.open_online(cx);
            let fh = self.online.input.focus_handle(cx);
            window.focus(&fh, cx);
        } else if tab == Tab::Create {
            let fh = match self.create_mode {
                crate::state::CreateMode::Texture => self.create_texture.read(cx).prompt_focus(cx),
                crate::state::CreateMode::Model => self.create_model_input.focus_handle(cx),
            };
            window.focus(&fh, cx);
        } else {
            if matches!(tab, Tab::Sync | Tab::Team) {
                self.reload_sync_settings();
            }
            if tab == Tab::Team {
                self.refresh_team(cx);
            }
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    pub fn copy_to_clipboard(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
        self.info(format!("Copied {text}"), cx);
    }

    fn on_drop_paths(&mut self, paths: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        for p in paths.0.iter() {
            let dir = if p.is_dir() { p.clone() } else { p.parent().map(Path::to_path_buf).unwrap_or_else(|| p.clone()) };
            self.add_library(dir.to_string_lossy().to_string(), window, cx);
        }
    }

    fn render_banner(&self) -> Option<AnyElement> {
        let mut lines = Vec::new();
        if let Some(b) = &self.banner {
            lines.push(b.clone());
        }
        if self.busy {
            lines.push("Indexing libraries…".to_string());
        }
        if lines.is_empty() {
            return None;
        }
        Some(
            div()
                .w_full()
                .px(px(16.))
                .py(px(6.))
                .bg(theme::bg(theme::SURFACE_2))
                .border_b_1()
                .border_color(theme::border())
                .text_size(px(12.))
                .text_color(if self.banner.is_some() { theme::error_text() } else { theme::text_secondary() })
                .child(lines.join("  ·  "))
                .into_any_element(),
        )
    }
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = match self.state.tab {
            Tab::Local => self.render_local_page(window, cx),
            Tab::Search => self.render_search_page(window, cx),
            Tab::Online => self.render_online_page(window, cx),
            Tab::Create => self.render_create_page(cx),
            Tab::Sync => self.render_sync_tab(cx),
            Tab::Team => self.render_team_tab(cx),
        };
        let mut root = div()
            .id("workspace")
            .key_context("Workspace")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::bg(theme::SURFACE_PRIMARY))
            .text_color(theme::text())
            .text_size(px(13.))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| this.on_drop_paths(paths, window, cx)));
        root = self.register_actions(root, cx);
        let body = div()
            .flex()
            .flex_row()
            .flex_1()
            .min_h_0()
            .child(self.render_sidebar(cx))
            .child(div().flex_1().min_w_0().h_full().flex().flex_col().children(self.render_banner()).child(page));
        root.child(self.render_topbar(cx))
            .child(body)
            .children(self.render_preview(cx))
            .children(self.render_rename(cx))
            .children(self.render_settings(window, cx))
            .children(self.render_dcc_popup(cx))
            .children(self.render_context_menu(cx))
            .child(self.render_toasts(cx))
    }
}
