//! The local HTTP API (port of `api_server.py` and `endpoints/*`).

use crate::backend::{AssetsRequest, Backend};
use crate::error::BackendError;
use crate::sessions::Transport;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, FromRequest, Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use openpoly_core::{ApiResponse, BackendEvent};
use openpoly_dcc::{DccKind, SendOutcome};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::VecDeque;

pub const BODY_LIMIT: usize = 8 * 1024 * 1024;

/// An error rendered as the fail envelope.
#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    code: String,
    message: String,
    results: Option<Value>,
}

impl ApiError {
    pub fn new(status: u16, code: &str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            code: code.into(),
            message: message.into(),
            results: None,
        }
    }
    fn invalid(message: impl Into<String>) -> Self {
        Self::new(422, "invalid_request", message)
    }
}

impl From<BackendError> for ApiError {
    fn from(e: BackendError) -> Self {
        let status = e.status_code();
        if status >= 500 && status != 501 {
            tracing::error!("request failed: {e}");
        }
        let mut err = Self::new(status, e.error_code(), e.to_string());
        if let BackendError::TrayFull(m) = &e {
            err.results = Some(json!({"user_message": m}));
        }
        err
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut body = ApiResponse::fail(self.message, self.code);
        body.results = self.results;
        (self.status, Json(body)).into_response()
    }
}

/// JSON body extractor whose rejections are 422 `invalid_request`. An empty
/// body reads as `{}`.
pub struct ApiJson<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for ApiJson<T> {
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let bytes = Bytes::from_request(req, state).await.map_err(|e| ApiError::invalid(e.body_text()))?;
        let slice: &[u8] = if bytes.iter().all(u8::is_ascii_whitespace) { b"{}" } else { &bytes };
        serde_json::from_slice(slice).map(ApiJson).map_err(|e| ApiError::invalid(format!("Invalid request body: {e}")))
    }
}

type ApiResult = Result<Response, ApiError>;

fn ok(message: &str, results: Value) -> ApiResult {
    Ok(Json(ApiResponse::success(message, Some(results))).into_response())
}

fn ok_empty(message: &str) -> ApiResult {
    Ok(Json(ApiResponse::success(message, None)).into_response())
}

/// Runs a blocking backend call on tokio's blocking pool.
async fn run<T: Send + 'static>(b: &Backend, f: impl FnOnce(&Backend) -> Result<T, BackendError> + Send + 'static) -> Result<T, ApiError> {
    let b = b.clone();
    tokio::task::spawn_blocking(move || f(&b)).await.map_err(|e| ApiError::new(500, "server_error", e.to_string()))?.map_err(ApiError::from)
}

/// Runs an online-library call on the blocking pool; errors keep the
/// Poliigon API's status and `error_code`.
async fn online(
    b: &Backend,
    f: impl FnOnce(&dyn openpoly_online::OnlineLibrary) -> Result<Value, openpoly_online::OnlineError> + Send + 'static,
) -> ApiResult {
    let o = b.online();
    let r = tokio::task::spawn_blocking(move || f(o.as_ref())).await.map_err(|e| ApiError::new(500, "server_error", e.to_string()))?;
    match r {
        Ok(v) => ok("Success", v),
        Err(err) => {
            let (status, code) = err.status_and_code();
            Err(ApiError::new(status, code, err.to_string()))
        }
    }
}

/// `search_online_library_assets` query params; list params repeat.
fn online_search_request(query: &str) -> openpoly_online::OnlineSearchRequest {
    let mut req = openpoly_online::OnlineSearchRequest::default();
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let v = percent_encoding::percent_decode_str(&v.replace('+', " ")).decode_utf8_lossy().into_owned();
        match k {
            "query" => req.query = Some(v),
            "library_id" => req.library_id.push(v),
            "asset_type" => req.asset_type.push(v),
            "polydex_asset_type" => req.polydex_asset_type.push(v),
            "category" => req.category.push(v),
            "is_free" => req.is_free = v.parse().ok(),
            "offset" => req.offset = v.parse().ok(),
            "limit" => req.limit = v.parse().ok(),
            _ => {}
        }
    }
    req
}

