//! Create > Model page: prompt, backend choice, destination folder, Generate button,
//! and a job list. Generation runs on a worker thread through `openpoly_gen_model::generate`;
//! the finished asset folder lands in the chosen library folder, where the indexer
//! picks it up as a model asset (the 3D viewer shows it).
//!
//! Wiring (integration step): hold a `CreateModelData` in the workspace, render
//! `create_model_page(&data, cx)` for the Create tab, and call `data.poll()` in render
//! so finished jobs show up.

use gpui::{AnyElement, Context, IntoElement, MouseButton, ParentElement, Styled, div, prelude::*, px};
use openpoly_gen_model::{BackendConfig, GeneratedModel, ModelRequest};
use std::path::PathBuf;
use std::time::Duration;

use crate::theme;
use crate::workspace::Workspace;

pub struct ModelJob {
    pub prompt: String,
    pub result: Option<Result<GeneratedModel, String>>,
}

pub struct CreateModelData {
    pub prompt: String,
    pub backend: BackendConfig,
    pub dest: Option<PathBuf>,
    pub jobs: Vec<ModelJob>,
    rx: Vec<(usize, async_channel::Receiver<Result<GeneratedModel, String>>)>,
}

impl CreateModelData {
    /// Backend from env: `OPENPOLY_MODELGEN_URL` (+ `_KEY`) for a self-hosted API,
    /// `OPENPOLY_POLIIGON_API` + `OPENPOLY_POLIIGON_TOKEN` for Poliigon, else local.
    pub fn new(dest: Option<PathBuf>) -> Self {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let backend = if let Some(base_url) = env("OPENPOLY_MODELGEN_URL") {
            BackendConfig::Http { base_url, api_key: env("OPENPOLY_MODELGEN_KEY") }
        } else if let (Some(api_url), Some(token)) = (env("OPENPOLY_POLIIGON_API"), env("OPENPOLY_POLIIGON_TOKEN")) {
            BackendConfig::Poliigon { api_url, token }
        } else {
            BackendConfig::Local
        };
        Self { prompt: String::new(), backend, dest, jobs: Vec::new(), rx: Vec::new() }
    }

    pub fn start(&mut self) {
        let Some(dest) = self.dest.clone() else { return };
        let prompt = self.prompt.trim().to_string();
        if prompt.is_empty() {
            return;
        }
        let (tx, rx) = async_channel::bounded(1);
        let cfg = self.backend.clone();
        let req = ModelRequest { prompt: Some(prompt.clone()), ..Default::default() };
        std::thread::spawn(move || {
            let backend = openpoly_gen_model::backend_from_config(&cfg);
            let r = openpoly_gen_model::generate(backend.as_ref(), &req, &dest, Duration::from_secs(900), Duration::from_secs(3))
                .map_err(|e| e.to_string());
            let _ = tx.send_blocking(r);
        });
        self.rx.push((self.jobs.len(), rx));
        self.jobs.push(ModelJob { prompt, result: None });
    }

    /// Jobs still running.
    pub fn pending(&self) -> bool {
        !self.rx.is_empty()
    }

    /// Collect finished jobs. Returns true when something changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        let jobs = &mut self.jobs;
        self.rx.retain(|(i, rx)| match rx.try_recv() {
            Ok(r) => {
                jobs[*i].result = Some(r);
                changed = true;
                false
            }
            Err(async_channel::TryRecvError::Empty) => true,
            Err(_) => false,
        });
        changed
    }
}

pub(crate) fn backend_label(b: &BackendConfig) -> &'static str {
    match b {
        BackendConfig::Local => "Local (procedural, offline)",
        BackendConfig::Poliigon { .. } => "Poliigon AI (account and credits)",
        BackendConfig::Http { .. } => "Self-hosted API",
    }
}

/// `prompt_input` is the page's text field element (the workspace owns the TextInput).
pub fn create_model_page(data: &CreateModelData, prompt_input: AnyElement, cx: &mut Context<Workspace>) -> AnyElement {
    let dest = data.dest.as_ref().map(|d| d.display().to_string()).unwrap_or_else(|| "Add a library folder first".into());
    let jobs = data.jobs.iter().rev().map(|j| {
        let (status, color) = match &j.result {
            None => ("Generating…".to_string(), theme::text_secondary()),
            Some(Ok(g)) => (format!("Saved {}", g.model_path.display()), theme::text_secondary()),
            Some(Err(e)) => (format!("Failed: {e}"), theme::text_tertiary()),
        };
        div()
            .p(px(10.))
            .rounded(px(8.))
            .bg(theme::bg(theme::SURFACE_1))
            .flex()
            .flex_col()
            .child(div().child(j.prompt.clone()))
            .child(div().text_size(px(12.)).text_color(color).child(status))
    });
    div()
        .size_full()
        .p(px(24.))
        .flex()
        .flex_col()
        .gap(px(14.))
        .child(div().text_size(px(20.)).child("Create a 3D model"))
        .child(div().text_color(theme::text_secondary()).child(format!("Backend: {}", backend_label(&data.backend))))
        .child(div().text_color(theme::text_secondary()).child(format!("Saves to: {dest}")))
        .child(prompt_input)
        .child(
            div()
                .id("create-model-generate")
                .w(px(140.))
                .px(px(20.))
                .py(px(8.))
                .rounded(px(18.))
                .bg(theme::accent())
                .hover(|s| s.bg(theme::bg(theme::ACCENT_LIGHT)))
                .child("Generate")
                .on_mouse_down(MouseButton::Left, cx.listener(|ws, _, _, cx| {
                    ws.create_model_start(cx);
                    cx.notify();
                })),
        )
        .child(div().flex().flex_col().gap(px(8.)).children(jobs))
        .into_any_element()
}
