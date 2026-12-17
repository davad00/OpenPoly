//! Poliigon side of teams. The original reads team membership from the
//! subscription plan only: `team_id` on a plan entry, or `meta.hasTeams` on
//! the plan list, and hides plan upgrades for team members. It exposes no
//! sync or sharing endpoint. This client reproduces that read-only check.

use reqwest::blocking::Client;
use serde_json::Value;

use crate::{Result, SyncError};

pub const API_BASE: &str = "https://apiv2.poliigon.com/api/v2";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PoliigonTeamInfo {
    pub has_team: bool,
    pub team_id: Option<String>,
    pub plan_name: Option<String>,
}

/// Extracts team state from a plan / subscription JSON document.
pub fn team_from_plan(v: &Value) -> PoliigonTeamInfo {
    let plan = v.get("plan").or_else(|| v.get("subscription")).unwrap_or(v);
    let team_id = plan.get("team_id").or_else(|| v.get("team_id")).and_then(|t| match t {
        Value::Null => None,
        Value::String(s) if s.is_empty() => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    });
    let meta = v.get("meta").and_then(|m| m.get("hasTeams")).and_then(Value::as_bool).unwrap_or(false);
    PoliigonTeamInfo {
        has_team: team_id.is_some() || meta,
        team_id,
        plan_name: plan.get("plan_name").or_else(|| plan.get("name")).and_then(Value::as_str).map(str::to_string),
    }
}

pub struct PoliigonTeamClient {
    base: String,
    token: String,
    http: Client,
}

impl PoliigonTeamClient {
    pub fn new(base: &str, token: &str) -> Result<Self> {
        let base = base.trim_end_matches('/').to_string();
        if !(base.starts_with("https://") || base.starts_with("http://127.0.0.1")) {
            return Err(SyncError::Http("refusing a non-HTTPS Poliigon API base".into()));
        }
        let http = Client::builder().build().map_err(|e| SyncError::Http(e.to_string()))?;
        Ok(Self { base, token: token.to_string(), http })
    }

    /// GET `/me` (bearer token) and decode the team state.
    pub fn team_info(&self) -> Result<PoliigonTeamInfo> {
        let r = self
            .http
            .get(format!("{}/me", self.base))
            .bearer_auth(&self.token)
            .header("Accept", "application/json")
            .send()
            .map_err(|e| SyncError::Http(e.to_string()))?;
        if !r.status().is_success() {
            return Err(SyncError::Http(format!("me: {}", r.status())));
        }
        let v: Value = r.json().map_err(|e| SyncError::Http(e.to_string()))?;
        Ok(team_from_plan(&v))
    }
}