async fn not_implemented() -> ApiError {
    ApiError::new(501, "not_implemented", "Not available in OpenPoly")
}

/// `validate_session`: non-GET requests (outside `/auth`) whose body has a
/// `session_id` must name a registered session.
async fn validate_session(State(b): State<Backend>, req: Request, next: Next) -> Response {
    if req.method() == Method::GET || req.uri().path().starts_with("/auth") {
        return next.run(req).await;
    }
    let (parts, body) = req.into_parts();
    let bytes = match axum::body::to_bytes(body, BODY_LIMIT).await {
        Ok(b) => b,
        Err(_) => return ApiError::new(413, "invalid_request", "Request body too large").into_response(),
    };
    if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
        if let Some(id) = v.get("session_id").and_then(Value::as_str) {
            if !b.sessions().contains(id) {
                return ApiError::new(401, "unknown_session", "Session ID is not registered").into_response();
            }
            b.sessions().touch(id);
        }
    }
    next.run(Request::from_parts(parts, Body::from(bytes))).await
}

async fn connection_close(mut res: Response) -> Response {
    res.headers_mut().insert(header::CONNECTION, HeaderValue::from_static("close"));
    res
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SessionBody {
    session_id: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct PathBody {
    path: String,
    directory_path: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RelocateBody {
    old_path: String,
    new_path: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ResetBody {
    retain_directories: bool,
}

#[derive(Deserialize)]
struct AssetIdBody {
    asset_id: i64,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ActiveBody {
    asset_id: Option<i64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct InstallBody {
    dcc: String,
    version: String,
    package_path: Option<String>,
}

#[derive(Deserialize)]
struct SendBody {
    asset_id: i64,
    dcc: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct CountBody {
    directory_paths: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct PrefBody {
    session_id: Option<String>,
    key: String,
    value: Option<String>,
}

pub fn router(backend: Backend) -> Router {
    let b = backend.clone();
    Router::new()
        // auth
        .route(
            "/auth/status",
            post(|State(b): State<Backend>| async move {
                ok(
                    "Auth status",
                    json!({
                        "polydex_version": format!("openpoly-{}", crate::VERSION),
                        "is_logged_in": false,
                        "socket_port": b.socket_port(),
                        "blender_server": {"status": "stopped"},
                    }),
                )
            })
            .get(|State(b): State<Backend>| async move {
                ok("Auth status", json!({"polydex_version": format!("openpoly-{}", crate::VERSION), "is_logged_in": false, "socket_port": b.socket_port(), "blender_server": {"status": "stopped"}}))
            }),
        )
        .route("/auth/logout", post(|| async { ok_empty("Logged out") }))
        .route("/auth/remote-token", get(|| async { ApiError::new(401, "not_logged_in", "Not logged in") }))
        // sessions
        .route(
            "/session/register",
            post(|State(b): State<Backend>, ApiJson(meta): ApiJson<Value>| async move {
                let name = meta.get("client_name").and_then(Value::as_str).unwrap_or_default().to_string();
                if name.is_empty() || name.chars().count() > 128 {
                    return Err(ApiError::invalid("client_name is required (at most 128 characters)"));
                }
                let rec = (b.clone(), meta.clone());
                tokio::task::spawn_blocking(move || rec.0.dcc_record_connection(&rec.1));
                let (id, replaced) = b.sessions().register(meta, Transport::Http(VecDeque::new()));
                if let Some((old, client_name)) = replaced {
                    b.emit(BackendEvent::SoftwareDisconnected { session_id: old, client_name });
                }
                b.emit(BackendEvent::SoftwareConnected { session_id: id.clone(), client_name: name });
                ok("Session registered", json!({"session_id": id}))
            }),
        )
        .route(
            "/session/messages",
            post(|State(b): State<Backend>, ApiJson(body): ApiJson<SessionBody>| async move {
                let id = body.session_id.unwrap_or_default();
                let msgs = b.sessions().messages(&id).ok_or_else(|| ApiError::new(401, "unknown_session", "Session ID is not registered"))?;
                ok("Session messages", json!(msgs))
            }),
        )
        .route(
            "/session/connected_software",
            post(|State(b): State<Backend>| async move { ok("Connected software", Value::Object(b.sessions().connected_metadata())) }),
        )
        .route(
            "/session/preferences",
            post(|State(b): State<Backend>, ApiJson(body): ApiJson<SessionBody>| async move {
                let v = run(&b, move |b| b.preferences_all(body.session_id.as_deref())).await?;
                ok("Preferences", v)
            }),
        )
        .route(
            "/session/preferences/get",
            post(|State(b): State<Backend>, ApiJson(body): ApiJson<PrefBody>| async move {
                let v = run(&b, move |b| b.preference_get(body.session_id.as_deref(), &body.key)).await?;
                ok("Preference", v)
            }),
        )
        .route(
            "/session/preferences/set",
            post(|State(b): State<Backend>, ApiJson(body): ApiJson<PrefBody>| async move {
                let v = run(&b, move |b| b.preference_set(body.session_id.as_deref(), &body.key, body.value.as_deref())).await?;
                ok("Preference saved", v)
            }),
        )
        // directories
        .route(
            "/directories",
            post(|State(b): State<Backend>| async move {
                let v = run(&b, |b| b.directories()).await?;
                ok("Directories", json!(v))
            }),
        )
        .route(
            "/directories/add",
            post(|State(b): State<Backend>, ApiJson(body): ApiJson<PathBody>| async move {
                let v = run(&b, move |b| b.add_directory(&body.path)).await?;
                let msg = match v["relation"].as_str() {
                    Some("new") => "Directory added",
                    Some("excluded") => "Cannot add a folder that Polydex writes to",
                    Some("exists") => "Directory already exists",
                    Some("child") => "Directory is inside an existing library",
                    Some("parent") => "Directory contains existing libraries",
                    _ => "Directory checked",
                };
                ok(msg, v)
            }),
        )
        .route(
            "/directories/check",
            post(|State(b): State<Backend>, ApiJson(body): ApiJson<PathBody>| async move {
                let v = run(&b, move |b| b.check_directory(&body.path)).await?;
                ok("Directory checked", v)
            }),
        )
        .route(
            "/directories/remove",
            post(|State(b): State<Backend>, ApiJson(body): ApiJson<PathBody>| async move {
                let v = run(&b, move |b| b.remove_directory(&body.path)).await?;
                ok("Top level directory removed!", v)
            }),
        )
        .route(
            "/directories/relocate",
            post(|State(b): State<Backend>, ApiJson(body): ApiJson<RelocateBody>| async move {
                let v = run(&b, move |b| b.relocate(&body.old_path, &body.new_path)).await?;
                ok("Directory relocated", v)
            }),
        )
        .route(
            "/directories/scan",
            post(|State(b): State<Backend>| async move {
                run(&b, |b| {
                    b.detect_changes();
                    Ok(())
                })
                .await?;
                ok_empty("Scan started")
            }),
        )
        .route(
            "/directories/reset",
            post(|State(b): State<Backend>, ApiJson(body): ApiJson<ResetBody>| async move {
                run(&b, move |b| b.reset(body.retain_directories)).await?;
                ok_empty("Library reset")
            }),
        )
        .route(
            "/directories/update",
            post(|State(b): State<Backend>, ApiJson(body): ApiJson<PathBody>| async move {
                run(&b, move |b| b.refresh(&body.path)).await?;
                ok_empty("Directory refresh started")
            }),
        )
        .route(
            "/directories/asset_size",
            post(|State(b): State<Backend>, ApiJson(body): ApiJson<PathBody>| async move {
                let path = body.directory_path.unwrap_or(body.path);
                let v = run(&b, move |b| b.directory_asset_size(&path)).await?;
                ok("Directory asset size", v)
            }),
        )
        // assets
        .route(
            "/assets",
            post(|State(b): State<Backend>, ApiJson(req): ApiJson<AssetsRequest>| async move {
                let v = run(&b, move |b| b.assets(&req)).await?;
                ok("Assets retrieved", v)
            }),
        )
        .route(
            "/assets/search",
            post(|State(b): State<Backend>, ApiJson(req): ApiJson<AssetsRequest>| async move {
                let v = run(&b, move |b| {
                    let client = req.session_id.as_deref().and_then(|id| b.sessions().client_name(id));
                    b.search(&req, client.as_deref())
                })
                .await?;
                ok("Search results", v)
            }),
        )
        .route(
            "/assets/search/history",
            get(|State(b): State<Backend>| async move { ok("Search history", json!({"data": b.history()})) }),
        )
        .route("/assets/prioritize-view", post(|| async { ok_empty("Prioritized") }))
        .route("/assets/recent", get(not_implemented))
        .route(
            "/assets/active",
            post(|State(b): State<Backend>| async move {
                match b.active_asset() {
                    Some(id) => {
                        let v = run(&b, move |b| b.asset_details(id)).await?;
                        ok("Active asset", v)
                    }
                    None => ok("Active asset", json!({"asset_id": null})),
                }
            }),
        )
        .route(
            "/assets/details",
            post(|State(b): State<Backend>, ApiJson(body): ApiJson<AssetIdBody>| async move {
                let v = run(&b, move |b| b.asset_details(body.asset_id)).await?;
                ok("Asset details", v)
            }),
        )
        .route(
            "/assets/count",
            post(|State(b): State<Backend>, ApiJson(body): ApiJson<CountBody>| async move {
                let v = run(&b, move |b| b.asset_counts(&body.directory_paths)).await?;
                ok("Asset counts", json!({"asset_counts": v}))
            }),
        )
        .route(
            "/assets/active/set",
            post(|State(b): State<Backend>, ApiJson(body): ApiJson<ActiveBody>| async move {
                b.set_active_asset(body.asset_id);
                ok("Active asset set", json!({"asset_id": body.asset_id}))
            }),
        )
        // tray ("importer") and DCC
        .route(
            "/assets/tray",
            any(|State(b): State<Backend>| async move {
                let v = run(&b, |b| b.tray()).await?;
                ok("Tray assets", json!({"assets": v}))
            }),
        )
        .route(
            "/assets/tray/add",
            post(|State(b): State<Backend>, ApiJson(body): ApiJson<AssetIdBody>| async move {
                run(&b, move |b| b.tray_add(body.asset_id)).await?;
                ok("Asset added to tray", json!({"asset_id": body.asset_id}))
            }),
        )
        .route(
            "/assets/tray/remove",
            post(|State(b): State<Backend>, ApiJson(body): ApiJson<AssetIdBody>| async move {
                run(&b, move |b| b.tray_remove(body.asset_id)).await?;
                ok("Asset removed from tray", json!({"asset_id": body.asset_id}))
            }),
        )
        .route(
            "/dcc_clients/status",
            any(|State(b): State<Backend>| async move {
                let v = run(&b, |b| Ok(b.dcc_status())).await?;
                ok("DCC clients status", v)
            }),
        )
        .route(
            "/dcc_clients/install",
            post(|State(b): State<Backend>, ApiJson(body): ApiJson<InstallBody>| async move {
                let kind = DccKind::parse(&body.dcc).ok_or_else(|| ApiError::invalid(format!("Unknown DCC: {}", body.dcc)))?;
                let Some(package) = body.package_path.filter(|p| !p.is_empty()) else {
                    return Err(ApiError::invalid(format!(
                        "The {} installer is not downloaded yet. OpenPoly cannot download plugins; pass package_path.",
                        kind.label()
                    )));
                };
                let dests = run(&b, move |b| b.dcc_install(kind, &body.version, std::path::Path::new(&package))).await?;
                ok("Plugin installed", json!({"dcc": kind.key(), "installed_to": dests}))
            }),
        )
        .route(
            "/dcc_clients/send",
            post(|State(b): State<Backend>, ApiJson(body): ApiJson<SendBody>| async move {
                let kind = DccKind::parse(&body.dcc).ok_or_else(|| ApiError::invalid(format!("Unknown DCC: {}", body.dcc)))?;
                let outcome = run(&b, move |b| b.send_to_dcc(body.asset_id, kind)).await?;
                let v = match outcome {
                    SendOutcome::Sent(n) => json!({"outcome": "sent", "sessions": n}),
                    SendOutcome::Queued => json!({"outcome": "queued", "sessions": 0}),
                };
                ok("Asset sent", v)
            }),
        )
        // app data
        .route(
            "/app_data",
            post(|State(b): State<Backend>| async move {
                ok(
                    "App data",
                    json!({
                        "app_data_path": b.paths().data,
                        "cache_path": b.paths().cache,
                        "polydex_version": format!("openpoly-{}", crate::VERSION),
                        "is_logged_in": false,
                    }),
                )
            }),
        )
        .route("/app_data/quit", post(|| async { ok_empty("Quit is not supported over HTTP in OpenPoly") }))
        .route("/app_data/blender-server/{*rest}", any(not_implemented))
        .route("/system", any(|State(b): State<Backend>| async move { ok("System usage", b.system_usage()) }))
        // analytics and placeholders
        .route("/event/{*rest}", any(|| async { ok("Event accepted", json!({})) }))
        .route("/favourites", any(|| async { ok("Favourites", json!([])) }))
        .route("/insights", any(|| async { ok("Insights", json!({})) }))
        // Poliigon online library (anonymous browse; downloads need a login)
        .route(
            "/online-libraries",
            get(|State(b): State<Backend>| async move { online(&b, |o| o.libraries()).await }),
        )
        .route(
            "/online-libraries/assets",
            get(|State(b): State<Backend>, uri: axum::http::Uri| async move {
                let req = online_search_request(uri.query().unwrap_or_default());
                online(&b, move |o| o.search(&req)).await
            }),
        )
        .route(
            "/online-libraries/assets/{asset_id}",
            get(|State(b): State<Backend>, axum::extract::Path(id): axum::extract::Path<String>| async move {
                online(&b, move |o| o.asset_details(&id)).await
            }),
        )
        .route(
            "/online-libraries/assets/{asset_id}/prior-downloads",
            get(|axum::extract::Path(id): axum::extract::Path<String>| async move {
                ok("Success", json!({"asset_id": id, "data": []}))
            }),
        )
        .route("/online-libraries/prior-downloads", get(|| async { ok("Success", json!({"asset_ids": []})) }))
        .route(
            "/online-libraries/assets/{asset_id}/download",
            post(|State(b): State<Backend>, axum::extract::Path(id): axum::extract::Path<String>| async move {
                let req = openpoly_online::OnlineDownloadRequest { asset_id: id, ..Default::default() };
                online(&b, move |o| o.download(&req)).await
            }),
        )
        .route("/online-libraries/{*rest}", any(not_implemented))
        .route("/generate", any(not_implemented))
        .route("/generate/{*rest}", any(not_implemented))
        .route("/search-model/{*rest}", any(not_implemented))
        .route("/updates/check", any(not_implemented))
        .route("/subscriptions/{*rest}", any(not_implemented))
        .route("/growthbook/{*rest}", any(not_implemented))
        .route("/credit/{*rest}", any(not_implemented))
        .route("/surveys/{*rest}", any(not_implemented))
        .fallback(|| async { ApiError::new(404, "not_found", "Not found") })
        .layer(middleware::from_fn_with_state(b, validate_session))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .layer(middleware::map_response(connection_close))
        .with_state(backend)
}
