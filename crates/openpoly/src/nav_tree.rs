//! Navigation tree: "All Assets", libraries and their folders with asset
//! counts, scan/error state, context menu; and the add-library flow.

use gpui::{
    AnyElement, AppContext, Context, IntoElement, MouseButton, MouseDownEvent, ParentElement, PathPromptOptions,
    PromptLevel, Styled, Window, div, prelude::*, px,
};
use openpoly_core::{DirState, Directory};
use serde_json::Value;
use std::collections::HashMap;

use crate::context_menu::{ContextMenu, MenuTarget};
use crate::tasks::run_backend;
use crate::theme;
use crate::workspace::Workspace;

impl Workspace {
    pub fn reload_dirs(&mut self, cx: &mut Context<Self>) {
        self.dirs_task = Some(run_backend(
            &self.backend,
            cx,
            |b| {
                let dirs = b.all_directories()?;
                let paths: Vec<String> = dirs.iter().map(|d| d.absolute_path.clone()).collect();
                let counts = b.asset_counts(&paths)?;
                Ok::<_, openpoly_server::BackendError>((dirs, counts))
            },
            |this, r, cx| match r {
                Ok((dirs, counts)) => {
                    this.dirs = dirs;
                    this.counts = counts;
                    this.dirs_loaded = true;
                }
                Err(err) => this.error(format!("Could not load libraries: {err}"), cx),
            },
        ));
    }

    pub fn set_folder(&mut self, folder: Option<String>, cx: &mut Context<Self>) {
        if self.state.folder != folder {
            self.state.folder = folder;
            self.reset_grid(cx);
        }
    }

