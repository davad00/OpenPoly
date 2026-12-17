//! Poliigon online library client (`poliigon_client/api.py`,
//! `poliigon_online_library.py`).
//!
//! The browse endpoints of `https://apiv2.poliigon.com/api/v2` accept an
//! anonymous caller identified by an `X-Anonymous-Id` header
//! (`_request_identified`). `PoliigonOnline` implements those: list the
//! online libraries, browse or text-search their assets, and asset detail.
//! Downloads need a logged-in account: `login` (email/password, `POST
//! /login`) or the browser flow (`/initiate/login` + `/validate/login`)
//! stores the access token in the OS credential store (`auth`), after which
//! requests send `Authorization: Bearer` instead of the anonymous id and
//! `download`/`download_to` work. `NullOnline` is the offline stub used by
//! tests and when the user opts out.
pub mod auth;
pub mod jobs;

pub use auth::{KeyringTokenStore, MemoryTokenStore, TokenStore, WebsiteLogin};
pub use jobs::{DownloadJob, DownloadManager, DownloadSpec, FileOptionsModel, JobStatus, OptionGroup, OptionValue, DETECTION_TIMEOUT, dcc_preferred_formats, model_format, pick_file_options, pick_file_options_for};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use thiserror::Error;

/// `env.py`: the API v2 base URL.
pub const API_BASE: &str = "https://apiv2.poliigon.com/api/v2";
/// `api.py` `TIMEOUT` (60.05 s); browse calls use a shorter one so the UI
/// does not hang for a minute on a dead connection.
const TIMEOUT: Duration = Duration::from_secs(30);
/// `api.py` `WATERMARK_RESOLUTION`.
pub const WATERMARK_RESOLUTION: &str = "watermark";
/// `api.py` `PREFERRED_FILE_TYPES`.
const PREFERRED_FILE_TYPES: [&str; 2] = ["jpg", "png"];
/// Thumbnails larger than this are refused.
const MAX_THUMB_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum OnlineError {
    #[error("the Poliigon online library is turned off")]
    Unavailable,
    #[error("downloading needs a Poliigon account login")]
    NotLoggedIn,
    #[error("cannot reach the Poliigon API: {0}")]
    Connection(String),
    #[error("Poliigon API error {status}: {message}")]
    Api { status: u16, code: String, message: String },
    #[error("{0}")]
    Other(String),
}

impl OnlineError {
    /// HTTP status and `error_code` for the local API's fail envelope.
    pub fn status_and_code(&self) -> (u16, &str) {
        match self {
            Self::Unavailable => (501, "not_implemented"),
            Self::NotLoggedIn => (401, "not_logged_in"),
            Self::Connection(_) => (503, "connection_error"),
            Self::Api { status, code, .. } => (*status, code.as_str()),
            Self::Other(_) => (500, "internal_error"),
        }
    }
}

/// `search_online_library_assets` arguments; every filter is optional.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OnlineSearchRequest {
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub library_id: Vec<String>,
    #[serde(default)]
    pub asset_type: Vec<String>,
    #[serde(default)]
    pub polydex_asset_type: Vec<String>,
    #[serde(default)]
    pub category: Vec<String>,
    #[serde(default)]
    pub is_free: Option<bool>,
    #[serde(default)]
    pub offset: Option<u64>,
    #[serde(default)]
    pub limit: Option<u64>,
}

impl OnlineSearchRequest {
    /// The URL path with filters as query params (`api.py`: filters always go
    /// in the URL, for the GET browse and the POST text search alike).
    pub fn path(&self) -> String {
        let mut params: Vec<(&str, String)> = Vec::new();
        for (key, values) in [
            ("library_id", &self.library_id),
            ("asset_type", &self.asset_type),
            ("polydex_asset_type", &self.polydex_asset_type),
            ("category", &self.category),
        ] {
            params.extend(values.iter().filter(|v| !v.is_empty()).map(|v| (key, v.clone())));
        }
        if let Some(free) = self.is_free {
            params.push(("is_free", free.to_string()));
        }
        if let Some(o) = self.offset {
            params.push(("offset", o.to_string()));
        }
        if let Some(l) = self.limit {
            params.push(("limit", l.to_string()));
        }
        let mut path = String::from("/online-libraries/assets");
        if !params.is_empty() {
            path.push('?');
            path.push_str(&encode_params(&params));
        }
        path
    }

    pub fn text_query(&self) -> Option<&str> {
        self.query.as_deref().map(str::trim).filter(|q| !q.is_empty())
    }
}

fn encode_params(params: &[(&str, String)]) -> String {
    use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
    params
        .iter()
        .map(|(k, v)| format!("{k}={}", utf8_percent_encode(v, NON_ALPHANUMERIC)))
        .collect::<Vec<_>>()
        .join("&")
}

/// One asset of a browse/search page, the fields the UI shows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OnlineAsset {
    pub asset_id: String,
    pub library_id: String,
    pub name: String,
    pub asset_type: String,
    pub polydex_asset_type: String,
    pub is_free: bool,
    pub asset_url: Option<String>,
    pub thumbnail_url: Option<String>,
}

