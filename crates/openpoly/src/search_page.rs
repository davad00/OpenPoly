//! Unified search page: query field, result grid (same cards as Local) and
//! recent searches. An empty query shows the newest assets.

use gpui::{AnyElement, AppContext, Context, Entity, IntoElement, ParentElement, Styled, Task, Window, div, prelude::*, px};
use openpoly_server::AssetsRequest;
use serde_json::Value;
use std::time::Duration;

use crate::state::CardItem;
use crate::text_input::TextInput;
use crate::theme;
use crate::workspace::Workspace;

pub const SEARCH_PAGE_SIZE: u32 = 200;

pub struct SearchData {
    pub input: Entity<TextInput>,
    pub results: Vec<CardItem>,
    pub total: usize,
    pub loading: bool,
    pub last_query: String,
    pub selected: Option<usize>,
    pub task: Option<Task<()>>,
    /// Set while the grid shows Find similar results for this asset name.
    pub similar_to: Option<String>,
}

impl SearchData {
    pub fn new(input: Entity<TextInput>) -> Self {
        Self {
            input,
            results: Vec::new(),
            total: 0,
            loading: false,
            last_query: String::from("\u{0}"),
            selected: None,
            task: None,
            similar_to: None,
        }
    }
}

impl Workspace {
    /// Latest query wins: the stored task is replaced, which cancels the old one.
    /// `submitted` (Enter) records the query in the search history.
    pub fn run_search(&mut self, query: String, submitted: bool, cx: &mut Context<Self>) {
        let query = query.trim().to_string();
        if query == self.search.last_query && !submitted {
            return;
        }
        self.search.last_query = query.clone();
        self.search.similar_to = None;
        self.search.loading = true;
        let backend = self.backend.clone();
        let delay = if submitted || query.is_empty() { 0 } else { 200 };
        self.search.task = Some(cx.spawn(async move |this, cx| {
            if delay > 0 {
                cx.background_executor().timer(Duration::from_millis(delay)).await;
            }
            let q = query.clone();
            let result = cx
                .background_spawn(async move {
                    if q.is_empty() {
                        // `_newest_page`
                        let req = AssetsRequest {
                            page_number: 1,
                            assets_per_page: SEARCH_PAGE_SIZE,
                            sort_option: Some("recently_modified".into()),
                            ..Default::default()
                        };
                        backend.asset_page(&req).map(|p| (p.assets.iter().map(CardItem::from_asset).collect::<Vec<_>>(), p.total as usize))
                    } else {
                        let req = AssetsRequest {
                            page_number: 1,
                            assets_per_page: SEARCH_PAGE_SIZE,
                            search_query: Some(q),
                            ..Default::default()
                        };
                        let client = submitted.then_some(openpoly_server::backend::STANDALONE_CLIENT);
                        backend.search(&req, client).map(|v| {
                            let items: Vec<CardItem> = v
                                .get("assets")
                                .and_then(Value::as_array)
                                .map(|a| a.iter().filter_map(CardItem::from_json).collect())
                                .unwrap_or_default();
                            let total = v
                                .get("number_of_assets")
                                .and_then(Value::as_u64)
                                .map(|n| n as usize)
                                .unwrap_or(items.len());
                            (items, total)
                        })
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.search.loading = false;
                match result {
                    Ok((items, total)) => {
                        this.search.results = items;
                        this.search.total = total;
                        this.search.selected = None;
                    }
                    Err(err) => this.error(format!("Search failed: {err}"), cx),
                }
                if submitted {
                    this.reload_history(cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub fn select_search_index(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(item) = self.search.results.get(index) else { return };
        let id = item.id;
        self.search.selected = Some(index);
        self.select_asset(id, cx);
        cx.notify();
    }

    pub fn move_search_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let n = self.search.results.len();
        if n == 0 {
            return;
        }
        let next = match self.search.selected {
            None => 0,
            Some(i) => (i as isize + delta).clamp(0, n as isize - 1) as usize,
        };
        self.select_search_index(next, cx);
    }

    pub fn render_search_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let width = f32::from(window.viewport_size().width) - theme::SIDEBAR_WIDTH - theme::NAV_WIDTH - theme::DETAILS_WIDTH - 24.;
        let cols = ((width / (theme::CARD_WIDTH + theme::CARD_GAP)).floor() as usize).max(1);
        self.grid.columns = cols;
        let results = self.search.results.clone();
        let selected = self.search.selected;
        let cards: Vec<AnyElement> = results
            .iter()
            .enumerate()
            .map(|(i, item)| {
                div()
                    .h(px(theme::ROW_HEIGHT - 8.))
                    .child(self.render_card_at(None, Some(i), item, selected == Some(i), cx))
                    .into_any_element()
            })
            .collect();
        let header = if let Some(name) = &self.search.similar_to {
            format!("{} asset(s) similar to \"{name}\"", self.search.results.len())
        } else if self.search.last_query.is_empty() || self.search.last_query == "\u{0}" {
            "Newest assets".to_string()
        } else if self.search.loading {
            format!("Searching for \"{}\"…", self.search.last_query)
        } else {
            format!("{} result(s) for \"{}\"", self.search.total, self.search.last_query)
        };
        let center = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .p(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(theme::border())
                    .child(self.search.input.clone())
                    .child(div().text_size(px(12.)).text_color(theme::text_tertiary()).child(header)),
            )
            .child(if cards.is_empty() && !self.search.loading {
                div()
                    .p(px(24.))
                    .text_color(theme::text_tertiary())
                    .child("No assets found.")
                    .into_any_element()
            } else {
                div()
                    .id("search-results")
                    .flex_1()
                    .overflow_y_scroll()
                    .p(px(8.))
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(theme::CARD_GAP))
                    .children(cards)
                    .into_any_element()
            });
        div()
            .size_full()
            .flex()
            .flex_row()
            .child(self.render_recent_searches(cx))
            .child(center)
            .child(self.render_details(cx))
            .into_any_element()
    }
}
