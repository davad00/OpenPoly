//! Right panel: details of the selected asset.

use gpui::{AnyElement, Context, IntoElement, MouseButton, ParentElement, Styled, div, prelude::*, px};
use openpoly_core::{Asset, DataFile};
use openpoly_dcc::DccKind;
use std::path::PathBuf;

use crate::rename_dialog::button;
use crate::tasks::run_backend;
use crate::theme;
use crate::workspace::Workspace;

pub struct Details {
    pub asset: Asset,
    pub files: Vec<DataFile>,
    /// MODEL assets only: geometry stats or the reason they are unavailable.
    pub model: Option<Result<openpoly_preview3d::ModelInfo, String>>,
}

/// Prefers glTF/GLB/OBJ files; otherwise another model file, so the reason
/// names the unsupported format.
fn model_stats(files: &[DataFile]) -> Result<openpoly_preview3d::ModelInfo, String> {
    let ext = |f: &&DataFile| {
        f.path().extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default()
    };
    let pick = files
        .iter()
        .find(|f| openpoly_preview3d::MODEL_EXTENSIONS.contains(&ext(f).as_str()))
        .or_else(|| {
            files.iter().find(|f| {
                matches!(ext(f).as_str(), "3ds" | "max" | "c4d" | "usd" | "usdz" | "abc" | "dae" | "stl" | "ply")
            })
        })
        .ok_or_else(|| "no model file found".to_string())?;
    openpoly_preview3d::load_model(&pick.path()).map_err(|e| e.to_string())
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024. && i < UNITS.len() - 1 {
        v /= 1024.;
        i += 1;
    }
    if i == 0 { format!("{bytes} B") } else { format!("{v:.1} {}", UNITS[i]) }
}

fn format_ms(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "-".into())
}

fn property(label: &'static str, value: String) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .gap(px(8.))
        .text_size(px(12.))
        .child(div().w(px(90.)).flex_none().text_color(theme::text_tertiary()).child(label))
        .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().text_color(theme::text_secondary()).child(value))
        .into_any_element()
}

impl Workspace {
    pub fn select_asset(&mut self, id: i64, cx: &mut Context<Self>) {
        if self.state.selected_asset == Some(id) && self.details.as_ref().is_some_and(|d| d.asset.id == id) {
            return;
        }
        self.state.selected_asset = Some(id);
        self.details_task = Some(run_backend(
            &self.backend,
            cx,
            move |b| {
                b.set_active_asset(Some(id));
                let asset = b.asset(id)?;
                let files = b.asset_files(&asset)?;
                let model = (asset.asset_type == openpoly_core::AssetType::Model).then(|| model_stats(&files));
                Ok::<_, openpoly_server::BackendError>(Details { asset, files, model })
            },
            move |this, r, cx| match r {
                Ok(d) => {
                    if this.state.selected_asset == Some(id) {
                        this.details = Some(d);
                    }
                }
                Err(err) => this.error(format!("Could not load the asset: {err}"), cx),
            },
        ));
    }

    pub fn render_details(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let panel = div()
            .w(px(theme::DETAILS_WIDTH))
            .flex_none()
            .h_full()
            .border_l_1()
            .border_color(theme::border())
            .bg(theme::bg(theme::SURFACE_1));
        let Some(d) = &self.details else {
            return panel
                .p(px(16.))
                .text_color(theme::text_tertiary())
                .child("Select an asset to see its details.")
                .into_any_element();
        };
        let a = d.asset.clone();
        let files = d.files.clone();
        let model = d.model.clone();
        let src = crate::state::CardItem::from_asset(&a).thumb_src;
        let image = self.thumb_element(&src, a.asset_type, 512, theme::DETAILS_WIDTH - 32., cx);
        let primary: PathBuf = if files.len() == 1 { files[0].path() } else { PathBuf::from(&a.directory_path) };
        let p_reveal = primary.clone();
        let p_open = primary.clone();
        let p_copy = primary.to_string_lossy().to_string();
        let resolution = a.metadata.resolution.clone().filter(|r| !r.is_empty()).unwrap_or_else(|| "-".into());
        let provider = if a.provider_source.is_empty() { "Local".to_string() } else { a.provider_source.clone() };
        let file_rows = files.iter().map(|f| {
            div()
                .flex()
                .flex_row()
                .gap(px(6.))
                .text_size(px(12.))
                .py(px(2.))
                .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(f.file_name.clone()))
                .child(div().text_color(theme::text_tertiary()).child(format!("{:?}", f.sub_type)))
                .children((!f.import_group.is_empty()).then(|| {
                    div().text_color(theme::text_tertiary()).child(f.import_group.clone())
                }))
        });
        panel
            .id("details")
            .overflow_y_scroll()
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(image)
            .child(div().text_size(px(16.)).child(a.name.clone()))
            .child(crate::asset_card::type_badge(a.asset_type))
            .child(property("Type", a.asset_type.label().to_string()))
            .child(property("Provider", provider))
            .child(property("Resolution", resolution))
            .child(property("Size", human_size(a.metadata.byte_size)))
            .child(property("Files", a.metadata.file_count.to_string()))
            .child(property("Modified", format_ms(a.metadata.newest_mtime_ms)))
            .child(property("Path", primary.to_string_lossy().to_string()))
            .children(model.as_ref().map(|m| match m {
                Ok(i) => div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(property("Meshes", i.meshes.to_string()))
                    .child(property("Vertices", i.vertices.to_string()))
                    .child(property("Triangles", i.triangles.to_string()))
                    .child(property("Materials", i.materials.to_string()))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme::text_tertiary())
                            .child("Press Enter for the interactive 3D preview."),
                    )
                    .into_any_element(),
                Err(reason) => div()
                    .text_size(px(12.))
                    .text_color(theme::text_tertiary())
                    .child(format!("Preview unavailable: {reason}"))
                    .into_any_element(),
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(button("Reveal", false).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| this.file_op_reveal(p_reveal.clone(), cx)),
                    ))
                    .child(button("Open", false).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| this.file_op_open(p_open.clone(), cx)),
                    ))
                    .child(button("Copy path", false).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| this.copy_to_clipboard(p_copy.clone(), cx)),
                    )),
            )
            .child(div().flex().flex_row().flex_wrap().gap(px(6.)).children(DccKind::ALL.map(|kind| {
                let id = a.id;
                let connected = self.dcc_connected(kind);
                button(crate::dcc_popup::send_label(kind), connected)
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| this.send_to_dcc(id, kind, cx)))
            })))
            .child(div().pt(px(6.)).text_size(px(13.)).child(format!("Files ({})", files.len())))
            .children(file_rows)
            .into_any_element()
    }
}
