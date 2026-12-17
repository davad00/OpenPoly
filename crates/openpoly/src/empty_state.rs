//! Empty states: first run ("AddFirstFolderComponent") and no assets found.

use gpui::{AnyElement, Context, IntoElement, MouseButton, ParentElement, Styled, div, prelude::*, px};

use crate::theme;
use crate::workspace::Workspace;

pub fn add_first_folder(cx: &mut Context<Workspace>) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .w(px(520.))
                .p(px(40.))
                .rounded(px(20.))
                .border_2()
                .border_dashed()
                .border_color(theme::border_heavy())
                .bg(theme::bg(theme::SURFACE_1))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(16.))
                .child(div().text_size(px(20.)).child("Set up your first library"))
                .child(
                    div()
                        .text_color(theme::text_secondary())
                        .child("Drag or select a folder here to set up your first library."),
                )
                .child(
                    div()
                        .px(px(20.))
                        .py(px(8.))
                        .rounded(px(18.))
                        .bg(theme::accent())
                        .hover(|s| s.bg(theme::bg(theme::ACCENT_LIGHT)))
                        .child("Browse Folder")
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| this.browse_for_library(window, cx)),
                        ),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme::text_tertiary())
                        .child("You can always add additional libraries later."),
                ),
        )
        .into_any_element()
}

pub fn no_assets(no_libraries: bool, _cx: &mut Context<Workspace>) -> AnyElement {
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .child(div().text_size(px(16.)).child("No assets found"))
        .child(div().text_color(theme::text_tertiary()).child(if no_libraries {
            "Add a library to get started."
        } else {
            "Try another folder or reset the filters. Libraries that are still indexing fill in as they are scanned."
        }))
        .into_any_element()
}