impl OnlineAsset {
    /// Reads one `data[]` entry; `thumbnail_url` is the smallest preview at
    /// least `min_width` wide (else the largest).
    pub fn from_json(v: &Value, min_width: u64) -> Option<Self> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        let asset_id = v.get("asset_id")?.as_str()?.to_string();
        let mut srcset: Vec<(u64, String)> = v
            .get("previews")
            .and_then(Value::as_array)
            .and_then(|p| p.iter().find(|p| p.get("type").and_then(Value::as_str) == Some("image")))
            .and_then(|p| p.get("srcset"))
            .and_then(Value::as_array)
            .map(|set| {
                set.iter()
                    .filter_map(|e| Some((e.get("width").and_then(Value::as_u64).unwrap_or(0), e.get("url")?.as_str()?.to_string())))
                    .collect()
            })
            .unwrap_or_default();
        srcset.sort_by_key(|e| e.0);
        let thumbnail_url = srcset.iter().find(|e| e.0 >= min_width).or(srcset.last()).map(|e| e.1.clone());
        Some(Self {
            asset_id,
            library_id: s("library_id"),
            name: s("name"),
            asset_type: s("asset_type"),
            polydex_asset_type: s("polydex_asset_type"),
            is_free: v.get("is_free").and_then(Value::as_bool).unwrap_or(false),
            asset_url: v.get("asset_url").and_then(Value::as_str).map(str::to_string),
            thumbnail_url,
        })
    }
}

/// A browse/search page decoded for the UI.
#[derive(Debug, Clone, Default)]
pub struct OnlinePage {
    pub assets: Vec<OnlineAsset>,
    pub total: u64,
}

impl OnlinePage {
    pub fn from_json(v: &Value, min_width: u64) -> Self {
        let assets = v
            .get("data")
            .and_then(Value::as_array)
            .map(|d| d.iter().filter_map(|a| OnlineAsset::from_json(a, min_width)).collect())
            .unwrap_or_default();
        Self { assets, total: v.get("total").and_then(Value::as_u64).unwrap_or(0) }
    }
}

/// `OnlineDownloadRequest`: asset id plus the chosen file options.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OnlineDownloadRequest {
    #[serde(default)]
    pub asset_id: String,
    #[serde(default)]
    pub file_options: Value,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AccountStatus {
    pub logged_in: bool,
    pub user_name: Option<String>,
    pub subscription: Option<String>,
}

/// The online service. Results are the API's `results` objects, passed
/// through unchanged so the local `/online-libraries*` routes answer like
/// the original.
pub trait OnlineLibrary: Send + Sync {
    /// `GET /online-libraries`.
    fn libraries(&self) -> Result<Value, OnlineError>;
    /// `GET` (browse) or `POST` (text query) `/online-libraries/assets`.
    fn search(&self, req: &OnlineSearchRequest) -> Result<Value, OnlineError>;
    /// `GET /online-libraries/assets/{id}`, plus `default_file_options` and
    /// `is_watermarked` (`get_online_library_asset`).
    fn asset_details(&self, asset_id: &str) -> Result<Value, OnlineError>;
    fn download(&self, req: &OnlineDownloadRequest) -> Result<Value, OnlineError>;
    fn account_status(&self) -> AccountStatus {
        AccountStatus::default()
    }
    /// Downloads a preview image to the local cache and returns its path.
    fn thumbnail(&self, url: &str) -> Result<PathBuf, OnlineError>;
    fn is_enabled(&self) -> bool;
    /// `get_user_info` (`POST /me`), blocking; falls back to the cached
    /// status when the call fails.
    fn refresh_account(&self) -> AccountStatus {
        self.account_status()
    }
    /// `log_in`: email/password login; stores the token on success.
    fn login(&self, _email: &str, _password: &str) -> Result<AccountStatus, OnlineError> {
        Err(OnlineError::Unavailable)
    }
    /// `log_in_with_website`: starts a browser login; open `login_url`.
    fn start_website_login(&self) -> Result<WebsiteLogin, OnlineError> {
        Err(OnlineError::Unavailable)
    }
    /// `check_login_with_website_success`: `Ok(None)` while the user has not
    /// finished in the browser yet.
    fn check_website_login(&self, _login: &WebsiteLogin) -> Result<Option<AccountStatus>, OnlineError> {
        Err(OnlineError::Unavailable)
    }
    /// `log_out`: forgets the token (also when the server call fails).
    fn logout(&self) -> Result<(), OnlineError> {
        Ok(())
    }
    /// `download` plus fetching every file into `dest` (zips extracted);
    /// returns the files written.
    fn download_to(&self, _req: &OnlineDownloadRequest, _dest: &Path) -> Result<Vec<PathBuf>, OnlineError> {
        Err(OnlineError::Unavailable)
    }
}

/// Stub: every call fails with `OnlineError::Unavailable`.
#[derive(Debug, Default, Clone, Copy)]
pub struct NullOnline;

impl OnlineLibrary for NullOnline {
    fn libraries(&self) -> Result<Value, OnlineError> {
        Err(OnlineError::Unavailable)
    }
    fn search(&self, _: &OnlineSearchRequest) -> Result<Value, OnlineError> {
        Err(OnlineError::Unavailable)
    }
    fn asset_details(&self, _: &str) -> Result<Value, OnlineError> {
        Err(OnlineError::Unavailable)
    }
    fn download(&self, _: &OnlineDownloadRequest) -> Result<Value, OnlineError> {
        Err(OnlineError::Unavailable)
    }
    fn thumbnail(&self, _: &str) -> Result<PathBuf, OnlineError> {
        Err(OnlineError::Unavailable)
    }
    fn is_enabled(&self) -> bool {
        false
    }
}

