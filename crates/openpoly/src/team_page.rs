//! Team page: members and shared collections of the team space stored on the
//! Cloud Sync backend (prefix `team_prefix` in sync.json), plus the Poliigon
//! team-plan state when the user is logged in to Poliigon.

use std::path::Path;

use gpui::{
    AnyElement, App, ClickEvent, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, Window,
    div, px,
};
use openpoly_sync::config::SyncSettings;
use openpoly_sync::poliigon::PoliigonTeamInfo;
use openpoly_sync::team::{Collection, Team, TeamSpace};

use crate::sync_page::{WhenEnabled, button, section};
use crate::theme;

#[derive(Default, Clone)]
pub struct TeamPageData {
    pub team: Option<Team>,
    pub collections: Vec<Collection>,
    pub poliigon: Option<PoliigonTeamInfo>,
    pub error: Option<String>,
    /// A sync backend is set in sync.json.
    pub configured: bool,
}

/// Reads the team space (blocking; call off the UI thread).
pub fn load_team(settings: &SyncSettings) -> TeamPageData {
    let mut d = TeamPageData::default();
    let Some(cfg) = &settings.backend else { return d };
    d.configured = true;
    match cfg.open() {
        Ok(b) => {
            let ts = TeamSpace::new(b.as_ref(), settings.team_prefix.as_deref().unwrap_or("team"));
            match ts.team().and_then(|t| Ok((t, ts.collections()?))) {
                Ok((t, c)) => {
                    d.team = t;
                    d.collections = c;
                }
                Err(e) => d.error = Some(e.to_string()),
            }
        }
        Err(e) => d.error = Some(e.to_string()),
    }
    d
}

/// Downloads a shared collection into `dest` (blocking).
pub fn fetch_collection(settings: &SyncSettings, member: &str, id: &str, dest: &Path) -> Result<usize, String> {
    let cfg = settings.backend.as_ref().ok_or("No backend configured")?;
    let b = cfg.open().map_err(|e| e.to_string())?;
    let ts = TeamSpace::new(b.as_ref(), settings.team_prefix.as_deref().unwrap_or("team"));
    ts.fetch(member, id, dest).map(|v| v.len()).map_err(|e| e.to_string())
}

/// Click handler for a collection's "Download" button, built from the collection id.
pub type FetchHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

fn member(settings: &SyncSettings) -> String {
    settings.member_name.clone().filter(|m| !m.trim().is_empty()).unwrap_or_else(|| "me".into())
}

/// Creates a team owned by `member_name` with a first "Shared" collection (blocking).
pub fn create_team(settings: &SyncSettings) -> Result<(), String> {
    let cfg = settings.backend.as_ref().ok_or("No backend configured")?;
    let b = cfg.open().map_err(|e| e.to_string())?;
    let ts = TeamSpace::new(b.as_ref(), settings.team_prefix.as_deref().unwrap_or("team"));
    let me = member(settings);
    ts.create(&format!("{me}'s team"), &me, &me).map_err(|e| e.to_string())?;
    ts.create_collection(&me, "Shared").map_err(|e| e.to_string())?;
    Ok(())
}

/// Shares a file or folder into the first collection ("Shared" is created when
/// there is none). Returns the collection name (blocking).
pub fn share_path(settings: &SyncSettings, path: &Path) -> Result<String, String> {
    let cfg = settings.backend.as_ref().ok_or("No sync backend configured (Settings > Create & Sync)")?;
    let b = cfg.open().map_err(|e| e.to_string())?;
    let ts = TeamSpace::new(b.as_ref(), settings.team_prefix.as_deref().unwrap_or("team"));
    let me = member(settings);
    let first = ts.collections().map_err(|e| e.to_string())?.into_iter().next();
    let c = match first {
        Some(c) => c,
        None => ts.create_collection(&me, "Shared").map_err(|e| e.to_string())?,
    };
    ts.share(&me, &c.id, path).map_err(|e| e.to_string())?;
    Ok(c.name)
}

pub fn team_page(
    data: &TeamPageData,
    on_refresh: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_fetch: &dyn Fn(String) -> FetchHandler,
    on_create: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let mut members = section("Members");
    match &data.team {
        None => {
            members = members.child(div().text_color(theme::text_tertiary()).child(
                "No team found on the sync backend. A team owner creates one; members point sync.json at the same storage.",
            ))
        }
        Some(t) => {
            members = members.child(div().text_size(px(16.)).child(t.name.clone()));
            for m in &t.members {
                members = members.child(div().child(format!("{}  ·  {:?}", m.name, m.role)));
            }
        }
    }
    let mut cols = section("Shared collections");
    if data.collections.is_empty() {
        cols = cols.child(div().text_color(theme::text_tertiary()).child("Nothing shared yet"));
    }
    for (i, c) in data.collections.iter().enumerate() {
        let size: u64 = c.assets.iter().flat_map(|a| &a.files).map(|f| f.size).sum();
        let fetch = on_fetch(c.id.clone());
        cols = cols.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.))
                .child(div().child(format!("{}  ·  {} assets  ·  {:.1} MB", c.name, c.assets.len(), size as f64 / 1e6)))
                .child(
                    div()
                        .id(("team-fetch", i))
                        .px(px(12.))
                        .py(px(4.))
                        .rounded(px(12.))
                        .bg(theme::bg(theme::SURFACE_3))
                        .cursor_pointer()
                        .child("Download")
                        .on_click(move |e, w, cx| fetch(e, w, cx)),
                ),
        );
    }
    let plan = match &data.poliigon {
        None => "Not logged in to Poliigon".to_string(),
        Some(p) if p.has_team => format!("Poliigon team plan{}", p.team_id.as_ref().map(|i| format!(" (team {i})")).unwrap_or_default()),
        Some(_) => "Poliigon individual plan".to_string(),
    };
    let mut page = div()
        .size_full()
        .flex()
        .flex_col()
        .gap(px(12.))
        .p(px(24.))
        .child(div().text_size(px(20.)).child("Team"))
        .child(div().max_w(px(640.)).text_color(theme::text_secondary()).child(
            "Share asset collections with your team through the same storage used by Cloud Sync.",
        ))
        .child(section("Poliigon account").child(div().child(plan)))
        .child(members)
        .child(cols);
    if let Some(e) = &data.error {
        page = page.child(div().text_color(theme::error_text()).child(e.clone()));
    }
    let can_create = data.configured && data.team.is_none() && data.error.is_none();
    page.child(
        div()
            .flex()
            .flex_row()
            .gap(px(8.))
            .child(button("team-refresh", "Refresh", true).when_enabled(true, on_refresh))
            .children(can_create.then(|| button("team-create", "Create team", true).when_enabled(true, on_create))),
    )
    .child(div().text_size(px(12.)).text_color(theme::text_tertiary()).child(
        "Right-click an asset and choose Share to team to add it to the first collection.",
    ))
    .into_any_element()
}
