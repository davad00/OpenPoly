//! Asset card: thumbnail (or shimmer while pending, or the type icon), type
//! badge and name. Click selects, double-click previews, right-click opens
//! the asset context menu.

use gpui::{
    AnyElement, Context, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, ParentElement, Styled, div, img,
    prelude::*, px,
};

use crate::context_menu::{ContextMenu, MenuTarget};
use crate::state::CardItem;
use crate::tasks::ThumbState;
use crate::theme;
use crate::workspace::Workspace;

pub const THUMB_SIZE: u32 = 256;
/// Pointer travel (Manhattan, logical px) before a press becomes a drag-out.
pub const DRAG_THRESHOLD: f32 = 6.0;

pub fn placeholder_card() -> AnyElement {
    div()
        .w(px(theme::CARD_WIDTH))
        .h_full()
        .rounded(px(12.))
        .bg(theme::bg(theme::SURFACE_1))
        .into_any_element()
}

pub fn type_badge(t: openpoly_core::AssetType) -> AnyElement {
    div()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(6.))
        .bg(theme::bg(theme::SURFACE_4))
        .text_size(px(11.))
        .text_color(theme::text_secondary())
        .child(t.label())
        .into_any_element()
}

impl Workspace {
    /// Drags the asset's files out of the app (Explorer, DCCs) with Windows
    /// OLE drag and drop. The file list is read in the background; the drag
    /// loop then runs on the UI thread outside any entity update, because it
    /// pumps window messages until the button is released.
    pub fn start_drag_out(&mut self, id: i64, thumb_src: String, cx: &mut Context<Self>) {
        let backend = self.backend.clone();
        // The cached card thumbnail becomes the drag image, like the
        // original's card snapshot.
        let thumb = match self.thumb(&thumb_src, THUMB_SIZE, cx) {
            ThumbState::Ready(path) => Some(path),
            _ => None,
        };
        let files = cx.background_spawn(async move {
            let asset = backend.asset(id).map_err(|e| e.to_string())?;
            let files = backend.asset_files(&asset).map_err(|e| e.to_string())?;
            let image = thumb.and_then(|p| image::open(p).ok()).map(|img| {
                let img = img.thumbnail(128, 128).to_rgba8();
                openpoly_fileops::drag::DragImage { width: img.width(), height: img.height(), rgba: img.into_raw() }
            });
            Ok::<_, String>((files.into_iter().map(|f| f.path()).collect::<Vec<std::path::PathBuf>>(), image))
        });
        cx.spawn(async move |this, cx| {
            let result = match files.await {
                Ok((paths, image)) => {
                    openpoly_fileops::drag::drag_files_with_image(&paths, image.as_ref()).map_err(|e| e.to_string())
                }
                Err(e) => Err(e),
            };
            let _ = this.update(cx, |this, cx| match result {
                Ok(outcome) => tracing::info!("drag-out of asset {id}: {outcome:?}"),
                Err(err) => this.error(format!("Could not drag the files: {err}"), cx),
            });
        })
        .detach();
    }

    /// The image element for an asset thumbnail at `size`.
    pub fn thumb_element(
        &mut self,
        src: &str,
        asset_type: openpoly_core::AssetType,
        size: u32,
        side: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Thumbnails always go through the PNG disk cache: GPUI cannot decode
        // EXR/HDR/TIFF sources itself.
        let state = self.thumb(src, size, cx);
        match state {
            ThumbState::Ready(path) => img(path)
                .size(px(side))
                .rounded(px(10.))
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            ThumbState::Pending => div()
                .size(px(side))
                .rounded(px(10.))
                .bg(theme::bg(theme::SURFACE_3))
                .into_any_element(),
            ThumbState::Failed => match self.fallback.get(asset_type) {
                Some(icon) => div()
                    .size(px(side))
                    .rounded(px(10.))
                    .bg(theme::bg(theme::SURFACE_2))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(img(icon).size(px(side * 0.5)).object_fit(ObjectFit::Contain))
                    .into_any_element(),
                None => div().size(px(side)).rounded(px(10.)).bg(theme::bg(theme::SURFACE_2)).into_any_element(),
            },
        }
    }

    /// `grid_index`: `Some(i)` for the Local grid, `None` for search results
    /// (then `search_index` identifies the card).
    pub fn render_card(
        &mut self,
        grid_index: Option<usize>,
        item: &CardItem,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.render_card_at(grid_index, None, item, selected, cx)
    }

    pub fn render_card_at(
        &mut self,
        grid_index: Option<usize>,
        search_index: Option<usize>,
        item: &CardItem,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let thumb = self.thumb_element(&item.thumb_src, item.asset_type, THUMB_SIZE, theme::CARD_IMAGE, cx);
        let id = item.id;
        let name = item.name.clone();
        let thumb_src = item.thumb_src.clone();
        div()
            .w(px(theme::CARD_WIDTH))
            .h_full()
            .p(px(8.))
            .rounded(px(12.))
            .bg(theme::bg(theme::SURFACE_1))
            .border_2()
            .border_color(if selected { theme::accent() } else { gpui::rgba(0) })
            .hover(|s| s.bg(theme::bg(theme::SURFACE_2)))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(div().relative().child(thumb).child(
                div().absolute().top(px(8.)).left(px(8.)).child(type_badge(item.asset_type)),
            ))
            .child(
                div()
                    .w_full()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_size(px(13.))
                    .child(name.clone()),
            )
            .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _w, cx| {
                let Some((origin_id, origin)) = this.drag_origin else { return };
                if origin_id != id {
                    return;
                }
                if ev.pressed_button != Some(MouseButton::Left) {
                    this.drag_origin = None;
                    return;
                }
                let d = ev.position - origin;
                if f32::from(d.x).abs() + f32::from(d.y).abs() >= DRAG_THRESHOLD {
                    this.drag_origin = None;
                    this.start_drag_out(id, thumb_src.clone(), cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _w, _cx| {
                    this.drag_origin = None;
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                    this.context_menu = None;
                    this.drag_origin = (ev.click_count == 1).then_some((id, ev.position));
                    match (grid_index, search_index) {
                        (Some(i), _) => this.select_index(i, cx),
                        (None, Some(i)) => this.select_search_index(i, cx),
                        _ => this.select_asset(id, cx),
                    }
                    if ev.click_count >= 2 {
                        this.preview = Some(id);
                    }
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                    match (grid_index, search_index) {
                        (Some(i), _) => this.select_index(i, cx),
                        (None, Some(i)) => this.select_search_index(i, cx),
                        _ => this.select_asset(id, cx),
                    }
                    this.context_menu =
                        Some(ContextMenu { position: ev.position, target: MenuTarget::Asset { id, name: name.clone() } });
                    cx.notify();
                }),
            )
            .into_any_element()
    }
}