/// `PLATFORM_NAME_POLYDEX`, sent by the browser login.
const PLATFORM: &str = "polydex";
/// Downloaded asset files larger than this are refused.
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024 * 1024;

/// Client for the Poliigon API: anonymous until logged in.
pub struct PoliigonOnline {
    base: String,
    anonymous_id: String,
    thumb_dir: PathBuf,
    http: reqwest::blocking::Client,
    /// File downloads only follow https URLs, except against a loopback
    /// test server.
    allow_http_files: bool,
    store: Box<dyn TokenStore>,
    /// The access token. Never logged.
    token: Mutex<Option<String>>,
    account: Mutex<AccountStatus>,
}

impl PoliigonOnline {
    /// `data_dir` holds the persisted anonymous id; `cache_dir/online_thumbs`
    /// the downloaded previews. The token comes from the OS credential store.
    pub fn new(data_dir: &Path, cache_dir: &Path) -> Result<Self, OnlineError> {
        let base = std::env::var("OPENPOLY_POLIIGON_API").unwrap_or_else(|_| API_BASE.to_string());
        Self::with_store(&base, data_dir, cache_dir, Box::new(KeyringTokenStore))
    }

    /// `new` with an explicit API base and token store (tests, mocks).
    pub fn with_store(base: &str, data_dir: &Path, cache_dir: &Path, store: Box<dyn TokenStore>) -> Result<Self, OnlineError> {
        let http = reqwest::blocking::Client::builder()
            .timeout(TIMEOUT)
            .user_agent(concat!("OpenPoly/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| OnlineError::Other(e.to_string()))?;
        let base = base.trim_end_matches('/').to_string();
        let token = store.load();
        let account = AccountStatus { logged_in: token.is_some(), ..Default::default() };
        Ok(Self {
            allow_http_files: base.starts_with("http://127.0.0.1"),
            base,
            anonymous_id: anonymous_id(data_dir),
            thumb_dir: cache_dir.join("online_thumbs"),
            http,
            store,
            token: Mutex::new(token),
            account: Mutex::new(account),
        })
    }

    fn token(&self) -> Option<String> {
        self.token.lock().unwrap().clone()
    }

    fn set_token(&self, token: Option<String>) {
        let result = match &token {
            Some(t) => self.store.save(t),
            None => self.store.clear(),
        };
        if let Err(err) = result {
            tracing::warn!("cannot update the stored Poliigon login: {err}");
        }
        *self.token.lock().unwrap() = token;
    }

    /// `set_on_invalidated`: a 401 to a token request means the token is
    /// dead; forget it so the next request goes anonymous.
    fn invalidate(&self) {
        tracing::info!("the Poliigon login expired");
        self.set_token(None);
        *self.account.lock().unwrap() = AccountStatus::default();
    }

    /// `_request_identified` through `_request_with_headers`: appends
    /// `format=plain`, sends the token (else the anonymous id), unwraps the
    /// `results` of a success envelope.
    fn request(&self, path: &str, body: Option<Value>) -> Result<Value, OnlineError> {
        let sep = if path.contains('?') { '&' } else { '?' };
        let token = self.token();
        let (status, v) = self.send(&format!("{path}{sep}format=plain"), body, token.as_deref(), token.is_none())?;
        if status == 401 && token.is_some() {
            self.invalidate();
        }
        unwrap_envelope(status, v)
    }

    /// `_request`: one call, raw status and JSON body.
    fn send(&self, path: &str, body: Option<Value>, bearer: Option<&str>, anonymous: bool) -> Result<(u16, Value), OnlineError> {
        let url = format!("{}{path}", self.base);
        let mut req = match body {
            Some(b) => self.http.post(&url).json(&b),
            None => self.http.get(&url),
        };
        req = req.header("Accept", "application/json");
        if let Some(t) = bearer {
            req = req.bearer_auth(t);
        } else if anonymous {
            req = req.header("X-Anonymous-Id", &self.anonymous_id);
        }
        let res = req.send().map_err(|e| OnlineError::Connection(e.to_string()))?;
        let status = res.status().as_u16();
        Ok((status, res.json().unwrap_or(Value::Null)))
    }

    /// `get_user_info`: `POST /me`; no subscription means "no plan".
    fn fetch_account(&self) -> Result<AccountStatus, OnlineError> {
        let v = self.request("/me", Some(json!({})))?;
        let user = v.get("user").unwrap_or(&v);
        let s = |o: &Value, k: &str| o.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
        let status = AccountStatus {
            logged_in: true,
            user_name: s(user, "name").or_else(|| s(user, "first_name")).or_else(|| s(user, "email")),
            subscription: v.get("subscription").and_then(|sub| s(sub, "plan_name")).or_else(|| Some("No plan".into())),
        };
        *self.account.lock().unwrap() = status.clone();
        Ok(status)
    }

    /// The user's account, refreshed from `/me` when logged in.
    fn reload_account(&self) -> AccountStatus {
        if self.token().is_none() {
            return AccountStatus::default();
        }
        match self.fetch_account() {
            Ok(s) => s,
            Err(err) => {
                tracing::warn!("cannot read the Poliigon account: {err}");
                self.account.lock().unwrap().clone()
            }
        }
    }

    fn accept_token(&self, token: &str) -> Result<AccountStatus, OnlineError> {
        self.set_token(Some(token.to_string()));
        Ok(self.reload_account())
    }

    /// `download_asset_file`: one file to `target` through a `.part` file.
    fn fetch_file(&self, url: &str, target: &Path, expected: Option<u64>) -> Result<(), OnlineError> {
        let secure = url.starts_with("https://") || (self.allow_http_files && url.starts_with("http://127.0.0.1"));
        if !secure {
            return Err(OnlineError::Other("only https download URLs are fetched".into()));
        }
        let mut res = self.http.get(url).timeout(Duration::from_secs(60 * 60)).send().map_err(|e| OnlineError::Connection(e.to_string()))?;
        if !res.status().is_success() {
            let status = res.status().as_u16();
            let code = if status == 403 || status == 410 { "url_expired" } else { "download_failed" };
            return Err(OnlineError::Api { status, code: code.into(), message: "the file download was refused".into() });
        }
        if res.content_length().is_some_and(|l| l > MAX_FILE_BYTES) {
            return Err(OnlineError::Other("download file too large".into()));
        }
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir).map_err(|e| OnlineError::Other(e.to_string()))?;
        }
        let part = target.with_extension("part");
        let written = (|| -> std::io::Result<u64> {
            let mut f = std::fs::File::create(&part)?;
            let n = std::io::copy(&mut (&mut res).take(MAX_FILE_BYTES + 1), &mut f)?;
            f.sync_all()?;
            Ok(n)
        })()
        .map_err(|e| OnlineError::Connection(e.to_string()));
        let check = written.and_then(|n| match expected {
            _ if n > MAX_FILE_BYTES => Err(OnlineError::Other("download file too large".into())),
            Some(e) if e > 0 && e != n => Err(OnlineError::Connection(format!("incomplete download ({n} of {e} bytes)"))),
            _ => Ok(()),
        });
        if let Err(err) = check {
            let _ = std::fs::remove_file(&part);
            return Err(err);
        }
        std::fs::rename(&part, target).map_err(|e| OnlineError::Other(e.to_string()))
    }
}

