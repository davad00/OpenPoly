//! Left sidebar (width 78): page buttons, DCC connection tiles, settings.

use gpui::{AnyElement, Context, IntoElement, MouseButton, ParentElement, Styled, div, prelude::*, px};

use openpoly_dcc::DccKind;

use crate::state::Tab;
use crate::theme;
use crate::workspace::Workspace;

/// DCC connection tiles; a click opens the connections popup.
const DCCS: &[(&str, DccKind)] = &[("Blender", DccKind::Blender), ("C4D", DccKind::Cinema4d), ("3ds Max", DccKind::Max)];

impl Workspace {
    pub fn render_sidebar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let active = self.state.tab;
        let button = |label: &'static str, t: Tab, cx: &mut Context<Self>| {
            div()
                .w(px(62.))
                .py(px(10.))
                .rounded(px(10.))
                .flex()
                .justify_center()
                .text_size(px(12.))
                .when(t == active, |d| d.bg(theme::selection()))
                .hover(|s| s.bg(theme::hover()))
                .child(label)
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| this.set_tab(t, window, cx)))
        };
        let states: Vec<bool> = DCCS.iter().map(|(_, k)| self.dcc_connected(*k)).collect();
        let tiles = DCCS.iter().zip(states).map(|((label, _), on)| {
            div()
                .rounded(px(8.))
                .hover(|s| s.bg(theme::hover()))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.open_dcc_popup(cx)))
                .w(px(62.))
                .py(px(6.))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(2.))
                .text_size(px(11.))
                .text_color(theme::text_secondary())
                .child(div().size(px(8.)).rounded_full().bg(if on { gpui::rgb(0x4CD964) } else { theme::bg(theme::SURFACE_4) }))
                .child(*label)
        }).collect::<Vec<_>>();
        div()
            .w(px(theme::SIDEBAR_WIDTH))
            .flex_none()
            .h_full()
            .py(px(8.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .border_r_1()
            .border_color(theme::border())
            .bg(theme::bg(theme::SURFACE_1))
            .child(button("Local", Tab::Local, cx))
            .child(button("Online", Tab::Online, cx))
            .child(button("Create", Tab::Create, cx))
            .child(button("Sync", Tab::Sync, cx))
            .child(button("Team", Tab::Team, cx))
            .child(div().flex_1())
            .children(tiles)
            .child(
                div()
                    .w(px(62.))
                    .py(px(10.))
                    .rounded(px(10.))
                    .flex()
                    .justify_center()
                    .text_size(px(12.))
                    .hover(|s| s.bg(theme::hover()))
                    .child("Settings")
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.open_settings(cx))),
            )
            .into_any_element()
    }
}
