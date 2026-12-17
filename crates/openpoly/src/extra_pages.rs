//! Wiring for the Create (texture and model), Cloud Sync and Team pages and
//! the "Find similar" action. Generated assets go to `<data>/created`, which
//! is added as a library on the first success so the indexer picks them up.

use gpui::{AnyElement, Context, IntoElement, MouseButton, ParentElement, Styled, div, prelude::*, px};
use std::path::PathBuf;
use std::time::Duration;

use crate::state::{CardItem, CreateMode, Tab};
use crate::tasks::run_backend;
use crate::theme;
use crate::workspace::Workspace;

impl Workspace {
    /// Output folder of both generators: `OPENPOLY_CREATED_DIR`, else
    /// `Documents\OpenPoly\Created`. (The data dir cannot be a library.)
    pub fn created_dir() -> PathBuf {
        if let Some(d) = std::env::var_os("OPENPOLY_CREATED_DIR").filter(|d| !d.is_empty()) {
            return PathBuf::from(d);
        }
        let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default();
        home.join("Documents").join("OpenPoly").join("Created")
    }

    /// Adds the Created folder as a library; when it already is one (or sits
    /// inside one), rescans the libraries instead.
    pub fn index_created(&mut self, cx: &mut Context<Self>) {
        let dir = Self::created_dir();
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.to_string_lossy().to_string();
        let task = run_backend(
            &self.backend,
            cx,
            move |b| {
                let v = b.add_directory(&path)?;
                if v.get("relation").and_then(|r| r.as_str()) != Some("new") {
                    b.detect_changes();
                }
                Ok::<(), openpoly_server::BackendError>(())
            },
            |this, r, cx| {
                if let Err(err) = r {
                    this.error(format!("Could not index the Created folder: {err}"), cx);
                }
                this.schedule_refresh(cx);
            },
        );
        task.detach();
    }