/// `_path_inside`: a relative file path from the API, kept inside `root`.
fn path_inside(root: &Path, rel: &str) -> Result<PathBuf, OnlineError> {
    let rel = Path::new(rel);
    if rel.as_os_str().is_empty() || !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(OnlineError::Other(format!("unsafe download path {}", rel.display())));
    }
    Ok(root.join(rel))
}

/// `_extract_zip`: unpacks next to the archive, deletes it, returns the files.
fn extract_zip(archive: &Path) -> Result<Vec<PathBuf>, OnlineError> {
    let err = |e: &dyn std::fmt::Display| OnlineError::Other(format!("cannot extract {}: {e}", archive.display()));
    let dir = archive.parent().unwrap_or(Path::new("."));
    let mut zip = zip::ZipArchive::new(std::fs::File::open(archive).map_err(|e| err(&e))?).map_err(|e| err(&e))?;
    let mut out = Vec::new();
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| err(&e))?;
        let Some(rel) = entry.enclosed_name() else { continue };
        let target = dir.join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&target).map_err(|e| err(&e))?;
            continue;
        }
        if let Some(p) = target.parent() {
            std::fs::create_dir_all(p).map_err(|e| err(&e))?;
        }
        let mut f = std::fs::File::create(&target).map_err(|e| err(&e))?;
        std::io::copy(&mut entry, &mut f).map_err(|e| err(&e))?;
        out.push(target);
    }
    drop(zip);
    let _ = std::fs::remove_file(archive);
    Ok(out)
}

/// The message of a failed login (`log_in` error mapping).
fn login_error(status: u16, v: &Value) -> OnlineError {
    let msg = v.get("message").and_then(Value::as_str).unwrap_or_default();
    if msg.contains("do not match") {
        return OnlineError::Api { status, code: "wrong_credentials".into(), message: "The email or password is wrong.".into() };
    }
    match unwrap_envelope(status, v.clone()) {
        Err(e) => e,
        Ok(_) => OnlineError::Api { status: 502, code: "no_token".into(), message: "the login response had no token".into() },
    }
}

fn access_token(v: &Value) -> Option<String> {
    v.get("access_token")
        .or_else(|| v.get("results").and_then(|r| r.get("access_token")))
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
}

fn unwrap_envelope(status: u16, v: Value) -> Result<Value, OnlineError> {
    let ok = (200..300).contains(&status) && v.get("status").and_then(Value::as_str) != Some("fail");
    if ok {
        return Ok(v.get("results").cloned().unwrap_or(v));
    }
    let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    Err(OnlineError::Api {
        status: if (200..300).contains(&status) { 502 } else { status },
        code: text("error_code").unwrap_or_else(|| "api_error".into()),
        message: text("message").or_else(|| text("error")).unwrap_or_else(|| format!("HTTP {status}")),
    })
}

impl OnlineLibrary for PoliigonOnline {
    fn libraries(&self) -> Result<Value, OnlineError> {
        self.request("/online-libraries", None)
    }

