//! Cloud Sync page: shows the configured backend (shared folder, WebDAV or
//! S3-compatible), the synced library folders and the last result, with a
//! "Sync now" button. Settings live in `<data dir>/sync.json`.

use std::path::{Path, PathBuf};

use gpui::{AnyElement, App, ClickEvent, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, Window, div, px};
use openpoly_sync::config::SyncSettings;
use openpoly_sync::{BackendConfig, sync::SyncEngine};

use crate::theme;

#[derive(Default, Clone)]
pub struct SyncPageData {
    pub settings: SyncSettings,
    pub last_result: Vec<String>,
    pub running: bool,
}

pub fn settings_path(data_dir: &Path) -> PathBuf {
    data_dir.join("sync.json")
}

impl SyncPageData {
    pub fn load(data_dir: &Path) -> Self {
        Self { settings: SyncSettings::load(&settings_path(data_dir)), ..Default::default() }
    }
}

/// Runs a full sync of every configured folder (blocking; call off the UI thread).
pub fn run_sync(settings: &SyncSettings, data_dir: &Path) -> Vec<String> {
    let Some(cfg) = &settings.backend else { return vec!["No backend configured".into()] };
    let backend = match cfg.open() {
        Ok(b) => b,
        Err(e) => return vec![format!("Backend error: {e}")],
    };
    settings
        .folders
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let engine = SyncEngine {
                backend: backend.as_ref(),
                local: f.local.clone(),
                prefix: f.remote_prefix.clone(),
                state_file: data_dir.join("sync-state").join(format!("{i}.json")),
            };
            match engine.run() {
                Ok(r) => format!("{}: {}", f.local.display(), r.summary()),
                Err(e) => format!("{}: failed: {e}", f.local.display()),
            }
        })
        .collect()
}

pub(crate) fn backend_label(cfg: &Option<BackendConfig>) -> String {
    match cfg {
        None => "Not configured".into(),
        Some(BackendConfig::Folder { path }) => format!("Shared folder: {}", path.display()),
        Some(BackendConfig::WebDav { url, .. }) => format!("WebDAV: {url}"),
        Some(BackendConfig::S3 { endpoint, bucket, .. }) => format!("S3: {endpoint} / {bucket}"),
    }
}

pub(crate) fn section(title: &str) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .p(px(14.))
        .rounded(px(12.))
        .bg(theme::bg(theme::SURFACE_2))
        .child(div().text_size(px(13.)).text_color(theme::text_secondary()).child(title.to_string()))
}

pub(crate) fn button(id: &'static str, label: &str, enabled: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px(px(18.))
        .py(px(8.))
        .rounded(px(18.))
        .bg(if enabled { theme::accent() } else { theme::bg(theme::SURFACE_3) })
        .text_color(if enabled { theme::text() } else { theme::text_tertiary() })
        .child(label.to_string())
}

pub fn sync_page(
    data: &SyncPageData,
    on_sync: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let s = &data.settings;
    let can = s.backend.is_some() && !s.folders.is_empty() && !data.running;
    let mut folders = section("Synced folders");
    if s.folders.is_empty() {
        folders = folders.child(div().text_color(theme::text_tertiary()).child("No folders. Add entries to \"folders\" in sync.json."));
    }
    for f in &s.folders {
        folders = folders.child(div().child(format!("{}  →  {}", f.local.display(), f.remote_prefix)));
    }
    let mut result = section("Last sync");
    if data.last_result.is_empty() {
        result = result.child(div().text_color(theme::text_tertiary()).child("Not synced yet"));
    }
    for line in &data.last_result {
        result = result.child(div().child(line.clone()));
    }
    div()
        .size_full()
        .flex()
        .flex_col()
        .gap(px(12.))
        .p(px(24.))
        .child(div().text_size(px(20.)).child("Cloud Sync"))
        .child(div().max_w(px(640.)).text_color(theme::text_secondary()).child(
            "Keep library folders in sync between machines through a storage you control. Changes on both sides are merged; when both sides edit the same file, both copies are kept.",
        ))
        .child(section("Backend").child(div().child(backend_label(&s.backend))))
        .child(folders)
        .child(result)
        .child(
            div().flex().child(
                button("sync-now", if data.running { "Syncing…" } else { "Sync now" }, can)
                    .when_enabled(can, on_sync),
            ),
        )
        .into_any_element()
}

pub(crate) trait WhenEnabled {
    fn when_enabled(self, enabled: bool, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self;
}

impl WhenEnabled for gpui::Stateful<gpui::Div> {
    fn when_enabled(self, enabled: bool, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        if enabled { self.cursor_pointer().on_click(f) } else { self }
    }
}
