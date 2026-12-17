//! Right-click menus for asset cards and tree folders, as a popover anchored
//! at the mouse. Confirmations use the native prompt.

use gpui::{
    AnyElement, Context, IntoElement, MouseButton, ParentElement, Pixels, Point, PromptLevel, Styled, Window,
    anchored, deferred, div, prelude::*, px,
};
use openpoly_fileops::{ClipboardMode, FileClipboard};
use std::path::PathBuf;

use crate::rename_dialog::RenameTarget;
use crate::tasks::run_backend;
use crate::theme;
use crate::workspace::Workspace;

#[derive(Debug, Clone)]
pub enum MenuTarget {
    Asset { id: i64, name: String },
    Folder { path: String, is_library: bool },
}

#[derive(Debug, Clone)]
pub struct ContextMenu {
    pub position: Point<Pixels>,
    pub target: MenuTarget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    Open,
    Reveal,
    CopyPath,
    CopyName,
    Preview,
    Rename,
    Delete,
    Cut,
    Copy,
    Paste,
    Refresh,
    Remove,
    NewFolder,
    FindSimilar,
    ShareTeam,
    Send(openpoly_dcc::DccKind),
}

impl Item {
    fn label(self, target: &MenuTarget) -> &'static str {
        match (self, target) {
            (Item::Open, _) => "Open",
            (Item::Reveal, MenuTarget::Asset { .. }) => "Open asset location",
            (Item::Reveal, _) => "Reveal in Explorer",
            (Item::CopyPath, _) => "Copy path",
            (Item::CopyName, _) => "Copy asset name",
            (Item::Preview, _) => "Preview",
            (Item::Rename, _) => "Rename",
            (Item::Delete, _) => "Delete",
            (Item::Cut, _) => "Cut",
            (Item::Copy, _) => "Copy",
            (Item::Paste, _) => "Paste",
            (Item::Refresh, _) => "Refresh folder",
            (Item::Remove, _) => "Remove from OpenPoly",
            (Item::NewFolder, _) => "New folder",
            (Item::FindSimilar, _) => "Find similar",
            (Item::ShareTeam, _) => "Share to team",
            (Item::Send(kind), _) => crate::dcc_popup::send_label(kind),
        }
    }
}

