//! Settings dialog (Ctrl+,): General, Libraries, Create & Sync, About. Values persist in
//! settings.ini through `Settings`.

use gpui::{
    AnyElement, AppContext, Context, Entity, IntoElement, MouseButton, ParentElement, PathPromptOptions, PromptLevel,
    Styled, Window, div, prelude::*, px,
};
use openpoly_core::Settings;
use serde_json::Value;

use crate::rename_dialog::{button, modal_backdrop};
use crate::tasks::run_backend;
use crate::text_input::{TextInput, TextInputEvent};
use crate::theme;
use crate::workspace::Workspace;

/// Model download state, shared across modal openings: `None` idle, else a
/// status line ("Downloading text_model.onnx 41%", "done", an error).
static MODEL_DOWNLOAD: std::sync::Mutex<Option<(bool, String)>> = std::sync::Mutex::new(None);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Libraries,
    Services,
    About,
}

pub struct SettingsData {
    pub tab: SettingsTab,
    pub libraries: Vec<Value>,
    pub port_input: Entity<TextInput>,
    pub resetting: bool,
    _sub: gpui::Subscription,
}

#[derive(Clone, Copy)]
enum Toggle {
    Hidden,
    AutoAdd,
    StartupSync,
    Watcher,
    ImageCache,
    Tiling,
}

impl Toggle {
    fn get(self, s: &Settings) -> bool {
        match self {
            Toggle::Hidden => s.display_hidden_assets(),
            Toggle::AutoAdd => s.auto_add_known_libraries(),
            Toggle::StartupSync => s.use_startup_sync(),
            Toggle::Watcher => s.use_filewatcher(),
            Toggle::ImageCache => s.use_image_cache(),
            Toggle::Tiling => s.use_tiling_detection(),
        }
    }
    fn label(self) -> &'static str {
        match self {
            Toggle::Hidden => "Display hidden assets",
            Toggle::AutoAdd => "Automatically add known libraries (~/Poliigon)",
            Toggle::StartupSync => "Check libraries for changes at startup",
            Toggle::Watcher => "Watch library folders for changes",
            Toggle::ImageCache => "Create previews and thumbnails in the background",
            Toggle::Tiling => "Detect tiling textures (adds a Tiling filter; analyses materials on the next scan)",
        }
    }
}