    fn search(&self, req: &OnlineSearchRequest) -> Result<Value, OnlineError> {
        let body = req.text_query().map(|q| json!({ "query": q }));
        self.request(&req.path(), body)
    }

    fn asset_details(&self, asset_id: &str) -> Result<Value, OnlineError> {
        use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
        let mut v = self.request(&format!("/online-libraries/assets/{}", utf8_percent_encode(asset_id, NON_ALPHANUMERIC)), None)?;
        add_default_file_options(&mut v, false);
        Ok(v)
    }

    /// `download_online_library_asset`: the download urls (`files`) of the
    /// asset for `file_options` (null means the whole asset).
    fn download(&self, req: &OnlineDownloadRequest) -> Result<Value, OnlineError> {
        use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
        if self.token().is_none() {
            return Err(OnlineError::NotLoggedIn);
        }
        if req.asset_id.trim().is_empty() {
            return Err(OnlineError::Other("no asset id".into()));
        }
        let path = format!("/online-libraries/assets/{}/download", utf8_percent_encode(&req.asset_id, NON_ALPHANUMERIC));
        let payload = if req.file_options.is_null() { json!({}) } else { json!({ "file_options": req.file_options }) };
        match self.request(&path, Some(payload)) {
            Err(OnlineError::Api { status: 401, .. }) => Err(OnlineError::NotLoggedIn),
            r => r,
        }
    }

    fn download_to(&self, req: &OnlineDownloadRequest, dest: &Path) -> Result<Vec<PathBuf>, OnlineError> {
        let results = self.download(req)?;
        let files = results.get("files").and_then(Value::as_array).cloned().unwrap_or_default();
        if files.is_empty() {
            return Err(OnlineError::Other("the download has no files".into()));
        }
        let mut out = Vec::new();
        for file in &files {
            let s = |k: &str| file.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
            let url = s("url").ok_or_else(|| OnlineError::Other("a download file has no url".into()))?;
            let target = path_inside(dest, s("path").or(s("name")).unwrap_or_default())?;
            self.fetch_file(url, &target, file.get("bytes").and_then(Value::as_u64))?;
            if s("container") == Some("zip") {
                out.extend(extract_zip(&target)?);
            } else {
                out.push(target);
            }
        }
        Ok(out)
    }

    fn refresh_account(&self) -> AccountStatus {
        self.reload_account()
    }

    fn account_status(&self) -> AccountStatus {
        if self.token().is_none() {
            return AccountStatus::default();
        }
        self.account.lock().unwrap().clone()
    }

    fn login(&self, email: &str, password: &str) -> Result<AccountStatus, OnlineError> {
        let (status, v) = self.send("/login", Some(json!({ "email": email.trim(), "password": password })), None, false)?;
        match access_token(&v) {
            Some(token) if (200..300).contains(&status) => self.accept_token(&token),
            _ => Err(login_error(status, &v)),
        }
    }

    fn start_website_login(&self) -> Result<WebsiteLogin, OnlineError> {
        let meta = json!({ "addon_version": env!("CARGO_PKG_VERSION"), "software_version": env!("CARGO_PKG_VERSION"), "software_name": PLATFORM });
        let (status, v) = self.send("/initiate/login", Some(json!({ "platform": PLATFORM, "meta": meta })), None, false)?;
        let v = unwrap_envelope(status, v)?;
        let s = |k: &str| v.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
        match (s("login_url"), s("login_token")) {
            (Some(login_url), Some(login_token)) => Ok(WebsiteLogin { login_url, login_token }),
            _ => Err(OnlineError::Api { status: 502, code: "login_not_initiated".into(), message: "the browser login could not start".into() }),
        }
    }

    fn check_website_login(&self, login: &WebsiteLogin) -> Result<Option<AccountStatus>, OnlineError> {
        let meta = json!({ "optin": false, "addon_version": env!("CARGO_PKG_VERSION"), "software_version": env!("CARGO_PKG_VERSION"), "software_name": PLATFORM });
        let body = json!({ "platform": PLATFORM, "login_token": login.login_token, "meta": meta });
        let (status, v) = self.send("/validate/login", Some(body), None, false)?;
        if status == 401 {
            return Ok(None);
        }
        match access_token(&v) {
            Some(token) if (200..300).contains(&status) => self.accept_token(&token).map(Some),
            _ if (200..300).contains(&status) => Ok(None),
            _ => Err(login_error(status, &v)),
        }
    }

    fn logout(&self) -> Result<(), OnlineError> {
        let Some(token) = self.token() else { return Ok(()) };
        let r = self.send("/logout?format=plain", Some(json!({})), Some(&token), false);
        self.set_token(None);
        *self.account.lock().unwrap() = AccountStatus::default();
        if let Err(err) = &r {
            tracing::warn!("the Poliigon logout call failed, the login was forgotten anyway: {err}");
        }
        Ok(())
    }