    pub fn create_model_start(&mut self, cx: &mut Context<Self>) {
        let text = self.create_model_input.read(cx).text();
        self.create_model.prompt = text;
        self.create_model.start();
        if self.create_model_timer.is_some() || !self.create_model.pending() {
            return;
        }
        self.create_model_timer = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                let done = this.update(cx, |this, cx| {
                    if this.create_model.poll() {
                        if this.create_model.jobs.iter().any(|j| matches!(j.result, Some(Ok(_)))) {
                            this.index_created(cx);
                        }
                        cx.notify();
                    }
                    let pending = this.create_model.pending();
                    if !pending {
                        this.create_model_timer = None;
                    }
                    !pending
                });
                if done.unwrap_or(true) {
                    break;
                }
            }
        }));
    }

    pub fn render_create_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mode = self.create_mode;
        let chip = |label: &'static str, m: CreateMode, cx: &mut Context<Self>| {
            div()
                .px(px(16.))
                .py(px(6.))
                .rounded(px(14.))
                .bg(theme::bg(if m == mode { theme::ACCENT } else { theme::SURFACE_3 }))
                .child(label)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.create_mode = m;
                        cx.notify();
                    }),
                )
        };
        let switch = div()
            .px(px(32.))
            .pt(px(20.))
            .flex()
            .flex_row()
            .gap(px(8.))
            .child(chip("PBR texture", CreateMode::Texture, cx))
            .child(chip("3D model", CreateMode::Model, cx));
        let body = match mode {
            CreateMode::Texture => div().flex_1().min_h_0().child(self.create_texture.clone()).into_any_element(),
            CreateMode::Model => {
                let input = div()
                    .w(px(560.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(theme::bg(theme::SURFACE_2))
                    .child(self.create_model_input.clone())
                    .into_any_element();
                div().flex_1().min_h_0().px(px(8.)).child(crate::create_model_page::create_model_page(&self.create_model, input, cx)).into_any_element()
            }
        };
        div().size_full().flex().flex_col().child(switch).child(body).into_any_element()
    }

    /// Re-reads `sync.json` (the user edits it by hand).
    pub fn reload_sync_settings(&mut self) {
        let running = self.sync.running;
        let last = std::mem::take(&mut self.sync.last_result);
        self.sync = crate::sync_page::SyncPageData::load(&self.backend.paths().data);
        self.sync.running = running;
        self.sync.last_result = last;
    }

    pub fn start_sync(&mut self, cx: &mut Context<Self>) {
        if self.sync.running {
            return;
        }
        self.sync.running = true;
        let settings = self.sync.settings.clone();
        let data = self.backend.paths().data.clone();
        let job = cx.background_spawn(async move { crate::sync_page::run_sync(&settings, &data) });
        self.sync_task = Some(cx.spawn(async move |this, cx| {
            let lines = job.await;
            let _ = this.update(cx, |this, cx| {
                this.sync.running = false;
                this.sync.last_result = lines;
                this.schedule_refresh(cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub fn refresh_team(&mut self, cx: &mut Context<Self>) {
        let settings = self.sync.settings.clone();
        let job = cx.background_spawn(async move {
            let mut d = crate::team_page::load_team(&settings);
            // Poliigon team-plan state, when a Poliigon token is configured.
            if let Ok(token) = std::env::var("OPENPOLY_POLIIGON_TOKEN") {
                let base = std::env::var("OPENPOLY_POLIIGON_API")
                    .unwrap_or_else(|_| openpoly_sync::poliigon::API_BASE.to_string());
                match openpoly_sync::poliigon::PoliigonTeamClient::new(&base, &token).and_then(|c| c.team_info()) {
                    Ok(info) => d.poliigon = Some(info),
                    Err(e) => tracing::warn!("Poliigon team info: {e}"),
                }
            }
            d
        });
        self.team_task = Some(cx.spawn(async move |this, cx| {
            let d = job.await;
            let _ = this.update(cx, |this, cx| {
                this.team = d;
                cx.notify();
            });
        }));
    }

    pub fn render_sync_tab(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let on_sync = cx.listener(|this, _, _, cx| this.start_sync(cx));
        div()
            .id("sync-page")
            .size_full()
            .overflow_y_scroll()
            .child(crate::sync_page::sync_page(&self.sync, on_sync))
            .into_any_element()
    }

    pub fn render_team_tab(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let on_refresh = cx.listener(|this, _, _, cx| {
            this.reload_sync_settings();
            this.refresh_team(cx)
        });
        let on_create = cx.listener(|this, _, _, cx| this.create_team(cx));
        let on_fetch = |id: String| -> crate::team_page::FetchHandler {
            Box::new(cx.listener(move |this, _, _, cx| this.fetch_collection(id.clone(), cx)))
        };
        div()
            .id("team-page")
            .size_full()
            .overflow_y_scroll()
            .child(crate::team_page::team_page(&self.team, on_refresh, &on_fetch, on_create))
            .into_any_element()
    }

    pub fn create_team(&mut self, cx: &mut Context<Self>) {
        let settings = self.sync.settings.clone();
        let job = cx.background_spawn(async move { crate::team_page::create_team(&settings) });
        cx.spawn(async move |this, cx| {
            let r = job.await;
            let _ = this.update(cx, |this, cx| {
                match r {
                    Ok(()) => this.info("Team created", cx),
                    Err(e) => this.error(format!("Could not create the team: {e}"), cx),
                }
                this.refresh_team(cx);
            });
        })
        .detach();
    }

    /// Context menu "Share to team": a multi-file asset shares its folder, a single file itself.
    pub fn share_to_team(&mut self, id: i64, cx: &mut Context<Self>) {
        self.reload_sync_settings();
        let settings = self.sync.settings.clone();
        self.with_asset_paths(id, cx, move |_, primary, files, cx| {
            let path = if primary.is_dir() || files.len() <= 1 {
                primary
            } else {
                primary.parent().map(PathBuf::from).unwrap_or(primary)
            };
            let settings = settings.clone();
            let job = cx.background_spawn(async move { crate::team_page::share_path(&settings, &path) });
            cx.spawn(async move |this, cx| {
                let r = job.await;
                let _ = this.update(cx, |this, cx| match r {
                    Ok(name) => this.info(format!("Shared to the \u{201c}{name}\u{201d} collection"), cx),
                    Err(e) => this.error(format!("Share failed: {e}"), cx),
                });
            })
            .detach();
        });
    }

    /// Downloads a shared collection into the Created folder and indexes it.
    pub fn fetch_collection(&mut self, id: String, cx: &mut Context<Self>) {
        let settings = self.sync.settings.clone();
        let member = settings.member_name.clone().unwrap_or_default();
        let dest = Self::created_dir();
        let job = cx.background_spawn(async move { crate::team_page::fetch_collection(&settings, &member, &id, &dest) });
        self.info("Downloading collection…", cx);
        cx.spawn(async move |this, cx| {
            let r = job.await;
            let _ = this.update(cx, |this, cx| {
                match r {
                    Ok(n) => {
                        this.info(format!("Downloaded {n} file(s) into the Created folder"), cx);
                        this.index_created(cx);
                    }
                    Err(e) => this.error(format!("Download failed: {e}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Context menu "Find similar": semantic neighbours of an asset, shown on the Search page.
    pub fn find_similar(&mut self, id: i64, name: String, cx: &mut Context<Self>) {
        let task = run_backend(
            &self.backend,
            cx,
            move |b| b.similar(id, 60),
            move |this, r, cx| match r {
                Ok(v) if v.is_empty() => this.error(
                    "Find similar needs the AI search model. Download it in Settings > About, then wait until it is ready.",
                    cx,
                ),
                Ok(v) => {
                    this.search.results = v.iter().map(CardItem::from_asset).collect();
                    this.search.total = this.search.results.len();
                    this.search.selected = None;
                    this.search.loading = false;
                    this.search.similar_to = Some(name);
                    this.state.tab = Tab::Search;
                }
                Err(err) => this.error(format!("Find similar failed: {err}"), cx),
            },
        );
        task.detach();
    }

    /// Settings > Create & Sync: generation backends, Created folder, sync.json, Pro Search and MCP.
    pub fn render_services_settings(&mut self, cx: &mut Context<Self>) -> AnyElement {
        use crate::rename_dialog::button;
        let line = |label: &'static str, value: String| {
            div()
                .flex()
                .flex_row()
                .gap(px(8.))
                .child(div().w(px(130.)).flex_none().text_color(theme::text_tertiary()).child(label))
                .child(div().flex_1().min_w_0().child(value))
        };
        let hint = |text: &'static str| div().w_full().text_size(px(12.)).text_color(theme::text_tertiary()).child(text);
        let heading = |text: &'static str| div().pt(px(10.)).text_size(px(15.)).child(text);
        let tex = match openpoly_gen_texture::BackendConfig::from_env() {
            openpoly_gen_texture::BackendConfig::Local => "Local procedural generator (offline)".to_string(),
            openpoly_gen_texture::BackendConfig::Http { base_url, .. } => format!("Self-hosted API: {base_url}"),
            openpoly_gen_texture::BackendConfig::Poliigon { .. } => "Poliigon".to_string(),
        };
        let model = crate::create_model_page::backend_label(&self.create_model.backend).to_string();
        let sync_json = crate::sync_page::settings_path(&self.backend.paths().data);
        let created = Self::created_dir();
        let semantic = match self.backend.semantic_status() {
            openpoly_search::SemanticStatus::Ready => "ready (text, image and Find similar)",
            openpoly_search::SemanticStatus::Loading => "loading",
            openpoly_search::SemanticStatus::Unavailable => "model not installed (Settings > About)",
        };
        let mcp = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("openpoly-mcp.exe")))
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let open = |path: PathBuf| {
            move |this: &mut Self, _: &gpui::MouseDownEvent, _: &mut gpui::Window, cx: &mut Context<Self>| {
                if path.extension().is_none() {
                    let _ = std::fs::create_dir_all(&path);
                } else if !path.exists() {
                    let _ = openpoly_sync::config::SyncSettings::default().save(&path);
                }
                this.file_op_open(path.clone(), cx);
            }
        };
        // Fixed width (dialog 820 - sidebar 170 - padding): text wraps only in a definite width.
        div()
            .w(px(600.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(heading("Create"))
            .child(line("Texture backend", tex))
            .child(hint("Set OPENPOLY_TEXGEN_URL (and OPENPOLY_TEXGEN_TOKEN) to use a self-hosted texture API."))
            .child(line("Model backend", model))
            .child(hint(
                "Set OPENPOLY_MODELGEN_URL (and OPENPOLY_MODELGEN_KEY) for a self-hosted model API, or OPENPOLY_POLIIGON_API and OPENPOLY_POLIIGON_TOKEN for Poliigon.",
            ))
            .child(line("Created folder", created.display().to_string()))
            .child(div().flex().child(button("Open Created folder", false).on_mouse_down(MouseButton::Left, cx.listener(open(created)))))
            .child(heading("Cloud Sync and Team"))
            .child(line("Backend", crate::sync_page::backend_label(&self.sync.settings.backend)))
            .child(line("Synced folders", self.sync.settings.folders.len().to_string()))
            .child(line("Settings file", sync_json.display().to_string()))
            .child(hint(
                "Backend kinds: folder (path), web_dav (url, user, password_env), s3 (endpoint, bucket, region, access_key_env, secret_key_env). Secrets are read from the named environment variables. See docs/cloud-sync.md.",
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .child(button("Edit sync.json", false).on_mouse_down(MouseButton::Left, cx.listener(open(sync_json))))
                    .child(button("Reload", false).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.reload_sync_settings();
                            this.info("Reloaded sync.json", cx);
                            cx.notify();
                        }),
                    )),
            )
            .child(heading("Pro Search"))
            .child(line("Semantic search", semantic.to_string()))
            .child(hint("Right-click an asset and choose Find similar to list visually similar assets."))
            .child(heading("MCP server"))
            .child(line("Executable", mcp))
            .child(hint("Add it to your MCP client as a stdio server. See docs/mcp.md."))
            .into_any_element()
    }
}
