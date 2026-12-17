//! Large preview of the selected asset (Enter / double-click; Esc closes).
//! Models, materials and HDRIs get the interactive CPU-rendered 3D view
//! (`viewer3d`); other assets, and 3D assets that cannot be loaded, show the
//! thumbnail.
use gpui::{
    AnyElement, Context, ImageSource, IntoElement, MouseButton, MouseMoveEvent, ObjectFit, ParentElement,
    ScrollEvent, Styled, div, img, prelude::*, px,
};
use openpoly_core::AssetType;
use openpoly_preview3d::MaterialView;

use crate::rename_dialog::{button, modal_backdrop};
use crate::theme;
use crate::workspace::Workspace;

pub const PREVIEW_SIZE: u32 = 1024;
/// Fits with the name and hint lines in a 720 px tall window.
const VIEW_PX: f32 = 512.;

impl Workspace {
    pub fn render_preview(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(id) = self.preview else {
            self.viewer = None;
            return None;
        };
        let (name, src, t, files) = match &self.details {
            Some(d) if d.asset.id == id => (
                d.asset.name.clone(),
                crate::state::CardItem::from_asset(&d.asset).thumb_src,
                d.asset.asset_type,
                d.files.clone(),
            ),
            _ => return None,
        };
        let t = crate::viewer3d::viewer_type(t, &files);
        let is_3d = matches!(t, AssetType::Model | AssetType::Material | AssetType::Hdri);
        if is_3d {
            self.ensure_viewer(id, t, &files, cx);
        } else {
            self.viewer = None;
        }
        let (image, note): (AnyElement, String) = match self.viewer.as_ref().map(|v| (v.error.clone(), v.image.clone())) {
            Some((None, image)) => {
                let note = match (&image, t) {
                    (None, _) => "Loading 3D preview...".to_string(),
                    (Some(_), AssetType::Hdri) => "Drag to look around, scroll to zoom. Esc closes.".into(),
                    (Some(_), _) => "Drag to orbit, scroll to zoom. Esc closes.".into(),
                };
                let view = match &image {
                    Some(im) => img(ImageSource::Render(im.clone()))
                        .size(px(VIEW_PX))
                        .object_fit(ObjectFit::Contain)
                        .into_any_element(),
                    None => self.thumb_element(&src, t, PREVIEW_SIZE, VIEW_PX, cx),
                };
                let canvas = div()
                    .id("viewer3d")
                    .size(px(VIEW_PX))
                    .child(view)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            if let Some(v) = this.viewer.as_mut() {
                                v.dragging = Some((f32::from(ev.position.x), f32::from(ev.position.y)));
                            }
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if let Some(v) = this.viewer.as_mut() {
                                v.dragging = None;
                            }
                            // Final render at full quality.
                            this.update_view(cx, |_| {});
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                        let Some(v) = this.viewer.as_mut() else { return };
                        let Some((x0, y0)) = v.dragging else { return };
                        if ev.pressed_button != Some(MouseButton::Left) {
                            v.dragging = None;
                            this.update_view(cx, |_| {});
                            return;
                        }
                        let (x, y) = (f32::from(ev.position.x), f32::from(ev.position.y));
                        v.dragging = Some((x, y));
                        let (dx, dy) = (x - x0, y - y0);
                        this.update_view(cx, |view| {
                            view.yaw -= dx * 0.5;
                            view.pitch = (view.pitch + dy * 0.5).clamp(-89., 89.);
                        });
                    }))
                    .on_scroll(cx.listener(|this, ev: &ScrollEvent, window, cx| {
                        let dy = f32::from(ev.delta.pixel_delta(window.line_height()).y);
                        this.update_view(cx, |view| {
                            view.zoom = (view.zoom * (1. - dy * 0.002)).clamp(0.3, 4.);
                        });
                    }));
                (canvas.into_any_element(), note)
            }
            Some((Some(err), _)) => (
                self.thumb_element(&src, t, PREVIEW_SIZE, VIEW_PX, cx),
                format!("3D preview unavailable: {err}"),
            ),
            None => (self.thumb_element(&src, t, PREVIEW_SIZE, VIEW_PX, cx), "Press Esc to close.".into()),
        };
        let material_tabs = (t == AssetType::Material && self.viewer.as_ref().is_some_and(|v| v.error.is_none()))
            .then(|| {
                let current = self.viewer.as_ref().map(|v| v.view.material).unwrap_or_default();
                div().flex().flex_row().gap(px(8.)).children(
                    [(MaterialView::Sphere, "Sphere"), (MaterialView::Wall, "Wall"), (MaterialView::Map, "Map")]
                        .into_iter()
                        .map(|(m, label)| {
                            button(label, m == current)
                                .id(label)
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, _, cx| this.set_material_view(m, cx)))
                        }),
                )
            });
        // Lighting picker: the built-in studio or any indexed HDRI.
        let env_picker = self
            .viewer
            .as_ref()
            .filter(|v| t != AssetType::Hdri && v.error.is_none() && !v.envs.is_empty())
            .map(|v| {
                let current = v.env_choice;
                let names: Vec<(Option<usize>, String)> = std::iter::once((None, "Studio".to_string()))
                    .chain(v.envs.iter().enumerate().map(|(i, e)| (Some(i), e.0.clone())))
                    .collect();
                div()
                    .id("env-picker")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .max_w(px(VIEW_PX + 200.))
                    .overflow_x_scroll()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::text_tertiary())
                            .child(if v.env_loading { "Lighting (loading...)" } else { "Lighting" }),
                    )
                    .children(names.into_iter().map(|(choice, label)| {
                        let selected = choice == current;
                        div()
                            .id(gpui::ElementId::Name(format!("env-{choice:?}").into()))
                            .flex_none()
                            .px(px(10.))
                            .py(px(4.))
                            .rounded(px(4.))
                            .text_size(px(12.))
                            .cursor_pointer()
                            .bg(if selected { theme::accent() } else { theme::hover() })
                            .child(label)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| this.set_viewer_env(choice, cx)))
                    }))
            });
        Some(
            modal_backdrop(cx)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.preview = None;
                        this.viewer = None;
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(12.))
                        .child(image)
                        .children(material_tabs)
                        .children(env_picker)
                        .child(div().text_size(px(16.)).child(name))
                        .child(div().text_size(px(12.)).text_color(theme::text_tertiary()).child(note)),
                )
                .into_any_element(),
        )
    }
}