impl Workspace {
    pub fn open_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings.is_some() {
            return;
        }
        let port = self.backend.settings().local_api_port().to_string();
        let port_input = cx.new(|cx| {
            let mut t = TextInput::new("13031", cx);
            t.set_text(&port, cx);
            t
        });
        let sub = cx.subscribe(&port_input, |this: &mut Self, input, ev: &TextInputEvent, cx| {
            if let TextInputEvent::Submitted = ev {
                let text = input.read(cx).text();
                match text.trim().parse::<u16>() {
                    Ok(p) if p >= 1024 => {
                        this.backend.settings().set_local_api_port(p);
                        this.info(format!("API port set to {p}. It applies after a restart."), cx);
                    }
                    _ => this.error("Enter a port number between 1024 and 65535", cx),
                }
            }
        });
        self.settings = Some(SettingsData {
            tab: SettingsTab::General,
            libraries: Vec::new(),
            port_input,
            resetting: false,
            _sub: sub,
        });
        self.reload_settings_libraries(cx);
        cx.notify();
    }

    pub fn reload_settings_libraries(&mut self, cx: &mut Context<Self>) {
        if self.settings.is_none() {
            return;
        }
        run_backend(&self.backend, cx, |b| b.directories(), |this, r, cx| match r {
            Ok(v) => {
                if let Some(s) = this.settings.as_mut() {
                    s.libraries = v;
                }
            }
            Err(err) => this.error(format!("Could not list libraries: {err}"), cx),
        })
        .detach();
    }

    fn set_toggle(&mut self, t: Toggle, on: bool, cx: &mut Context<Self>) {
        run_backend(
            &self.backend,
            cx,
            move |b| {
                let s = b.settings();
                match t {
                    Toggle::Hidden => s.set_display_hidden_assets(on),
                    Toggle::AutoAdd => s.set_auto_add_known_libraries(on),
                    Toggle::StartupSync => s.set_use_startup_sync(on),
                    Toggle::Watcher => b.set_use_filewatcher(on),
                    Toggle::ImageCache => s.set_use_image_cache(on),
                    Toggle::Tiling => b.set_use_tiling_detection(on),
                }
            },
            move |this, _, cx| {
                if matches!(t, Toggle::Tiling) && !on {
                    this.state.tiling = None;
                }
                if matches!(t, Toggle::Hidden | Toggle::Tiling) {
                    this.reload_dirs(cx);
                    this.reset_grid(cx);
                }
            },
        )
        .detach();
    }

    fn relocate_library(&mut self, old: String, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Relocate library".into()),
        });
        let backend = self.backend.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else { return };
            let Some(new) = paths.into_iter().next() else { return };
            let new = new.to_string_lossy().to_string();
            let o = old.clone();
            let r = cx.background_spawn(async move { backend.relocate(&o, &new) }).await;
            let _ = this.update(cx, |this, cx| {
                match r {
                    Ok(v) => {
                        let action = v.get("action").and_then(Value::as_str).unwrap_or("done").to_string();
                        this.info(format!("Relocate {old}: {action}"), cx);
                    }
                    Err(err) => this.error(format!("Relocate failed: {err}"), cx),
                }
                this.reload_dirs(cx);
                this.reload_settings_libraries(cx);
                this.reset_grid(cx);
            });
        })
        .detach();
    }

    fn confirm_reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            PromptLevel::Warning,
            "Reset the library index?",
            Some("All libraries are kept and indexed again from scratch. Your files are not touched."),
            &["Reset", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await.ok() != Some(0) {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                if let Some(s) = this.settings.as_mut() {
                    s.resetting = true;
                }
                run_backend(&this.backend, cx, |b| b.reset(true), |this, r, cx| {
                    if let Some(s) = this.settings.as_mut() {
                        s.resetting = false;
                    }
                    match r {
                        Ok(()) => this.info("Index reset; libraries are being indexed again", cx),
                        Err(err) => this.error(format!("Reset failed: {err}"), cx),
                    }
                    this.thumbs.clear();
                    this.details = None;
                    this.reload_dirs(cx);
                    this.reset_grid(cx);
                })
                .detach();
            });
        })
        .detach();
    }

    fn render_general(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let values: Vec<(Toggle, bool)> =
            [Toggle::Hidden, Toggle::AutoAdd, Toggle::StartupSync, Toggle::Watcher, Toggle::ImageCache, Toggle::Tiling]
                .into_iter()
                .map(|t| (t, t.get(self.backend.settings())))
                .collect();
        let rows = values
            .into_iter()
            .map(|(t, on)| {
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .py(px(6.))
                    .child(
                        div()
                            .w(px(36.))
                            .h(px(20.))
                            .rounded(px(10.))
                            .p(px(2.))
                            .flex()
                            .when(on, |d| d.justify_end().bg(theme::accent()))
                            .when(!on, |d| d.bg(theme::bg(theme::SURFACE_4)))
                            .child(div().size(px(16.)).rounded_full().bg(theme::text())),
                    )
                    .child(t.label())
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| this.set_toggle(t, !on, cx)))
            });
        let port_input = self.settings.as_ref().map(|s| s.port_input.clone());
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .children(rows)
            .child(
                div()
                    .pt(px(12.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .child("Local API port (Enter to save, applies after restart)")
                    .child(div().w(px(100.)).children(port_input)),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme::text_tertiary())
                    .child(format!("Running on HTTP {} and socket {}", self.backend.http_port(), self.backend.socket_port())),
            )
            .into_any_element()
    }

    fn render_libraries(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let libs = self.settings.as_ref().map(|s| s.libraries.clone()).unwrap_or_default();
        let resetting = self.settings.as_ref().is_some_and(|s| s.resetting);
        let rows = libs.into_iter().map(|v| {
            let path = v.get("directory_path").and_then(Value::as_str).unwrap_or_default().to_string();
            let count = v.get("asset_count").and_then(Value::as_u64).unwrap_or(0);
            let state = v.get("state").and_then(Value::as_str).unwrap_or_default().to_string();
            let (p1, p2, p3) = (path.clone(), path.clone(), path.clone());
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .py(px(6.))
                .border_b_1()
                .border_color(theme::border())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().overflow_hidden().text_ellipsis().whitespace_nowrap().child(path.clone()))
                        .child(div().text_size(px(11.)).text_color(theme::text_tertiary()).child(format!("{count} assets · {state}"))),
                )
                .child(button("Refresh", false).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        let p = p1.clone();
                        run_backend(&this.backend, cx, move |b| b.refresh(&p), |this, r, cx| {
                            if let Err(err) = r {
                                this.error(format!("Refresh failed: {err}"), cx);
                            } else {
                                this.info("Refreshing library", cx);
                            }
                        })
                        .detach();
                    }),
                ))
                .child(button("Relocate", false).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| this.relocate_library(p2.clone(), window, cx)),
                ))
                .child(button("Remove", false).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| this.confirm_remove_library(p3.clone(), window, cx)),
                ))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(rows)
            .child(
                div()
                    .pt(px(12.))
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .child(button("Add library", true).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| this.browse_for_library(window, cx)),
                    ))
                    .child(button(if resetting { "Resetting…" } else { "Reset index" }, false).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            if !resetting {
                                this.confirm_reset(window, cx)
                            }
                        }),
                    )),
            )
            .into_any_element()
    }

    /// Downloads SigLIP 2 + ONNX Runtime (DirectML) into the data folder.
    fn start_model_download(&mut self, cx: &mut Context<Self>) {
        if MODEL_DOWNLOAD.lock().unwrap().as_ref().is_some_and(|(running, _)| *running) {
            return;
        }
        *MODEL_DOWNLOAD.lock().unwrap() = Some((true, "Starting download".into()));
        let dir = openpoly_semantic::model_dir(&self.backend.paths().data);
        std::thread::spawn(move || {
            let progress = |f: &str, done: u64, total: u64| {
                let pct = if total > 0 { format!(" {}%", done * 100 / total) } else { String::new() };
                *MODEL_DOWNLOAD.lock().unwrap() = Some((true, format!("Downloading {f}{pct} ({} MB)", done >> 20)));
            };
            let r = openpoly_semantic::download::download_model(&dir, &progress, &std::sync::atomic::AtomicBool::new(false));
            *MODEL_DOWNLOAD.lock().unwrap() = Some((
                false,
                match r {
                    Ok(()) => "Model downloaded. Semantic search turns on once the model has loaded (about 30 s).".into(),
                    Err(e) => format!("Download failed: {e}"),
                },
            ));
        });
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
                let running = MODEL_DOWNLOAD.lock().unwrap().as_ref().is_some_and(|(r, _)| *r);
                if this.update(cx, |_, cx| cx.notify()).is_err() || !running {
                    break;
                }
            }
        })
        .detach();
    }

    fn render_about(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.backend.paths().clone();
        let line = |label: &'static str, value: String| {
            div()
                .flex()
                .flex_row()
                .gap(px(8.))
                .child(div().w(px(110.)).text_color(theme::text_tertiary()).child(label))
                .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().child(value))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(div().text_size(px(16.)).child(format!("OpenPoly {}", openpoly_server::VERSION)))
            .child(div().text_color(theme::text_secondary()).child(
                "A Rust/GPUI rebuild of Polydex. Not affiliated with Poliigon. Semantic search uses SigLIP 2, downloaded on request.",
            ))
            .child(line(
                "Semantic search",
                match self.backend.semantic_status() {
                    openpoly_search::SemanticStatus::Ready => "ready".to_string(),
                    openpoly_search::SemanticStatus::Loading => "loading".to_string(),
                    openpoly_search::SemanticStatus::Unavailable => {
                        format!(
                            "unavailable: {} (name search only)",
                            self.backend.semantic_detail().unwrap_or_else(|| "no model".into())
                        )
                    }
                },
            ))
            .child({
                let dir = openpoly_semantic::model_dir(&self.backend.paths().data);
                let state = MODEL_DOWNLOAD.lock().unwrap().clone();
                let present = openpoly_semantic::model_present(&dir);
                let row = div().flex().flex_row().gap(px(8.)).items_center().child(div().w(px(110.)));
                match state {
                    Some((true, s)) => row.child(div().text_color(theme::text_secondary()).child(s)),
                    other => {
                        let label = if present { "Download model again" } else { "Download model (~1.5 GB)" };
                        let row = if present && other.is_none() {
                            row
                        } else {
                            row.child(button(label, false).id("download-model").on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.start_model_download(cx))))
                        };
                        row.children(other.map(|(_, s)| div().text_color(theme::text_secondary()).child(s)))
                    }
                }
            })
            .child(line(
                "Online library",
                if self.backend.online().is_enabled() { "on (Poliigon downloads need a login)" } else { "off" }.to_string(),
            ))
            .child(div().text_size(px(12.)).text_color(theme::text_tertiary()).child(
                "Not implemented: related assets, URL protocol, plugin download, \
                 Blender remote library, update check.",
            ))
            .child(line("Data folder", p.data.display().to_string()))
            .child(line("Cache folder", p.cache.display().to_string()))
            .child(line("Logs", p.logs.display().to_string()))
            .child(line("settings.ini", p.settings_ini().display().to_string()))
            .child(line("Library DB", p.library_db().display().to_string()))
            .into_any_element()
    }

    pub fn render_settings(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tab = self.settings.as_ref()?.tab;
        let content = match tab {
            SettingsTab::General => self.render_general(cx),
            SettingsTab::Libraries => self.render_libraries(cx),
            SettingsTab::Services => self.render_services_settings(cx),
            SettingsTab::About => self.render_about(cx),
        };
        let tab_button = |label: &'static str, t: SettingsTab, cx: &mut Context<Self>| {
            div()
                .px(px(12.))
                .py(px(8.))
                .rounded(px(8.))
                .when(t == tab, |d| d.bg(theme::selection()))
                .hover(|s| s.bg(theme::hover()))
                .child(label)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        if let Some(s) = this.settings.as_mut() {
                            s.tab = t;
                        }
                        if t == SettingsTab::Libraries {
                            this.reload_settings_libraries(cx);
                        }
                        cx.notify();
                    }),
                )
        };
        Some(
            modal_backdrop(cx)
                .child(
                    div()
                        .w(px(820.))
                        .h(px(560.))
                        .rounded(px(16.))
                        .bg(theme::bg(theme::SURFACE_2))
                        .border_1()
                        .border_color(theme::border())
                        .flex()
                        .flex_row()
                        .child(
                            div()
                                .w(px(170.))
                                .p(px(12.))
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .border_r_1()
                                .border_color(theme::border())
                                .child(div().text_size(px(16.)).pb(px(10.)).child("Settings"))
                                .child(tab_button("General", SettingsTab::General, cx))
                                .child(tab_button("Libraries", SettingsTab::Libraries, cx))
                                .child(tab_button("Create & Sync", SettingsTab::Services, cx))
                                .child(tab_button("About", SettingsTab::About, cx))
                                .child(div().flex_1())
                                .child(button("Close", false).on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.settings = None;
                                        cx.notify();
                                    }),
                                )),
                        )
                        .child(div().id("settings-content").flex_1().p(px(20.)).overflow_y_scroll().child(content)),
                )
                .into_any_element(),
        )
    }
}