impl Workspace {
    pub fn render_context_menu(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.context_menu.clone()?;
        let items: Vec<Item> = match &menu.target {
            MenuTarget::Asset { .. } => vec![
                Item::Preview,
                Item::FindSimilar,
                Item::Open,
                Item::Reveal,
                Item::CopyPath,
                Item::CopyName,
                Item::Rename,
                Item::Cut,
                Item::Copy,
                Item::Delete,
                Item::ShareTeam,
                Item::Send(openpoly_dcc::DccKind::Blender),
                Item::Send(openpoly_dcc::DccKind::Cinema4d),
                Item::Send(openpoly_dcc::DccKind::Max),
            ],
            MenuTarget::Folder { is_library: true, .. } => {
                let mut v = vec![Item::Refresh, Item::NewFolder, Item::CopyPath, Item::Reveal];
                if self.clipboard.is_some() {
                    v.push(Item::Paste);
                }
                v.push(Item::Remove);
                v
            }
            MenuTarget::Folder { is_library: false, .. } => {
                let mut v = vec![Item::Refresh, Item::NewFolder, Item::CopyPath, Item::Reveal, Item::Cut, Item::Copy];
                if self.clipboard.is_some() {
                    v.push(Item::Paste);
                }
                v.push(Item::Rename);
                v.push(Item::Delete);
                v
            }
        };
        let target = menu.target.clone();
        let rows = items.into_iter().map(|item| {
            let target = target.clone();
            let label = item.label(&target);
            div()
                .px(px(12.))
                .py(px(6.))
                .rounded(px(6.))
                .text_size(px(13.))
                .text_color(if matches!(item, Item::Delete | Item::Remove) { theme::error_text() } else { theme::text() })
                .hover(|s| s.bg(theme::hover()))
                .child(label)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.context_menu = None;
                        this.run_menu_item(item, target.clone(), window, cx);
                        cx.notify();
                    }),
                )
        });
        Some(
            deferred(
                anchored().position(menu.position).snap_to_window().child(
                    div()
                        .min_w(px(200.))
                        .p(px(4.))
                        .rounded(px(10.))
                        .bg(theme::bg(theme::SURFACE_3))
                        .border_1()
                        .border_color(theme::border())
                        .shadow_lg()
                        .flex()
                        .flex_col()
                        .children(rows)
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            this.context_menu = None;
                            cx.notify();
                        })),
                ),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    fn run_menu_item(&mut self, item: Item, target: MenuTarget, window: &mut Window, cx: &mut Context<Self>) {
        match target {
            MenuTarget::Asset { id, name } => self.run_asset_item(item, id, name, window, cx),
            MenuTarget::Folder { path, is_library } => self.run_folder_item(item, path, is_library, window, cx),
        }
    }

    fn run_asset_item(&mut self, item: Item, id: i64, name: String, window: &mut Window, cx: &mut Context<Self>) {
        match item {
            Item::Preview => self.preview = Some(id),
            Item::FindSimilar => self.find_similar(id, name, cx),
            Item::ShareTeam => self.share_to_team(id, cx),
            Item::Send(kind) => self.send_to_dcc(id, kind, cx),
            Item::CopyName => self.copy_to_clipboard(name, cx),
            Item::Open => self.with_asset_paths(id, cx, |this, primary, _, cx| this.file_op_open(primary, cx)),
            Item::Reveal => self.with_asset_paths(id, cx, |this, primary, _, cx| this.file_op_reveal(primary, cx)),
            Item::CopyPath => self.with_asset_paths(id, cx, |this, primary, _, cx| {
                this.copy_to_clipboard(primary.to_string_lossy().to_string(), cx)
            }),
            Item::Cut | Item::Copy => {
                let mode = if item == Item::Cut { ClipboardMode::Cut } else { ClipboardMode::Copy };
                self.with_asset_paths(id, cx, move |this, _, files, cx| {
                    let n = files.len();
                    this.clipboard = Some(FileClipboard::new(mode, files));
                    this.info(format!("{n} file(s) ready to paste into a folder"), cx);
                });
            }
            Item::Rename => self.with_asset_paths(id, cx, move |this, primary, files, cx| {
                if files.len() != 1 {
                    this.error("Rename works on single-file assets. Rename the folder from the tree instead.", cx);
                    return;
                }
                this.open_rename(RenameTarget::Path(primary), cx);
            }),
            Item::Delete => {
                let answer = window.prompt(
                    PromptLevel::Warning,
                    &format!("Delete \"{name}\"?"),
                    Some("The asset's files are moved to the Recycle Bin."),
                    &["Delete", "Cancel"],
                    cx,
                );
                cx.spawn(async move |this, cx| {
                    if answer.await.ok() != Some(0) {
                        return;
                    }
                    let _ = this.update(cx, |this, cx| {
                        this.with_asset_paths(id, cx, |this, _, files, cx| this.file_op_delete(files, cx));
                    });
                })
                .detach();
            }
            _ => {}
        }
    }

    fn run_folder_item(&mut self, item: Item, path: String, is_library: bool, window: &mut Window, cx: &mut Context<Self>) {
        let p = PathBuf::from(&path);
        match item {
            Item::Refresh => {
                run_backend(&self.backend, cx, move |b| b.refresh(&path), |this, r, cx| match r {
                    Ok(()) => this.info("Refreshing folder", cx),
                    Err(err) => this.error(format!("Refresh failed: {err}"), cx),
                })
                .detach();
            }
            Item::CopyPath => self.copy_to_clipboard(path, cx),
            Item::Reveal => self.file_op_reveal(p, cx),
            Item::Open => self.file_op_open(p, cx),
            Item::Cut | Item::Copy => {
                let mode = if item == Item::Cut { ClipboardMode::Cut } else { ClipboardMode::Copy };
                self.clipboard = Some(FileClipboard::new(mode, vec![p]));
                self.info("Folder ready to paste", cx);
            }
            Item::Paste => self.file_op_paste(p, cx),
            Item::Rename => self.open_rename(RenameTarget::Path(p), cx),
            Item::NewFolder => self.open_rename(RenameTarget::NewFolder(p), cx),
            Item::Delete => {
                let answer = window.prompt(
                    PromptLevel::Warning,
                    &format!("Delete the folder \"{path}\"?"),
                    Some("The folder and everything in it are moved to the Recycle Bin."),
                    &["Delete", "Cancel"],
                    cx,
                );
                cx.spawn(async move |this, cx| {
                    if answer.await.ok() == Some(0) {
                        let _ = this.update(cx, |this, cx| this.file_op_delete(vec![p], cx));
                    }
                })
                .detach();
            }
            Item::Remove if is_library => self.confirm_remove_library(path, window, cx),
            _ => {}
        }
    }

    pub fn confirm_remove_library(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Remove \"{path}\" from OpenPoly?"),
            Some("The files stay on disk. Only the library entry and its index are removed."),
            &["Remove", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await.ok() != Some(0) {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                if this.state.folder.as_deref().is_some_and(|f| openpoly_index::relation::is_within(f, &path)) {
                    this.state.folder = None;
                    this.reset_grid(cx);
                }
                run_backend(&this.backend, cx, move |b| b.remove_directory(&path), |this, r, cx| match r {
                    Ok(_) => {
                        this.info("Library removed", cx);
                        this.reload_dirs(cx);
                        this.reload_settings_libraries(cx);
                    }
                    Err(err) => this.error(format!("Could not remove the library: {err}"), cx),
                })
                .detach();
            });
        })
        .detach();
    }

    // ---- file operations (errors become toasts) ----

    pub fn file_op_open(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        run_backend(&self.backend, cx, move |b| b.open_path(&path), |this, r, cx| {
            if let Err(err) = r {
                this.error(format!("Could not open: {err}"), cx);
            }
        })
        .detach();
    }

    pub fn file_op_reveal(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        run_backend(&self.backend, cx, move |b| b.reveal(&path), |this, r, cx| {
            if let Err(err) = r {
                this.error(format!("Could not reveal: {err}"), cx);
            }
        })
        .detach();
    }

    pub fn file_op_delete(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        run_backend(
            &self.backend,
            cx,
            move |b| paths.iter().filter_map(|p| b.delete_path(p).err().map(|e| e.to_string())).collect::<Vec<_>>(),
            |this, errors, cx| {
                if errors.is_empty() {
                    this.state.selected_asset = None;
                    this.details = None;
                    this.info("Moved to the Recycle Bin", cx);
                } else {
                    this.error(format!("Delete failed: {}", errors.join("; ")), cx);
                }
            },
        )
        .detach();
    }

    pub fn file_op_paste(&mut self, dest: PathBuf, cx: &mut Context<Self>) {
        let Some(clip) = self.clipboard.clone() else { return };
        if clip.mode == ClipboardMode::Cut {
            self.clipboard = None;
        }
        run_backend(&self.backend, cx, move |b| b.paste(&clip, &dest), |this, (ok, errors), cx| {
            if errors.is_empty() {
                this.info(format!("Pasted {} item(s)", ok.len()), cx);
            } else {
                this.error(format!("Paste failed: {}", errors.join("; ")), cx);
            }
        })
        .detach();
    }
}
