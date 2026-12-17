//! Stub page: the Online page when the online library is turned off.

use gpui::{AnyElement, IntoElement, ParentElement, Styled, div, px};

use crate::theme;

fn stub(title: &'static str, text: &'static str, button: &'static str) -> AnyElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(14.))
        .child(div().text_size(px(20.)).child(title))
        .child(div().max_w(px(520.)).text_color(theme::text_secondary()).child(text))
        .child(
            div()
                .px(px(20.))
                .py(px(8.))
                .rounded(px(18.))
                .bg(theme::bg(theme::SURFACE_3))
                .text_color(theme::text_tertiary())
                .child(button),
        )
        .into_any_element()
}

/// Shown when `OPENPOLY_OFFLINE` is set or the HTTP client failed.
pub fn online_disabled_page() -> AnyElement {
    stub(
        "Online Assets",
        "The online library is turned off (OPENPOLY_OFFLINE is set, or the HTTP client could not start). Unset OPENPOLY_OFFLINE to browse Poliigon, Poly Haven and ambientCG.",
        "Log in (disabled)",
    )
}