    /// "Browse Folder": native folder picker, then the add flow.
    pub fn browse_for_library(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Add library".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, window, cx| this.add_library(path.to_string_lossy().to_string(), window, cx));
        })
        .detach();
    }

    /// Add flow from the `check_directory` relation: new → added; parent →
    /// confirm and replace the libraries inside; child → select it;
    /// exists / excluded → toast.
    pub fn add_library(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let backend = self.backend.clone();
        cx.spawn_in(window, async move |this, cx| {
            let p = path.clone();
            let b = backend.clone();
            let r = cx.background_spawn(async move { b.add_directory(&p) }).await;
            let _ = this.update_in(cx, |this, window, cx| match r {
                Err(err) => this.error(format!("Could not add {path}: {err}"), cx),
                Ok(v) => this.on_add_result(path.clone(), v, window, cx),
            });
        })
        .detach();
    }

    fn on_add_result(&mut self, path: String, v: Value, window: &mut Window, cx: &mut Context<Self>) {
        match v.get("relation").and_then(Value::as_str).unwrap_or_default() {
            "new" => {
                self.info(format!("Added library {path}. Indexing started."), cx);
                self.reload_dirs(cx);
                self.reload_settings_libraries(cx);
            }
            "exists" => self.info(format!("{path} is already a library"), cx),
            "excluded" => self.error(
                v.get("message").and_then(Value::as_str).unwrap_or("This folder cannot be added").to_string(),
                cx,
            ),
            "child" => {
                if let Some(ids) = v.get("hierarchy_ids").and_then(Value::as_array) {
                    self.expanded.extend(ids.iter().filter_map(Value::as_i64));
                }
                self.info(format!("{path} is already inside a library; showing it"), cx);
                self.state.tab = crate::state::Tab::Local;
                self.set_folder(Some(path), cx);
            }
            "parent" => {
                let names: Vec<String> = v
                    .get("toplevel_dir_names")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|n| n.as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                let answer = window.prompt(
                    PromptLevel::Warning,
                    &format!("{path} contains existing libraries"),
                    Some(&format!("Replace {} with this folder?", names.join(", "))),
                    &["Replace", "Cancel"],
                    cx,
                );
                cx.spawn(async move |this, cx| {
                    if answer.await.ok() != Some(0) {
                        return;
                    }
                    let _ = this.update(cx, |this, cx| {
                        let p = path.clone();
                        run_backend(&this.backend, cx, move |b| b.add_directory_replacing_children(&p), move |this, r, cx| {
                            match r {
                                Ok(_) => {
                                    this.info(format!("Added library {path}"), cx);
                                    this.reload_dirs(cx);
                                    this.reload_settings_libraries(cx);
                                }
                                Err(err) => this.error(format!("Could not add {path}: {err}"), cx),
                            }
                        })
                        .detach();
                    });
                })
                .detach();
            }
            other => self.error(format!("Unexpected answer adding {path}: {other}"), cx),
        }
        cx.notify();
    }

    fn tree_rows(&self) -> Vec<(Directory, usize)> {
        let mut children: HashMap<Option<i64>, Vec<&Directory>> = HashMap::new();
        for d in &self.dirs {
            let parent = if d.is_toplevel() { None } else { d.parent_id };
            children.entry(parent).or_default().push(d);
        }
        for v in children.values_mut() {
            v.sort_by_key(|d| d.display_name.to_lowercase());
        }
        let mut out = Vec::new();
        fn walk(
            parent: Option<i64>,
            depth: usize,
            children: &HashMap<Option<i64>, Vec<&Directory>>,
            expanded: &std::collections::HashSet<i64>,
            out: &mut Vec<(Directory, usize)>,
        ) {
            for d in children.get(&parent).map(Vec::as_slice).unwrap_or_default() {
                out.push(((*d).clone(), depth));
                if expanded.contains(&d.id) {
                    walk(Some(d.id), depth + 1, children, expanded, out);
                }
            }
        }
        walk(None, 0, &children, &self.expanded, &mut out);
        out
    }

    pub fn render_nav(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.tree_rows();
        let has_children: std::collections::HashSet<i64> = self.dirs.iter().filter_map(|d| (!d.is_toplevel()).then_some(d.parent_id).flatten()).collect();
        let all_selected = self.state.folder.is_none();
        let total: u64 = self.dirs.iter().filter(|d| d.is_toplevel()).map(|d| self.counts.get(&d.absolute_path).copied().unwrap_or(0)).sum();
        let row_views = rows.into_iter().map(|(d, depth)| {
            let selected = self.state.folder.as_deref() == Some(d.absolute_path.as_str());
            let count = self.counts.get(&d.absolute_path).copied().unwrap_or(0);
            let expandable = has_children.contains(&d.id);
            let expanded = self.expanded.contains(&d.id);
            let id = d.id;
            let path = d.absolute_path.clone();
            let path_menu = path.clone();
            let is_library = d.is_toplevel();
            let state_mark = match d.state {
                DirState::Scanning | DirState::Pending => Some(("⟳", theme::text_tertiary())),
                DirState::Error => Some(("⚠", theme::error_text())),
                DirState::Ready => None,
            };
            let name = if d.display_name.is_empty() { d.name.clone() } else { d.display_name.clone() };
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .pl(px(8. + depth as f32 * 14.))
                .pr(px(8.))
                .py(px(4.))
                .rounded(px(6.))
                .text_size(px(13.))
                .when(selected, |s| s.bg(theme::selection()))
                .hover(|s| s.bg(theme::hover()))
                .child(
                    div()
                        .w(px(14.))
                        .text_color(theme::text_tertiary())
                        .child(if expandable { if expanded { "▾" } else { "▸" } } else { "" })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if !this.expanded.remove(&id) {
                                    this.expanded.insert(id);
                                }
                                cx.notify();
                            }),
                        ),
                )
                .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(name))
                .children(state_mark.map(|(m, c)| div().text_color(c).child(m)))
                .child(div().text_size(px(11.)).text_color(theme::text_tertiary()).child(count.to_string()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.context_menu = None;
                        this.set_folder(Some(path.clone()), cx);
                        if expandable {
                            this.expanded.insert(id);
                        }
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        this.context_menu = Some(ContextMenu {
                            position: ev.position,
                            target: MenuTarget::Folder { path: path_menu.clone(), is_library },
                        });
                        cx.notify();
                    }),
                )
        });
        div()
            .w(px(theme::NAV_WIDTH))
            .flex_none()
            .h_full()
            .border_r_1()
            .border_color(theme::border())
            .flex()
            .flex_col()
            .child(div().px(px(12.)).pt(px(14.)).pb(px(8.)).text_size(px(16.)).child("Local Assets"))
            .child(
                div()
                    .mx(px(4.))
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .flex()
                    .flex_row()
                    .when(all_selected, |s| s.bg(theme::selection()))
                    .hover(|s| s.bg(theme::hover()))
                    .child(div().flex_1().child("All Assets"))
                    .child(div().text_size(px(11.)).text_color(theme::text_tertiary()).child(total.to_string()))
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.set_folder(None, cx))),
            )
            .child(div().id("nav-tree").flex_1().overflow_y_scroll().px(px(4.)).children(row_views))
            .child(
                div()
                    .m(px(10.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(18.))
                    .border_1()
                    .border_color(theme::border_heavy())
                    .flex()
                    .justify_center()
                    .hover(|s| s.bg(theme::hover()))
                    .child("Browse Folder")
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.browse_for_library(window, cx))),
            )
            .into_any_element()
    }
}