    fn thumbnail(&self, url: &str) -> Result<PathBuf, OnlineError> {
        if !url.starts_with("https://") {
            return Err(OnlineError::Other("only https preview URLs are fetched".into()));
        }
        let ext = Path::new(url.split('?').next().unwrap_or(url))
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| ["png", "jpg", "jpeg", "webp"].contains(&e.to_ascii_lowercase().as_str()))
            .unwrap_or("img")
            .to_ascii_lowercase();
        let path = self.thumb_dir.join(format!("{}.{ext}", blake3::hash(url.as_bytes()).to_hex()));
        if path.is_file() {
            return Ok(path);
        }
        let res = self.http.get(url).send().map_err(|e| OnlineError::Connection(e.to_string()))?;
        if !res.status().is_success() {
            return Err(OnlineError::Api { status: res.status().as_u16(), code: "thumbnail_failed".into(), message: url.into() });
        }
        let bytes = res.bytes().map_err(|e| OnlineError::Connection(e.to_string()))?;
        if bytes.len() > MAX_THUMB_BYTES {
            return Err(OnlineError::Other("preview image too large".into()));
        }
        std::fs::create_dir_all(&self.thumb_dir).map_err(|e| OnlineError::Other(e.to_string()))?;
        let tmp = path.with_extension("part");
        std::fs::write(&tmp, &bytes).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| OnlineError::Other(e.to_string()))?;
        Ok(path)
    }

    fn is_enabled(&self) -> bool {
        true
    }
}

/// The persisted anonymous id (`MetadataKey.AnonymousId` in the original,
/// kept in its encrypted metadata). How the original first creates it is not
/// established; a random UUID v4 is accepted by the API.
fn anonymous_id(data_dir: &Path) -> String {
    let path = data_dir.join("anonymous_id");
    if let Ok(s) = std::fs::read_to_string(&path) {
        let s = s.trim();
        if !s.is_empty() {
            return s.to_string();
        }
    }
    let id = uuid::Uuid::new_v4().to_string();
    if let Err(err) = std::fs::write(&path, &id) {
        tracing::warn!("cannot save the anonymous id: {err}");
    }
    id
}

/// `get_online_library_asset`: sets `default_file_options` (`_default_file_options`)
/// and `is_watermarked`.
pub fn add_default_file_options(v: &mut Value, unlimited: bool) {
    let Some(obj) = v.as_object_mut() else { return };
    let groups = obj.get("file_options").and_then(Value::as_array).cloned().unwrap_or_default();
    let sets = obj.get("option_sets").and_then(Value::as_array).cloned().unwrap_or_default();
    let default = default_file_options(&groups, &sets, unlimited);
    let watermarked = default.get("resolution").and_then(Value::as_str) == Some(WATERMARK_RESOLUTION);
    obj.insert("default_file_options".into(), Value::Object(default));
    obj.insert("is_watermarked".into(), Value::Bool(watermarked));
}

