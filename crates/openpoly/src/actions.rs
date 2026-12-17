//! Keyboard actions and bindings (grid navigation, tabs, settings).

use gpui::{App, Context, InteractiveElement, KeyBinding, Stateful, Div, Window, actions};

use crate::state::Tab;
use crate::workspace::Workspace;

actions!(
    openpoly,
    [
        MoveLeft,
        MoveRight,
        MoveUp,
        MoveDown,
        OpenPreview,
        CopyPath,
        FocusSearch,
        TabLocal,
        TabOnline,
        TabCreate,
        OpenSettings,
        CloseOverlay,
    ]
);

pub fn bind_keys(cx: &mut App) {
    let ctx = Some("Workspace");
    cx.bind_keys([
        KeyBinding::new("left", MoveLeft, ctx),
        KeyBinding::new("right", MoveRight, ctx),
        KeyBinding::new("up", MoveUp, ctx),
        KeyBinding::new("down", MoveDown, ctx),
        KeyBinding::new("enter", OpenPreview, ctx),
        KeyBinding::new("space", OpenPreview, ctx),
        KeyBinding::new("ctrl-c", CopyPath, ctx),
        KeyBinding::new("ctrl-f", FocusSearch, ctx),
        KeyBinding::new("ctrl-1", TabLocal, ctx),
        KeyBinding::new("ctrl-2", TabOnline, ctx),
        KeyBinding::new("ctrl-3", TabCreate, ctx),
        KeyBinding::new("ctrl-,", OpenSettings, ctx),
        KeyBinding::new("escape", CloseOverlay, ctx),
    ]);
}

impl Workspace {
    pub fn register_actions(&mut self, root: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        root.on_action(cx.listener(|this, _: &MoveLeft, _w, cx| this.move_selection(-1, cx)))
            .on_action(cx.listener(|this, _: &MoveRight, _w, cx| this.move_selection(1, cx)))
            .on_action(cx.listener(|this, _: &MoveUp, _w, cx| {
                let c = this.grid.columns as isize;
                this.move_selection(-c, cx)
            }))
            .on_action(cx.listener(|this, _: &MoveDown, _w, cx| {
                let c = this.grid.columns as isize;
                this.move_selection(c, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenPreview, _w, cx| {
                if let Some(id) = this.state.selected_asset {
                    this.preview = Some(id);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &CopyPath, _w, cx| {
                if let Some(id) = this.state.selected_asset {
                    this.with_asset_paths(id, cx, |this, primary, _all, cx| {
                        this.copy_to_clipboard(primary.to_string_lossy().to_string(), cx)
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &FocusSearch, window: &mut Window, cx| {
                let input = if this.state.tab == Tab::Search { this.search.input.clone() } else { this.folder_input.clone() };
                let fh = gpui::Focusable::focus_handle(input.read(cx), cx);
                window.focus(&fh, cx);
            }))
            .on_action(cx.listener(|this, _: &TabLocal, w, cx| this.set_tab(Tab::Local, w, cx)))
            .on_action(cx.listener(|this, _: &TabOnline, w, cx| this.set_tab(Tab::Online, w, cx)))
            .on_action(cx.listener(|this, _: &TabCreate, w, cx| this.set_tab(Tab::Create, w, cx)))
            .on_action(cx.listener(|this, _: &OpenSettings, _w, cx| this.open_settings(cx)))
            .on_action(cx.listener(|this, _: &CloseOverlay, window: &mut Window, cx| {
                if this.context_menu.take().is_none()
                    && this.preview.take().is_none()
                    && this.rename.take().is_none()
                    && this.dcc_popup.take().is_none()
                {
                    this.settings = None;
                }
                window.focus(&this.focus, cx);
                cx.notify();
            }))
    }
}
