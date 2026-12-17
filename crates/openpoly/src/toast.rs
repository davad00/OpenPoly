//! Toast stack (bottom right), each toast closes after a few seconds.

use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, div, px};
use std::time::Duration;

use crate::theme;
use crate::workspace::Workspace;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Error,
}

pub struct Toast {
    pub id: u64,
    pub kind: ToastKind,
    pub text: String,
}

impl Workspace {
    pub fn toast(&mut self, kind: ToastKind, text: impl Into<String>, cx: &mut Context<Self>) {
        let text = text.into();
        if kind == ToastKind::Error {
            tracing::warn!("toast: {text}");
        }
        self.next_toast += 1;
        let id = self.next_toast;
        self.toasts.push(Toast { id, kind, text });
        if self.toasts.len() > 5 {
            self.toasts.remove(0);
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            let _ = this.update(cx, |this, cx| {
                this.toasts.retain(|t| t.id != id);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn info(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.toast(ToastKind::Info, text, cx);
    }

    pub fn error(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.toast(ToastKind::Error, text, cx);
    }

    pub fn render_toasts(&mut self, _cx: &mut Context<Self>) -> AnyElement {
        div()
            .absolute()
            .bottom(px(16.))
            .right(px(16.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(self.toasts.iter().map(|t| {
                div()
                    .max_w(px(420.))
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(px(10.))
                    .bg(theme::bg(theme::SURFACE_4))
                    .border_1()
                    .border_color(if t.kind == ToastKind::Error { theme::error_text() } else { theme::border() })
                    .text_size(px(13.))
                    .text_color(if t.kind == ToastKind::Error { theme::error_text() } else { theme::text() })
                    .child(t.text.clone())
            }))
            .into_any_element()
    }
}
