//! Top bar (height 58): logo, tabs, global search shortcut, settings.

use gpui::{AnyElement, Context, IntoElement, MouseButton, ParentElement, Styled, div, prelude::*, px};

use crate::state::Tab;
use crate::theme;
use crate::workspace::Workspace;

impl Workspace {
    pub fn render_topbar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let tab = |label: &'static str, t: Tab, active: Tab, cx: &mut Context<Self>| {
            div()
                .px(px(14.))
                .py(px(6.))
                .rounded(px(16.))
                .text_size(px(13.))
                .when(t == active, |d| d.bg(theme::bg(theme::SURFACE_3)))
                .when(t != active, |d| d.text_color(theme::text_secondary()))
                .hover(|s| s.bg(theme::hover()))
                .child(label)
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| this.set_tab(t, window, cx)))
        };
        let active = self.state.tab;
        div()
            .h(px(theme::TOPBAR_HEIGHT))
            .flex_none()
            .w_full()
            .px(px(16.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .border_b_1()
            .border_color(theme::border())
            .bg(theme::bg(theme::SURFACE_1))
            .child(div().text_size(px(16.)).pr(px(16.)).child("OpenPoly"))
            .child(tab("Local", Tab::Local, active, cx))
            .child(tab("Search", Tab::Search, active, cx))
            .child(tab("Online", Tab::Online, active, cx))
            .child(tab("Create", Tab::Create, active, cx))
            .child(tab("Sync", Tab::Sync, active, cx))
            .child(tab("Team", Tab::Team, active, cx))
            .child(div().flex_1())
            .child(
                div()
                    .w(px(320.))
                    .px(px(14.))
                    .py(px(6.))
                    .rounded(px(18.))
                    .bg(theme::bg(theme::SURFACE_2))
                    .border_1()
                    .border_color(theme::border())
                    .text_color(theme::text_tertiary())
                    .hover(|s| s.border_color(theme::border_heavy()))
                    .child("Search all assets…")
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| this.set_tab(Tab::Search, window, cx)),
                    ),
            )
            .child(
                div()
                    .px(px(12.))
                    .py(px(6.))
                    .rounded(px(16.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .hover(|s| s.bg(theme::hover()))
                    .child(div().size(px(8.)).rounded_full().bg(if self.connected.iter().any(|(_, n)| openpoly_dcc::DccKind::from_client(n).is_some()) {
                        gpui::rgb(0x4CD964)
                    } else {
                        theme::bg(theme::SURFACE_4)
                    }))
                    .child("Connections")
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.open_dcc_popup(cx))),
            )
            .child(
                div()
                    .px(px(12.))
                    .py(px(6.))
                    .rounded(px(16.))
                    .hover(|s| s.bg(theme::hover()))
                    .child("Settings")
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.open_settings(cx))),
            )
            .into_any_element()
    }
}
