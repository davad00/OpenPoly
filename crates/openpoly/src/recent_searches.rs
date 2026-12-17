//! Recent searches panel (search_history.txt, newest first; click re-runs).

use gpui::{AnyElement, Context, IntoElement, MouseButton, ParentElement, Styled, div, prelude::*, px};

use crate::tasks::run_backend;
use crate::theme;
use crate::workspace::Workspace;

impl Workspace {
    pub fn reload_history(&mut self, cx: &mut Context<Self>) {
        run_backend(&self.backend, cx, |b| b.history(), |this, h, _cx| this.history = h).detach();
    }

    pub fn render_recent_searches(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.history.iter().map(|e| {
            let q = e.query.clone();
            div()
                .px(px(10.))
                .py(px(6.))
                .rounded(px(8.))
                .text_size(px(13.))
                .text_color(theme::text_secondary())
                .hover(|s| s.bg(theme::hover()))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(format!("↺  {}", e.query))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        let input = this.search.input.clone();
                        input.update(cx, |t, cx| t.set_text(&q, cx));
                        this.run_search(q.clone(), true, cx);
                    }),
                )
        });
        div()
            .w(px(theme::NAV_WIDTH))
            .flex_none()
            .h_full()
            .p(px(12.))
            .border_r_1()
            .border_color(theme::border())
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(div().text_size(px(16.)).pb(px(8.)).child("Search"))
            .child(div().text_size(px(12.)).text_color(theme::text_tertiary()).child("Recent searches"))
            .children(rows)
            .children(self.history.is_empty().then(|| {
                div().text_size(px(12.)).text_color(theme::text_tertiary()).child("No searches yet. Press Enter to save one.")
            }))
            .into_any_element()
    }
}
