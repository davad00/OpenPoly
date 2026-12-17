//! Local page: navigation tree | command bar + grid | details panel, or the
//! first-run empty state when no library exists.

use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, Window, div};

use crate::workspace::Workspace;

impl Workspace {
    pub fn render_local_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.dirs_loaded && self.dirs.is_empty() {
            return crate::empty_state::add_first_folder(cx);
        }
        let center = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(self.render_command_bar(cx))
            .child(div().flex_1().min_h_0().flex().child(self.render_grid(window, cx)));
        div()
            .size_full()
            .flex()
            .flex_row()
            .child(self.render_nav(cx))
            .child(center)
            .child(self.render_details(cx))
            .into_any_element()
    }
}
