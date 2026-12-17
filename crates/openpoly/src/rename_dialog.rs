//! Rename dialog with a TextInput (Enter confirms, Esc cancels).

use gpui::{
    AnyElement, Context, Entity, Focusable, IntoElement, MouseButton, ParentElement, Styled, Subscription, Window,
    div, prelude::*, px,
};
use std::path::PathBuf;

use crate::tasks::run_backend;
use crate::text_input::{TextInput, TextInputEvent};
use crate::theme;
use crate::workspace::Workspace;

#[derive(Debug, Clone)]
pub enum RenameTarget {
    Path(PathBuf),
    /// Create a folder inside this one.
    NewFolder(PathBuf),
}

pub struct RenameDialog {
    pub target: RenameTarget,
    pub input: Entity<TextInput>,
    pub focused: bool,
    _sub: Subscription,
}

pub fn button(label: &'static str, primary: bool) -> gpui::Div {
    div()
        .px(px(16.))
        .py(px(6.))
        .rounded(px(16.))
        .text_size(px(13.))
        .bg(if primary { theme::accent() } else { theme::bg(theme::SURFACE_3) })
        .hover(|s| s.bg(theme::bg(theme::SURFACE_4)))
        .child(label)
}

impl Workspace {
    pub fn open_rename(&mut self, target: RenameTarget, cx: &mut Context<Self>) {
        let current = match &target {
            RenameTarget::Path(path) => path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
            RenameTarget::NewFolder(_) => "New folder".to_string(),
        };
        let input = cx.new(|cx| {
            let mut t = TextInput::new("New name", cx);
            t.set_text(&current, cx);
            t
        });
        let sub = cx.subscribe(&input, |this: &mut Self, _, ev: &TextInputEvent, cx| match ev {
            TextInputEvent::Submitted => this.confirm_rename(cx),
            TextInputEvent::Cancelled => {
                this.rename = None;
                cx.notify();
            }
            TextInputEvent::Changed => {}
        });
        self.rename = Some(RenameDialog { target, input, focused: false, _sub: sub });
        cx.notify();
    }

    fn confirm_rename(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.rename.take() else { return };
        let new_name = dialog.input.read(cx).text().trim().to_string();
        if new_name.is_empty() {
            self.error("The name cannot be empty", cx);
            return;
        }
        match dialog.target {
            RenameTarget::Path(path) => {
                run_backend(&self.backend, cx, move |b| b.rename_path(&path, &new_name), |this, r, cx| match r {
                    Ok(p) => this.info(format!("Renamed to {}", p.display()), cx),
                    Err(err) => this.error(format!("Rename failed: {err}"), cx),
                })
                .detach();
            }
            RenameTarget::NewFolder(parent) => {
                run_backend(
                    &self.backend,
                    cx,
                    move |b| {
                        let made = openpoly_fileops::create_folder(&parent, &new_name).map_err(|e| e.to_string())?;
                        // The watcher may be off: index the parent now.
                        if let Err(err) = b.refresh(&parent.to_string_lossy()) {
                            tracing::warn!("refresh after creating {} failed: {err}", made.display());
                        }
                        Ok::<_, String>(made)
                    },
                    |this, r, cx| match r {
                        Ok(p) => {
                            this.info(format!("Created {}", p.display()), cx);
                            this.reload_dirs(cx);
                        }
                        Err(err) => this.error(format!("Could not create the folder: {err}"), cx),
                    },
                )
                .detach();
            }
        }
        cx.notify();
    }

    pub fn render_rename(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.rename.as_mut()?;
        let input = dialog.input.clone();
        if !dialog.focused {
            dialog.focused = true;
            let fh = input.focus_handle(cx);
            cx.defer(move |cx| {
                if let Some(w) = cx.active_window() {
                    let _ = w.update(cx, |_, window, cx| window.focus(&fh, cx));
                }
            });
        }
        let (title, action) = match &dialog.target {
            RenameTarget::Path(path) => (format!("Rename {}", path.display()), "Rename"),
            RenameTarget::NewFolder(parent) => (format!("New folder in {}", parent.display()), "Create"),
        };
        Some(
            modal_backdrop(cx)
                .child(
                    div()
                        .w(px(460.))
                        .p(px(20.))
                        .rounded(px(14.))
                        .bg(theme::bg(theme::SURFACE_2))
                        .border_1()
                        .border_color(theme::border())
                        .flex()
                        .flex_col()
                        .gap(px(14.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(div().text_size(px(16.)).child(title))
                        .child(input)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .justify_end()
                                .gap(px(8.))
                                .child(button("Cancel", false).on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.rename = None;
                                        cx.notify();
                                    }),
                                ))
                                .child(button(action, true).on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| this.confirm_rename(cx)),
                                )),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// Full-window dimmed layer that centres its child and swallows clicks.
pub fn modal_backdrop(_cx: &mut Context<Workspace>) -> gpui::Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .bg(theme::overlay())
        .flex()
        .items_center()
        .justify_center()
        .occlude()
}

#[allow(dead_code)]
fn _unused(_: &mut Window) {}
