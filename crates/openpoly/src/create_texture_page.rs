//! Create page: PBR texture generation. Prompt + resolution, backend chosen by
//! `BackendConfig::from_env()` (local procedural by default, self-hosted API via
//! OPENPOLY_TEXGEN_URL). Results are written into the Created folder as material folders.
use crate::text_input::{TextInput, TextInputEvent};
use crate::theme;
use gpui::{Context, Entity, IntoElement, ParentElement, Render, Styled, Task, Window, div, prelude::*, px};
use openpoly_gen_texture::{BackendConfig, SavedMaterial, TextureRequest, generate_blocking};
use std::path::PathBuf;
use std::time::Duration;

const RESOLUTIONS: [&str; 3] = ["1K", "2K", "4K"];

/// Emitted after a material was saved, so the workspace can index the output folder.
pub struct TextureGenerated;

impl gpui::EventEmitter<TextureGenerated> for CreateTexturePage {}

pub struct CreateTexturePage {
    prompt: Entity<TextInput>,
    resolution: usize,
    out_dir: PathBuf,
    config: BackendConfig,
    running: bool,
    status: Option<String>,
    results: Vec<SavedMaterial>,
    task: Option<Task<()>>,
    _sub: gpui::Subscription,
}

impl CreateTexturePage {
    pub fn new(out_dir: PathBuf, cx: &mut Context<Self>) -> Self {
        let prompt = cx.new(|cx| TextInput::new("Describe a material, e.g. mossy stone tiles", cx));
        let sub = cx.subscribe(&prompt, |this: &mut Self, _, ev: &TextInputEvent, cx| {
            if matches!(ev, TextInputEvent::Submitted) {
                this.generate(cx);
            }
        });
        Self {
            prompt,
            resolution: 0,
            out_dir,
            config: BackendConfig::from_env(),
            running: false,
            status: None,
            results: Vec::new(),
            task: None,
            _sub: sub,
        }
    }

    pub fn prompt_focus(&self, cx: &gpui::App) -> gpui::FocusHandle {
        gpui::Focusable::focus_handle(&self.prompt, cx)
    }

    /// Folder generated materials are written to (add it as a library to index them).
    pub fn output_dir(&self) -> &PathBuf {
        &self.out_dir
    }

    pub fn generate(&mut self, cx: &mut Context<Self>) {
        let text = self.prompt.read(cx).text();
        if self.running || text.trim().is_empty() {
            return;
        }
        let mut req = TextureRequest::pbr(text.trim());
        req.resolution = Some(RESOLUTIONS[self.resolution].into());
        let (config, out) = (self.config.clone(), self.out_dir.clone());
        self.running = true;
        self.status = Some(format!("Generating \u{201c}{}\u{201d}\u{2026}", req.asset_name()));
        let job = cx.background_executor().spawn(async move {
            let backend = config.build();
            generate_blocking(backend.as_ref(), &req, &out, Duration::from_secs(3), Duration::from_secs(900))
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            let res = job.await;
            let _ = this.update(cx, |this, cx| {
                this.running = false;
                match res {
                    Ok(saved) => {
                        this.status = Some(format!("Saved {} maps to {}", saved.files.len(), saved.folder.display()));
                        this.results.insert(0, saved);
                        cx.emit(TextureGenerated);
                    }
                    Err(e) => this.status = Some(format!("Generation failed: {e}")),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

fn chip(label: String, active: bool) -> gpui::Div {
    div()
        .px(px(14.))
        .py(px(6.))
        .rounded(px(14.))
        .bg(theme::bg(if active { theme::ACCENT } else { theme::SURFACE_3 }))
        .child(label)
}

impl Render for CreateTexturePage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let backend = match &self.config {
            BackendConfig::Local => "Local procedural generator (offline)".to_string(),
            BackendConfig::Http { base_url, .. } => format!("Self-hosted API: {base_url}"),
            BackendConfig::Poliigon { .. } => "Poliigon (Pro, uses AI credits)".to_string(),
        };
        let mut res_row = div().flex().flex_row().gap(px(8.));
        for (i, r) in RESOLUTIONS.iter().enumerate() {
            res_row = res_row.child(
                chip(r.to_string(), i == self.resolution)
                    .id(("texgen-res", i))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.resolution = i;
                        cx.notify();
                    })),
            );
        }
        let button = chip(if self.running { "Generating\u{2026}".into() } else { "Generate PBR texture".into() }, !self.running)
            .id("texgen-go")
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| this.generate(cx)));
        let mut list = div().flex().flex_col().gap(px(6.));
        for r in &self.results {
            list = list.child(
                div()
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(theme::bg(theme::SURFACE_2))
                    .child(div().child(r.name.clone()))
                    .child(div().text_size(px(11.)).text_color(theme::text_tertiary()).child(r.folder.display().to_string())),
            );
        }
        div()
            .size_full()
            .p(px(32.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(div().text_size(px(20.)).child("Generate PBR textures"))
            .child(div().text_color(theme::text_secondary()).child(backend))
            .child(div().text_color(theme::text_secondary()).child(format!("Saves to: {}", self.output_dir().display())))
            .child(
                div()
                    .w(px(560.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(theme::bg(theme::SURFACE_2))
                    .child(self.prompt.clone()),
            )
            .child(res_row)
            .child(div().flex().flex_row().child(button))
            .children(self.status.clone().map(|s| div().text_color(theme::text_secondary()).child(s)))
            .child(list)
    }
}
