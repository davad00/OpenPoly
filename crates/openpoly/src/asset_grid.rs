//! Virtualised asset grid: rows of cards in a `uniform_list`, pages of 200
//! assets loaded on demand and kept in an LRU cache.

use gpui::{
    AnyElement, Context, IntoElement, ParentElement, ScrollStrategy, Styled, Task, UniformListScrollHandle, Window,
    div, px, uniform_list,
};
use lru::LruCache;
use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::ops::Range;
use std::path::PathBuf;

use crate::state::CardItem;
use crate::tasks::run_backend;
use crate::theme;
use crate::workspace::Workspace;

pub const PAGE_SIZE: u32 = 200;

pub struct GridData {
    pub generation: u64,
    pub total: Option<usize>,
    pub columns: usize,
    pub pages: LruCache<u32, Vec<CardItem>>,
    pub page_tasks: HashMap<u32, Task<()>>,
    pub available_extensions: Vec<String>,
    pub scroll: UniformListScrollHandle,
    /// Pages from the previous query stay visible until page 1 of the new one arrives.
    pub stale: bool,
}

impl Default for GridData {
    fn default() -> Self {
        Self {
            generation: 0,
            total: None,
            columns: 4,
            pages: LruCache::new(NonZeroUsize::new(32).unwrap()),
            page_tasks: HashMap::new(),
            available_extensions: Vec::new(),
            scroll: UniformListScrollHandle::new(),
            stale: false,
        }
    }
}

impl Workspace {
    /// Starts a new query from the current state (filters, folder, sort).
    pub fn reload_grid(&mut self, cx: &mut Context<Self>) {
        self.grid.generation += 1;
        self.grid.page_tasks.clear();
        self.grid.stale = true;
        self.request_page(1, cx);
    }

    /// Like `reload_grid`, but also clears the selection and scrolls up
    /// (after the user changed folder or filters).
    pub fn reset_grid(&mut self, cx: &mut Context<Self>) {
        self.state.selected_index = None;
        self.grid.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.thumbs.clear_pending();
        self.reload_grid(cx);
        cx.notify();
    }

    fn request_page(&mut self, page: u32, cx: &mut Context<Self>) {
        if self.grid.page_tasks.contains_key(&page) {
            return;
        }
        let generation = self.grid.generation;
        let req = self.state.request(page, PAGE_SIZE);
        let task = run_backend(
            &self.backend,
            cx,
            move |b| b.asset_page(&req),
            move |this, result, cx| {
                if this.grid.generation != generation {
                    return;
                }
                this.grid.page_tasks.remove(&page);
                match result {
                    Ok(p) => {
                        if page == 1 {
                            if this.grid.stale {
                                this.grid.pages.clear();
                                this.grid.stale = false;
                            }
                            if let Some(exts) = p.available_extensions {
                                this.grid.available_extensions = exts;
                            }
                        }
                        this.grid.total = Some(p.total as usize);
                        this.grid.pages.put(page, p.assets.iter().map(CardItem::from_asset).collect());
                        if let Some(i) = this.state.selected_index {
                            if i >= p.total as usize {
                                this.state.selected_index = None;
                            }
                        }
                    }
                    Err(err) => {
                        if page == 1 {
                            this.grid.pages.clear();
                            this.grid.stale = false;
                            this.grid.total = Some(0);
                        }
                        this.error(format!("Could not load assets: {err}"), cx);
                    }
                }
            },
        );
        self.grid.page_tasks.insert(page, task);
    }

    /// The card at `index`, requesting its page when missing.
    pub fn item_at(&mut self, index: usize, cx: &mut Context<Self>) -> Option<CardItem> {
        let page = (index / PAGE_SIZE as usize) as u32 + 1;
        let offset = index % PAGE_SIZE as usize;
        if let Some(items) = self.grid.pages.get(&page) {
            return items.get(offset).cloned();
        }
        if !self.grid.stale || page == 1 {
            self.request_page(page, cx);
        }
        None
    }

    pub fn select_index(&mut self, index: usize, cx: &mut Context<Self>) {
        self.state.selected_index = Some(index);
        let id = self.item_at(index, cx).map(|c| c.id);
        if let Some(id) = id {
            self.select_asset(id, cx);
        }
        let cols = self.grid.columns.max(1);
        self.grid.scroll.scroll_to_item(index / cols, ScrollStrategy::Nearest);
        cx.notify();
    }

    pub fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.state.tab == crate::state::Tab::Search {
            self.move_search_selection(delta, cx);
            return;
        }
        let total = self.grid.total.unwrap_or(0);
        if total == 0 {
            return;
        }
        let next = match self.state.selected_index {
            None => 0,
            Some(i) => (i as isize + delta).clamp(0, total as isize - 1) as usize,
        };
        self.select_index(next, cx);
    }

    /// Resolves an asset's files in the background. `primary` is the single
    /// file of a one-file asset, otherwise the asset folder.
    pub fn with_asset_paths(
        &mut self,
        id: i64,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Self, PathBuf, Vec<PathBuf>, &mut Context<Self>) + 'static,
    ) {
        run_backend(
            &self.backend,
            cx,
            move |b| {
                let asset = b.asset(id)?;
                let files: Vec<PathBuf> = b.asset_files(&asset)?.iter().map(|f| f.path()).collect();
                let primary = if files.len() == 1 { files[0].clone() } else { PathBuf::from(&asset.directory_path) };
                Ok::<_, openpoly_server::BackendError>((primary, files))
            },
            move |this, r, cx| match r {
                Ok((primary, files)) => f(this, primary, files, cx),
                Err(err) => this.error(format!("Asset not found: {err}"), cx),
            },
        )
        .detach();
    }

    pub fn render_grid(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        // Column count from the space left between the side panels.
        let width = f32::from(window.viewport_size().width)
            - theme::SIDEBAR_WIDTH
            - theme::NAV_WIDTH
            - theme::DETAILS_WIDTH
            - 24.;
        let cols = ((width / (theme::CARD_WIDTH + theme::CARD_GAP)).floor() as usize).max(1);
        self.grid.columns = cols;
        let total = self.grid.total.unwrap_or(0);
        if self.grid.total.is_none() {
            return div().flex_1().p(px(24.)).text_color(theme::text_tertiary()).child("Loading…").into_any_element();
        }
        if total == 0 {
            return crate::empty_state::no_assets(self.dirs.is_empty() && self.dirs_loaded, cx);
        }
        let rows = total.div_ceil(cols);
        uniform_list(
            "asset-grid",
            rows,
            cx.processor(move |this, range: Range<usize>, _window, cx| {
                range.map(|row| this.render_row(row, cols, total, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.grid.scroll)
        .flex_1()
        .h_full()
        .px(px(8.))
        .into_any_element()
    }

    fn render_row(&mut self, row: usize, cols: usize, total: usize, cx: &mut Context<Self>) -> AnyElement {
        let mut cards = Vec::with_capacity(cols);
        for c in 0..cols {
            let index = row * cols + c;
            if index >= total {
                break;
            }
            let card = match self.item_at(index, cx) {
                Some(item) => {
                    let selected = self.state.selected_index == Some(index);
                    self.render_card(Some(index), &item, selected, cx)
                }
                None => crate::asset_card::placeholder_card(),
            };
            cards.push(card);
        }
        div()
            .h(px(theme::ROW_HEIGHT))
            .flex()
            .flex_row()
            .gap(px(theme::CARD_GAP))
            .py(px(4.))
            .children(cards)
            .into_any_element()
    }
}