fn default_file_options(file_options: &[Value], option_sets: &[Value], unlimited: bool) -> Map<String, Value> {
    let groups: Vec<String> = file_options
        .iter()
        .map(|g| g.get("group").and_then(Value::as_str).unwrap_or_default().to_string())
        .collect();
    let rows: Vec<Vec<Value>> = option_sets.iter().filter_map(|r| r.as_array().cloned()).collect();
    // `_default_candidates`
    let mut candidates = rows;
    if let Some(res) = groups.iter().position(|g| g == "resolution") {
        let is_wm = |r: &Vec<Value>| r.get(res).and_then(Value::as_str) == Some(WATERMARK_RESOLUTION);
        if candidates.iter().any(is_wm) {
            candidates.retain(|r| is_wm(r) != unlimited);
        }
    }
    for (index, group) in file_options.iter().enumerate() {
        let default = group.get("default").cloned().unwrap_or(Value::Null);
        let preferred: Vec<Value> = if groups[index] == "file_type" && default.is_null() {
            PREFERRED_FILE_TYPES.iter().map(|s| json!(s)).chain([Value::Null]).collect()
        } else {
            vec![default]
        };
        // `_keep_preferred`
        for value in preferred {
            let matching: Vec<Vec<Value>> =
                candidates.iter().filter(|r| r.get(index).unwrap_or(&Value::Null) == &value).cloned().collect();
            if !matching.is_empty() {
                candidates = matching;
                break;
            }
        }
    }
    let Some(first) = candidates.first() else { return Map::new() };
    groups.into_iter().zip(first.iter().cloned()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_online_is_unavailable() {
        let o = NullOnline;
        assert!(matches!(o.search(&Default::default()), Err(OnlineError::Unavailable)));
        assert!(matches!(o.asset_details("1"), Err(OnlineError::Unavailable)));
        assert!(matches!(o.download(&Default::default()), Err(OnlineError::Unavailable)));
        assert!(!o.account_status().logged_in);
    }

    #[test]
    fn search_path_puts_filters_in_url() {
        let req = OnlineSearchRequest {
            query: Some("  wood ".into()),
            library_id: vec!["poliigon".into(), "polyhaven".into()],
            category: vec!["textures/wood".into()],
            is_free: Some(true),
            limit: Some(50),
            ..Default::default()
        };
        assert_eq!(
            req.path(),
            "/online-libraries/assets?library_id=poliigon&library_id=polyhaven&category=textures%2Fwood&is_free=true&limit=50"
        );
        assert_eq!(req.text_query(), Some("wood"));
        assert_eq!(OnlineSearchRequest::default().path(), "/online-libraries/assets");
    }

    #[test]
    fn page_parses_api_shape() {
        let v = json!({"total": 13209, "data": [{
            "asset_id": "phn_x", "library_id": "polyhaven", "name": "X", "asset_type": "hdri",
            "polydex_asset_type": "hdri", "is_free": true, "asset_url": "https://polyhaven.com/a/x",
            "previews": [{"type": "image", "srcset": [
                {"url": "https://c/1024.png", "width": 1024}, {"url": "https://c/256.png", "width": 256},
                {"url": "https://c/512.png", "width": 512}]}]}]});
        let p = OnlinePage::from_json(&v, 300);
        assert_eq!(p.total, 13209);
        assert_eq!(p.assets[0].thumbnail_url.as_deref(), Some("https://c/512.png"));
        assert!(p.assets[0].is_free);
    }

    #[test]
    fn envelope_errors_keep_code() {
        let e = unwrap_envelope(401, json!({"status": "fail", "error_code": "unauthorized", "message": "no"})).unwrap_err();
        assert_eq!(e.status_and_code(), (401, "unauthorized"));
        assert_eq!(unwrap_envelope(200, json!({"status": "success", "results": {"a": 1}})).unwrap(), json!({"a": 1}));
    }

    /// One recorded request: method, path, lowercase header lines, body.
    #[derive(Debug, Clone)]
    struct Seen {
        method: String,
        path: String,
        headers: Vec<String>,
        body: String,
    }

    /// A loopback HTTP server answering every request with `route`.
    fn mock(route: impl Fn(&Seen) -> (u16, Vec<u8>) + Send + 'static) -> (String, std::sync::Arc<Mutex<Vec<Seen>>>) {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                let mut parts = line.split_whitespace();
                let method = parts.next().unwrap_or_default().to_string();
                let path = parts.next().unwrap_or_default().to_string();
                let mut headers = Vec::new();
                let mut len = 0usize;
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                    let h = h.trim().to_ascii_lowercase();
                    if let Some(v) = h.strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap_or(0);
                    }
                    headers.push(h);
                }
                let mut body = vec![0; len];
                let _ = reader.read_exact(&mut body);
                let req = Seen { method, path, headers, body: String::from_utf8_lossy(&body).into() };
                let (status, payload) = route(&req);
                log.lock().unwrap().push(req);
                let head = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", payload.len());
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&payload);
            }
        });
        (base, seen)
    }

    fn client(base: &str, store: MemoryTokenStore) -> (PoliigonOnline, PathBuf) {
        let dir = std::env::temp_dir().join(format!("openpoly-online-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        (PoliigonOnline::with_store(base, &dir, &dir, Box::new(store)).unwrap(), dir)
    }

    fn json_body(v: Value) -> Vec<u8> {
        v.to_string().into_bytes()
    }

    #[test]
    fn download_without_login_is_refused_locally() {
        let (base, seen) = mock(|_| (500, Vec::new()));
        let (c, dir) = client(&base, MemoryTokenStore::default());
        assert!(matches!(c.download(&OnlineDownloadRequest { asset_id: "1".into(), ..Default::default() }), Err(OnlineError::NotLoggedIn)));
        assert!(!c.account_status().logged_in);
        assert!(seen.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn login_stores_token_and_sends_bearer() {
        let (base, seen) = mock(|r| match r.path.split('?').next().unwrap() {
            "/login" => (200, json_body(json!({"access_token": "tok-123"}))),
            "/me" => (200, json_body(json!({"status": "success", "results": {"user": {"name": "Ada"}, "subscription": {"plan_name": "Pro"}}}))),
            "/online-libraries" => (200, json_body(json!({"status": "success", "results": {"data": []}}))),
            "/logout" => (200, json_body(json!({"status": "success"}))),
            _ => (404, Vec::new()),
        });
        let (c, dir) = client(&base, MemoryTokenStore::default());
        let status = c.login(" ada@example.com ", "pw").unwrap();
        assert!(status.logged_in);
        assert_eq!(status.user_name.as_deref(), Some("Ada"));
        assert_eq!(status.subscription.as_deref(), Some("Pro"));
        assert_eq!(c.store.load().as_deref(), Some("tok-123"));
        c.libraries().unwrap();
        c.logout().unwrap();
        assert_eq!(c.store.load(), None);
        assert!(!c.account_status().logged_in);
        let seen = seen.lock().unwrap();
        let login: Value = serde_json::from_str(&seen[0].body).unwrap();
        assert_eq!(login, json!({"email": "ada@example.com", "password": "pw"}));
        assert!(!seen[0].headers.iter().any(|h| h.starts_with("authorization") || h.starts_with("x-anonymous-id")));
        let libs = seen.iter().find(|s| s.path.starts_with("/online-libraries")).unwrap();
        assert!(libs.headers.iter().any(|h| h == "authorization: bearer tok-123"));
        assert!(!libs.headers.iter().any(|h| h.starts_with("x-anonymous-id")));
        assert!(seen.iter().any(|s| s.method == "POST" && s.path.starts_with("/logout")));
        drop(seen);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn wrong_password_maps_to_wrong_credentials() {
        let (base, _) = mock(|_| (401, json_body(json!({"message": "These credentials do not match our records."}))));
        let (c, dir) = client(&base, MemoryTokenStore::default());
        let err = c.login("a@b.c", "bad").unwrap_err();
        assert_eq!(err.status_and_code(), (401, "wrong_credentials"));
        assert_eq!(c.store.load(), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn website_login_polls_until_token() {
        let calls = std::sync::Arc::new(Mutex::new(0));
        let n = calls.clone();
        let (base, seen) = mock(move |r| match r.path.split('?').next().unwrap() {
            "/initiate/login" => (200, json_body(json!({"status": "success", "login_url": "https://poliigon.com/x", "login_token": "lt"}))),
            "/validate/login" => {
                let mut n = n.lock().unwrap();
                *n += 1;
                if *n == 1 { (401, Vec::new()) } else { (200, json_body(json!({"status": "success", "access_token": "web-tok"}))) }
            }
            "/me" => (200, json_body(json!({"status": "success", "results": {}}))),
            _ => (404, Vec::new()),
        });
        let (c, dir) = client(&base, MemoryTokenStore::default());
        let login = c.start_website_login().unwrap();
        assert_eq!(login.login_url, "https://poliigon.com/x");
        assert!(c.check_website_login(&login).unwrap().is_none());
        let status = c.check_website_login(&login).unwrap().unwrap();
        assert!(status.logged_in);
        assert_eq!(status.subscription.as_deref(), Some("No plan"));
        assert_eq!(c.store.load().as_deref(), Some("web-tok"));
        let seen = seen.lock().unwrap();
        let init: Value = serde_json::from_str(&seen[0].body).unwrap();
        assert_eq!(init["platform"], "polydex");
        assert!(!format!("{login:?}").contains("lt"));
        drop(seen);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn expired_token_is_forgotten() {
        let (base, _) = mock(|_| (401, json_body(json!({"status": "fail", "error_code": "unauthorized"}))));
        let (c, dir) = client(&base, MemoryTokenStore::with_token("old"));
        assert!(c.account_status().logged_in);
        let r = c.download(&OnlineDownloadRequest { asset_id: "a".into(), file_options: Value::Null });
        assert!(matches!(r, Err(OnlineError::NotLoggedIn)));
        assert_eq!(c.store.load(), None);
        assert!(!c.account_status().logged_in);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn download_to_fetches_and_extracts() {
        use std::io::Write;
        let mut zip_bytes = Vec::new();
        {
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut zip_bytes));
            w.start_file("inner/normal.png", zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(b"png").unwrap();
            w.finish().unwrap();
        }
        let base_cell = std::sync::Arc::new(Mutex::new(String::new()));
        let b = base_cell.clone();
        let (base, seen) = mock(move |r| {
            let base = b.lock().unwrap().clone();
            match r.path.split('?').next().unwrap() {
                "/online-libraries/assets/ph%5Fwood/download" => (200, json_body(json!({"status": "success", "results": {"files": [
                    {"name": "color.jpg", "path": "wood/color.jpg", "url": format!("{base}/f/color"), "bytes": 5, "container": null},
                    {"name": "maps.zip", "path": null, "url": format!("{base}/f/zip"), "bytes": null, "container": "zip"},
                    ]}}))),
                "/f/color" => (200, b"color".to_vec()),
                "/f/zip" => (200, zip_bytes.clone()),
                _ => (404, Vec::new()),
            }
        });
        *base_cell.lock().unwrap() = base.clone();
        let (c, dir) = client(&base, MemoryTokenStore::with_token("t"));
        let dest = dir.join("dest");
        let req = OnlineDownloadRequest { asset_id: "ph_wood".into(), file_options: json!({"resolution": "2K"}) };
        let files = c.download_to(&req, &dest).unwrap();
        assert_eq!(files, vec![dest.join("wood/color.jpg"), dest.join("inner/normal.png")]);
        assert_eq!(std::fs::read(dest.join("wood/color.jpg")).unwrap(), b"color");
        assert!(!dest.join("maps.zip").exists());
        let seen = seen.lock().unwrap();
        let body: Value = serde_json::from_str(&seen[0].body).unwrap();
        assert_eq!(body, json!({"file_options": {"resolution": "2K"}}));
        assert!(seen[0].headers.iter().any(|h| h == "authorization: bearer t"));
        drop(seen);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unsafe_file_paths_are_rejected() {
        let root = Path::new("root");
        assert!(path_inside(root, "../x").is_err());
        assert!(path_inside(root, "").is_err());
        assert!(path_inside(root, "C:\\x").is_err());
        assert!(path_inside(root, "/x").is_err());
        assert_eq!(path_inside(root, "a/b.png").unwrap(), root.join("a/b.png"));
    }

    #[test]
    fn default_options_prefer_jpg_and_hold_watermark() {
        let mut v = json!({
            "file_options": [{"group": "resolution", "default": "2K"}, {"group": "file_type", "default": null}],
            "option_sets": [["watermark", "jpg"], ["2K", "exr"], ["2K", "png"], ["4K", "jpg"]]
        });
        add_default_file_options(&mut v, false);
        assert_eq!(v["default_file_options"], json!({"resolution": "watermark", "file_type": "jpg"}));
        assert_eq!(v["is_watermarked"], true);
        add_default_file_options(&mut v, true);
        assert_eq!(v["default_file_options"], json!({"resolution": "2K", "file_type": "png"}));
        assert_eq!(v["is_watermarked"], false);
    }
}
