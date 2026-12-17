//! DCC connections popup (top bar "Connections" / sidebar tiles): detected
//! Blender, Cinema 4D and 3ds Max versions, plugin state, live connection,
//! plugin install from a package file, and the importer tray. Also the
//! "Send to <DCC>" action used by the details panel and the card menu.

use gpui::{
    AnyElement, Context, IntoElement, MouseButton, ParentElement, PathPromptOptions, Styled, Window, div, prelude::*, px,
};
use openpoly_core::Asset;
use openpoly_dcc::{DccKind, DccStatus, SendOutcome, TRAY_CAP};
use std::path::PathBuf;

use crate::rename_dialog::{button, modal_backdrop};
use crate::tasks::run_backend;
use crate::theme;
use crate::workspace::Workspace;

#[derive(Default)]
pub struct DccPopup {
    pub statuses: Vec<DccStatus>,
    pub tray: Vec<Asset>,
    pub loading: bool,
}

pub fn send_label(kind: DccKind) -> &'static str {
    match kind {
        DccKind::Blender => "Send to Blender",
        DccKind::Cinema4d => "Send to Cinema 4D",
        DccKind::Max => "Send to 3ds Max",
    }
}

fn dot(on: bool) -> gpui::Div {
    div().size(px(8.)).flex_none().rounded_full().bg(if on { gpui::rgb(0x4CD964) } else { theme::bg(theme::SURFACE_4) })
}

impl Workspace {
    /// Whether a plugin session of `kind` is connected right now.
    pub fn dcc_connected(&self, kind: DccKind) -> bool {
        self.connected.iter().any(|(_, name)| DccKind::from_client(name) == Some(kind))
    }

    pub fn open_dcc_popup(&mut self, cx: &mut Context<Self>) {
        self.context_menu = None;
        if self.dcc_popup.is_none() {
            self.dcc_popup = Some(DccPopup::default());
        }
        self.reload_dcc(cx);
        cx.notify();
    }

    pub fn reload_dcc(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.dcc_popup.as_mut() else { return };
        p.loading = true;
        run_backend(
            &self.backend,
            cx,
            |b| (b.dcc_statuses(), b.tray_assets()),
            |this, (statuses, tray), cx| {
                let Some(p) = this.dcc_popup.as_mut() else { return };
                p.loading = false;
                p.statuses = statuses;
                match tray {
                    Ok(t) => p.tray = t,
                    Err(err) => this.error(format!("Could not read the importer: {err}"), cx),
                }
            },
        )
        .detach();
    }

    /// "Send to <DCC>" on a background thread, with a result toast.
    pub fn send_to_dcc(&mut self, id: i64, kind: DccKind, cx: &mut Context<Self>) {
        run_backend(&self.backend, cx, move |b| b.send_to_dcc(id, kind), move |this, r, cx| {
            match r {
                Ok(SendOutcome::Sent(_)) => this.info(format!("Sent to {}", kind.label()), cx),
                Ok(SendOutcome::Queued) => this.info(
                    format!("Open {} with the Polydex plugin; the asset is waiting in the importer.", kind.label()),
                    cx,
                ),
                Err(err) => this.error(err.to_string(), cx),
            }
            this.reload_dcc(cx);
        })
        .detach();
    }

    fn tray_remove(&mut self, id: i64, cx: &mut Context<Self>) {
        run_backend(&self.backend, cx, move |b| b.tray_remove(id), |this, r, cx| {
            if let Err(err) = r {
                this.error(format!("Could not remove from the importer: {err}"), cx);
            }
            this.reload_dcc(cx);
        })
        .detach();
    }

