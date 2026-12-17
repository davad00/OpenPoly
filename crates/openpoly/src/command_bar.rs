//! Command bar: breadcrumb, folder search, type chips, extension filter,
//! sort and reverse, show hidden.

use gpui::{AnyElement, Context, IntoElement, MouseButton, ParentElement, Styled, div, prelude::*, px};

use crate::state::{Sort, TYPE_FILTERS, type_key};
use crate::tasks::run_backend;
use crate::theme;
use crate::workspace::Workspace;

pub fn chip(label: String, on: bool) -> gpui::Div {
    div()
        .px(px(10.))
        .py(px(4.))
        .rounded(px(14.))
        .text_size(px(12.))
        .border_1()
        .border_color(if on { theme::accent() } else { theme::border() })
        .when(on, |d| d.bg(theme::selection()))
        .when(!on, |d| d.text_color(theme::text_secondary()))
        .hover(|s| s.bg(theme::hover()))
        .child(label)
}

impl Workspace {
    fn breadcrumb(&self) -> String {
        let Some(folder) = &self.state.folder else { return "All".into() };
        match self.dirs.iter().find(|d| &d.absolute_path == folder) {
            Some(d) => std::iter::once("All".to_string()).chain(d.hierarchy_names.iter().cloned()).collect::<Vec<_>>().join(" › "),
            None => format!("All › {folder}"),
        }
    }

    pub fn render_command_bar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let all_types = self.state.types.is_empty();
        let mut types = vec![chip("All".into(), all_types)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.state.types.clear();
                    this.reset_grid(cx);
                }),
            )
            .into_any_element()];
        for t in TYPE_FILTERS {
            let key = type_key(*t);
            let on = self.state.types.contains(key);
            types.push(
                chip(t.label().to_string(), on)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if !this.state.types.remove(key) {
                                this.state.types.insert(key);
                            }
                            this.reset_grid(cx);
                        }),
                    )
                    .into_any_element(),
            );
        }
        let exts = self.grid.available_extensions.clone();
        let ext_chips = exts.into_iter().take(16).map(|e| {
            let on = self.state.extensions.contains(&e);
            let key = e.clone();
            chip(format!(".{e}"), on).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    if !this.state.extensions.remove(&key) {
                        this.state.extensions.insert(key.clone());
                    }
                    this.reset_grid(cx);
                }),
            )
        });
        let tiling_chips = self.backend.settings().use_tiling_detection().then(|| {
            [(true, "Tiling"), (false, "Non-tiling")].map(|(value, label)| {
                chip(label.into(), self.state.tiling == Some(value)).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.state.tiling = if this.state.tiling == Some(value) { None } else { Some(value) };
                        this.reset_grid(cx);
                    }),
                )
            })
        });
        let sort = self.state.sort;
        let hidden = self.backend.settings().display_hidden_assets();
        let filtered = !self.state.types.is_empty() || !self.state.extensions.is_empty() || self.state.tiling.is_some();
        let total = self.grid.total.unwrap_or(0);
        div()
            .w_full()
            .flex_none()
            .px(px(12.))
            .py(px(10.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .border_b_1()
            .border_color(theme::border())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().text_size(px(14.)).child(self.breadcrumb()))
                    .child(div().text_size(px(12.)).text_color(theme::text_tertiary()).child(format!("{total} assets")))
                    .child(div().w(px(280.)).child(self.folder_input.clone())),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .children(types)
                    .child(div().w(px(12.)))
                    .children(ext_chips)
                    .children(tiling_chips.into_iter().flatten())
                    .children(filtered.then(|| {
                        chip("Reset filters".into(), false).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.state.types.clear();
                                this.state.extensions.clear();
                                this.state.tiling = None;
                                this.reset_grid(cx);
                            }),
                        )
                    }))
                    .child(div().flex_1())
                    .child(
                        chip(format!("Sort: {}", sort.label()), false).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.state.sort = if this.state.sort == Sort::Name { Sort::Modified } else { Sort::Name };
                                this.reset_grid(cx);
                            }),
                        ),
                    )
                    .child(chip(if self.state.reverse { "↑ Reverse".into() } else { "↓ Reverse".into() }, self.state.reverse).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.state.reverse = !this.state.reverse;
                            this.reset_grid(cx);
                        }),
                    ))
                    .child(chip("Show hidden".into(), hidden).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            run_backend(&this.backend, cx, move |b| b.settings().set_display_hidden_assets(!hidden), |this, _, cx| {
                                this.reload_dirs(cx);
                                this.reset_grid(cx);
                            })
                            .detach();
                        }),
                    )),
            )
            .into_any_element()
    }
}