    /// "Install plugin…": pick a `.zip` / `.mzp` package, then install it.
    fn pick_and_install(&mut self, kind: DccKind, version: String, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(format!("Install {} plugin", kind.label()).into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| this.install_package(kind, version, path, cx));
        })
        .detach();
    }

    fn install_package(&mut self, kind: DccKind, version: String, path: PathBuf, cx: &mut Context<Self>) {
        let ok_ext = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip") || e.eq_ignore_ascii_case("mzp"));
        if !ok_ext {
            self.error("Choose the plugin package (.zip, or .mzp for 3ds Max)", cx);
            return;
        }
        self.info(format!("Installing the {} plugin…", kind.label()), cx);
        run_backend(&self.backend, cx, move |b| b.dcc_install(kind, &version, &path), move |this, r, cx| {
            match r {
                Ok(dests) => this.info(
                    format!("{} plugin installed to {}. Restart {} to load it.", kind.label(), dests.first().map(|d| d.display().to_string()).unwrap_or_default(), kind.label()),
                    cx,
                ),
                Err(err) => this.error(format!("Install failed: {err}"), cx),
            }
            this.reload_dcc(cx);
        })
        .detach();
    }

    fn render_dcc_tile(&self, s: &DccStatus, cx: &mut Context<Self>) -> AnyElement {
        let kind = s.kind;
        let live = self.dcc_connected(kind) || s.versions.iter().any(|(_, v)| v.connected);
        let rows: Vec<AnyElement> = if s.versions.is_empty() {
            vec![div().text_size(px(12.)).text_color(theme::text_tertiary()).child("Not found on this computer").into_any_element()]
        } else {
            s.versions
                .iter()
                .map(|(version, st)| {
                    let label = format!("{} {version}", kind.label());
                    let detail = if !st.supported {
                        "Not supported".to_string()
                    } else if st.plugin_installed {
                        format!("Plugin {}", st.plugin_version.clone().unwrap_or_else(|| "installed".into()))
                    } else {
                        "Plugin not installed".to_string()
                    };
                    let state = if st.connected {
                        "Connected"
                    } else if st.connected_before {
                        "Connected before"
                    } else {
                        ""
                    };
                    let v = version.clone();
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .py(px(4.))
                        .text_size(px(12.))
                        .child(dot(st.connected))
                        .child(div().w(px(130.)).flex_none().child(label))
                        .child(div().flex_1().min_w_0().text_color(theme::text_secondary()).child(detail))
                        .child(div().text_color(theme::text_tertiary()).child(state))
                        .when(st.supported, |d| {
                            d.child(
                                button(if st.plugin_installed { "Reinstall…" } else { "Install plugin…" }, false).on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| this.pick_and_install(kind, v.clone(), window, cx)),
                                ),
                            )
                        })
                        .into_any_element()
                })
                .collect()
        };
        div()
            .p(px(12.))
            .rounded(px(10.))
            .bg(theme::bg(theme::SURFACE_2))
            .border_1()
            .border_color(theme::border())
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(dot(live))
                    .child(div().text_size(px(14.)).child(kind.label()))
                    .child(div().text_size(px(12.)).text_color(theme::text_tertiary()).child(if live { "connected" } else { "not connected" })),
            )
            .children(rows)
            .into_any_element()
    }

    pub fn render_dcc_popup(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.dcc_popup.as_ref()?;
        let statuses = p.statuses.clone();
        let tiles: Vec<AnyElement> = statuses.iter().map(|s| self.render_dcc_tile(s, cx)).collect();
        let p = self.dcc_popup.as_ref()?;
        let loading = p.loading && p.statuses.is_empty();
        let tray_rows: Vec<AnyElement> = p
            .tray
            .iter()
            .map(|a| {
                let id = a.id;
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .py(px(2.))
                    .text_size(px(12.))
                    .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(a.name.clone()))
                    .child(div().text_color(theme::text_tertiary()).child(a.asset_type.label()))
                    .child(button("Remove", false).on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| this.tray_remove(id, cx))))
                    .into_any_element()
            })
            .collect();
        let tray_len = p.tray.len();
        let dialog = div()
            .id("dcc-popup")
            .w(px(640.))
            .max_h(px(720.))
            .overflow_y_scroll()
            .p(px(20.))
            .rounded(px(14.))
            .bg(theme::bg(theme::SURFACE_1))
            .border_1()
            .border_color(theme::border())
            .flex()
            .flex_col()
            .gap(px(12.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().text_size(px(16.)).child("Connections"))
                    .child(button("Refresh", false).on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.reload_dcc(cx))))
                    .child(button("Close", true).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.dcc_popup = None;
                            cx.notify();
                        }),
                    )),
            )
            .child(div().text_size(px(12.)).text_color(theme::text_tertiary()).child(
                "Plugins connect to OpenPoly on 127.0.0.1. Install a plugin from its package file (.zip; .mzp for 3ds Max).",
            ))
            .when(loading, |d| d.child(div().text_color(theme::text_tertiary()).child("Looking for installed DCCs…")))
            .children(tiles)
            .child(div().pt(px(6.)).text_size(px(14.)).child(format!("Importer ({tray_len}/{TRAY_CAP})")))
            .when(tray_len == 0, |d| {
                d.child(div().text_size(px(12.)).text_color(theme::text_tertiary()).child("Assets sent while no plugin is connected wait here."))
            })
            .children(tray_rows);
        Some(
            modal_backdrop(cx)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.dcc_popup = None;
                        cx.notify();
                    }),
                )
                .child(dialog)
                .into_any_element(),
        )
    }
}
