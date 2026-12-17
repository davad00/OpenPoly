//! Public online libraries that need no account: Poly Haven
//! (`https://api.polyhaven.com`) and ambientCG (`https://ambientcg.com/api/v2`).
//!
//! Both implement `openpoly_online::OnlineLibrary` and answer `libraries` and
//! `search` in the same shape as the Poliigon API (`{"data": [...], "total"}`
//! with `previews[].srcset`), so `openpoly_online::OnlinePage::from_json` reads
//! them unchanged. Each source lists one "library" per asset type
//! (`polyhaven-hdris`, `ambientcg-material`, ...) so the page's library chips
//! act as type filters.
//!
//! `download` takes `file_options = {"resolution": "1k", "dest_dir": "<dir>"}`
//! and writes the files into `<dest_dir>/<asset_id>/`, returning
//! `{"path": "<dir>/<asset_id>", "files": [...]}`.
use openpoly_online::{OnlineDownloadRequest, OnlineError, OnlineLibrary, OnlineSearchRequest};
use serde_json::{Value, json};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

pub const POLYHAVEN_API: &str = "https://api.polyhaven.com";
pub const AMBIENTCG_API: &str = "https://ambientcg.com/api/v2";
const TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const MAX_THUMB_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_LIMIT: u64 = 60;

fn http(timeout: Duration) -> Result<reqwest::blocking::Client, OnlineError> {
    reqwest::blocking::Client::builder()
        .timeout(timeout)
        .user_agent(concat!("OpenPoly/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| OnlineError::Other(e.to_string()))
}

fn get_json(http: &reqwest::blocking::Client, url: &str) -> Result<Value, OnlineError> {
    let res = http.get(url).header("Accept", "application/json").send().map_err(|e| OnlineError::Connection(e.to_string()))?;
    let status = res.status().as_u16();
    if !res.status().is_success() {
        return Err(OnlineError::Api { status, code: "api_error".into(), message: format!("HTTP {status} for {url}") });
    }
    res.json().map_err(|e| OnlineError::Other(format!("bad JSON from {url}: {e}")))
}

fn get_bytes(http: &reqwest::blocking::Client, url: &str, max: Option<usize>) -> Result<Vec<u8>, OnlineError> {
    if !url.starts_with("https://") {
        return Err(OnlineError::Other(format!("only https URLs are fetched: {url}")));
    }
    let mut res = http.get(url).send().map_err(|e| OnlineError::Connection(e.to_string()))?;
    if !res.status().is_success() {
        return Err(OnlineError::Api { status: res.status().as_u16(), code: "download_failed".into(), message: url.into() });
    }
    let mut buf = Vec::new();
    match max {
        Some(m) => {
            (&mut res).take(m as u64 + 1).read_to_end(&mut buf).map_err(|e| OnlineError::Connection(e.to_string()))?;
            if buf.len() > m {
                return Err(OnlineError::Other("preview image too large".into()));
            }
        }
        None => {
            res.read_to_end(&mut buf).map_err(|e| OnlineError::Connection(e.to_string()))?;
        }
    }
    Ok(buf)
}

fn io(e: std::io::Error) -> OnlineError {
    OnlineError::Other(e.to_string())
}

/// Writes atomically through a `.part` file.
fn write_file(path: &Path, bytes: &[u8]) -> Result<(), OnlineError> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(io)?;
    }
    let tmp = path.with_extension("part");
    std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, path)).map_err(io)
}

/// Shared preview cache: `<cache>/online_thumbs/<blake3(url)>.<ext>`.
fn cached_thumbnail(http: &reqwest::blocking::Client, dir: &Path, url: &str) -> Result<PathBuf, OnlineError> {
    let ext = Path::new(url.split('?').next().unwrap_or(url))
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|e| ["png", "jpg", "jpeg", "webp"].contains(&e.as_str()))
        .unwrap_or_else(|| "img".into());
    let path = dir.join(format!("{}.{ext}", blake3::hash(url.as_bytes()).to_hex()));
    if path.is_file() {
        return Ok(path);
    }
    let bytes = get_bytes(http, url, Some(MAX_THUMB_BYTES))?;
    write_file(&path, &bytes)?;
    Ok(path)
}

/// A relative path from an API or a zip that stays inside its folder.
pub fn safe_relative(rel: &str) -> Option<PathBuf> {
    let p = Path::new(rel);
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Normal(s) => out.push(s),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

fn safe_id(id: &str) -> Result<&str, OnlineError> {
    if !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        Ok(id)
    } else {
        Err(OnlineError::Other(format!("invalid asset id {id:?}")))
    }
}

fn enc(s: &str) -> String {
    percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string()
}

/// `(resolution, dest_dir)` from `file_options`.
fn download_options(req: &OnlineDownloadRequest, default_res: &str) -> Result<(String, PathBuf), OnlineError> {
    let res = req.file_options.get("resolution").and_then(Value::as_str).unwrap_or(default_res).to_string();
    let dest = req
        .file_options
        .get("dest_dir")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| OnlineError::Other("file_options.dest_dir is required".into()))?;
    Ok((res, PathBuf::from(dest)))
}

fn library_list(libs: &[(String, &str, u64)]) -> Value {
    json!({ "data": libs.iter().map(|(id, name, n)| json!({"library_id": id, "name": name, "asset_count": n})).collect::<Vec<_>>() })
}

fn tokens(q: Option<&str>) -> Vec<String> {
    q.map(|q| q.split_whitespace().map(str::to_lowercase).collect()).unwrap_or_default()
}

// ---------------------------------------------------------------- Poly Haven

/// Poly Haven `type` codes in `/assets`: 0 hdri, 1 texture, 2 model.
const PH_TYPES: [(&str, &str, &str, &str); 3] =
    [("polyhaven-hdris", "Poly Haven HDRIs", "hdri", "hdris"), ("polyhaven-textures", "Poly Haven Textures", "texture", "textures"), ("polyhaven-models", "Poly Haven Models", "model", "models")];

/// One `/assets` entry turned into the Poliigon page shape.
fn ph_asset(id: &str, v: &Value) -> Option<(Value, String)> {
    let t = v.get("type").and_then(Value::as_u64)? as usize;
    let (lib, _, kind, _) = PH_TYPES.get(t)?;
    let name = v.get("name").and_then(Value::as_str).unwrap_or(id);
    let mut hay = format!("{id} {name}").to_lowercase();
    for k in ["tags", "categories"] {
        for s in v.get(k).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            hay.push(' ');
            hay.push_str(&s.to_lowercase());
        }
    }
    let thumb = |w: u32| format!("https://cdn.polyhaven.com/asset_img/thumbs/{id}.png?width={w}&height={w}");
    let entry = json!({
        "asset_id": id, "library_id": lib, "name": name, "asset_type": kind, "polydex_asset_type": kind,
        "is_free": true, "asset_url": format!("https://polyhaven.com/a/{id}"),
        "download_count": v.get("download_count").and_then(Value::as_u64).unwrap_or(0),
        "previews": [{"type": "image", "srcset": [{"url": thumb(256), "width": 256}, {"url": thumb(512), "width": 512}]}],
    });
    Some((entry, hay))
}

/// Singular-ish form of a word: `bricks` -> `brick`, `leaves` -> `leave`.
fn stem(w: &str) -> &str {
    if w.len() > 3 && w.ends_with('s') && !w.ends_with("ss") { &w[..w.len() - 1] } else { w }
}

/// Relevance of one Poly Haven asset for the query words; `None` when a
/// word matches nothing. Whole-word hits in the name weigh most, then tags,
/// then categories, then word prefixes, then any substring.
pub fn polyhaven_score(id: &str, v: &Value, words: &[String]) -> Option<u32> {
    let lower = |s: &str| s.to_lowercase();
    let split = |s: &str| -> Vec<String> { lower(s).split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(|w| stem(w).to_string()).collect() };
    let name = v.get("name").and_then(Value::as_str).unwrap_or(id);
    let mut name_words = split(name);
    name_words.extend(split(id));
    let list = |k: &str| -> Vec<String> { v.get(k).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).flat_map(|s| split(s)).collect() };
    let tags = list("tags");
    let cats = list("categories");
    let hay = format!("{} {id} {} {}", lower(name), tags.join(" "), cats.join(" "));
    let mut score = 0;
    for w in words {
        let w = stem(w);
        let s = if name_words.iter().any(|n| n == w) {
            10
        } else if tags.iter().any(|t| t == w) {
            6
        } else if cats.iter().any(|c| c == w) {
            5
        } else if name_words.iter().chain(&tags).chain(&cats).any(|n| n.starts_with(w)) {
            3
        } else if hay.contains(w) {
            1
        } else {
            return None;
        };
        score += s;
    }
    Some(score)
}

/// Filters, ranks and pages a full `/assets?t=all` map: by relevance for a
/// text query, else most downloaded first.
pub fn polyhaven_search(all: &Value, req: &OnlineSearchRequest) -> Value {
    let words = tokens(req.text_query());
    let types: Vec<&str> = req.asset_type.iter().chain(&req.polydex_asset_type).map(String::as_str).collect();
    let cats: Vec<String> = req.category.iter().map(|c| c.to_lowercase()).collect();
    let mut hits: Vec<(u32, Value)> = all
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, v)| {
            cats.is_empty()
                || v.get("categories").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).any(|c| cats.contains(&c.to_lowercase()))
        })
        .filter_map(|(id, v)| Some((polyhaven_score(id, v, &words)?, ph_asset(id, v)?.0)))
        .filter(|(_, a)| {
            let lib = a["library_id"].as_str().unwrap_or_default();
            let kind = a["asset_type"].as_str().unwrap_or_default();
            (req.library_id.is_empty() || req.library_id.iter().any(|l| l == lib)) && (types.is_empty() || types.contains(&kind))
        })
        .collect();
    hits.sort_by(|(sa, a), (sb, b)| {
        sb.cmp(sa)
            .then_with(|| b["download_count"].as_u64().cmp(&a["download_count"].as_u64()))
            .then_with(|| a["name"].as_str().cmp(&b["name"].as_str()))
    });
    let hits: Vec<Value> = hits.into_iter().map(|(_, a)| a).collect();
    let total = hits.len() as u64;
    let offset = req.offset.unwrap_or(0) as usize;
    let limit = req.limit.unwrap_or(DEFAULT_LIMIT) as usize;
    let data: Vec<Value> = hits.into_iter().skip(offset).take(limit).collect();
    json!({ "data": data, "total": total })
}

/// Picks `res` if offered, else the smallest resolution key (`1k` < `2k` ...).
fn pick_res<'a>(map: &'a serde_json::Map<String, Value>, res: &str) -> Option<&'a Value> {
    let res = res.to_ascii_lowercase();
    map.get(&res).or_else(|| {
        let mut keys: Vec<&String> = map.keys().collect();
        keys.sort_by_key(|k| k.trim_end_matches('k').parse::<u32>().unwrap_or(u32::MAX));
        keys.first().and_then(|k| map.get(*k))
    })
}

/// The `(relative path, url)` list of one `/files/{id}` answer.
pub fn polyhaven_files(id: &str, kind: &str, files: &Value, res: &str) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    let file_name = |url: &str| url.split('?').next().and_then(|u| u.rsplit('/').next()).and_then(safe_relative);
    let obj = |v: Option<&Value>| v.and_then(Value::as_object).cloned();
    match kind {
        "hdri" => {
            if let Some(f) = obj(files.get("hdri")).as_ref().and_then(|m| pick_res(m, res)) {
                if let Some(url) = f.pointer("/hdr/url").or_else(|| f.pointer("/exr/url")).and_then(Value::as_str) {
                    out.push((file_name(url).unwrap_or_else(|| format!("{id}.hdr").into()), url.to_string()));
                }
            }
        }
        "model" => {
            if let Some(g) = obj(files.get("gltf")).as_ref().and_then(|m| pick_res(m, res)).and_then(|f| f.get("gltf")) {
                if let Some(url) = g.get("url").and_then(Value::as_str) {
                    out.push((file_name(url).unwrap_or_else(|| format!("{id}.gltf").into()), url.to_string()));
                }
                for (rel, inc) in g.get("include").and_then(Value::as_object).into_iter().flatten() {
                    if let (Some(p), Some(url)) = (safe_relative(rel), inc.get("url").and_then(Value::as_str)) {
                        out.push((p, url.to_string()));
                    }
                }
            }
        }
        _ => {
            // Texture maps are top-level keys; skip the packaged formats.
            for (map, by_res) in files.as_object().into_iter().flatten() {
                if ["blend", "gltf", "mtlx", "usd", "fbx"].contains(&map.as_str()) {
                    continue;
                }
                let Some(f) = by_res.as_object().and_then(|m| pick_res(m, res)) else { continue };
                if let Some(url) = f.pointer("/jpg/url").or_else(|| f.pointer("/png/url")).or_else(|| f.pointer("/exr/url")).and_then(Value::as_str) {
                    if let Some(p) = file_name(url) {
                        out.push((p, url.to_string()));
                    }
                }
            }
        }
    }
    out
}

/// Formats offered per kind, in preference order.
fn ph_formats(kind: &str) -> &'static [&'static str] {
    match kind {
        "hdri" => &["hdr", "exr"],
        "model" => &["gltf", "fbx", "blend", "usd"],
        _ => &["jpg", "png", "exr"],
    }
}

fn res_num(k: &str) -> u32 {
    k.trim_end_matches(['k', 'K']).parse().unwrap_or(u32::MAX)
}

/// `(resolution, format)` pairs a `/files/{id}` answer offers.
fn ph_offers(kind: &str, files: &Value) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut add = |res: &str, fmt: &str| {
        let p = (res.to_string(), fmt.to_string());
        if !out.contains(&p) {
            out.push(p);
        }
    };
    let obj = |v: &Value| v.as_object().cloned().unwrap_or_default();
    match kind {
        "hdri" => {
            for (res, f) in obj(files.get("hdri").unwrap_or(&Value::Null)) {
                for fmt in ph_formats(kind).iter().filter(|x| f.get(**x).is_some()) {
                    add(&res, fmt);
                }
            }
        }
        "model" => {
            for fmt in ph_formats(kind) {
                for (res, f) in obj(files.get(*fmt).unwrap_or(&Value::Null)) {
                    if f.get(*fmt).is_some() {
                        add(&res, fmt);
                    }
                }
            }
        }
        _ => {
            for (map, by_res) in obj(files) {
                if ["blend", "gltf", "mtlx", "usd", "fbx"].contains(&map.as_str()) {
                    continue;
                }
                for (res, f) in obj(&by_res) {
                    for fmt in ph_formats(kind).iter().filter(|x| f.get(**x).is_some()) {
                        add(&res, fmt);
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| {
        let fi = |f: &str| ph_formats(kind).iter().position(|x| *x == f).unwrap_or(99);
        res_num(&a.0).cmp(&res_num(&b.0)).then(fi(&a.1).cmp(&fi(&b.1)))
    });
    out
}

/// `file_options` / `option_sets` / `default_file_options` from offered
/// `(resolution, file_type)` pairs; the default is 1K (else the smallest)
/// in the first format.
fn options_from_offers(offers: &[(String, String)], default_res: &str) -> Value {
    let mut res: Vec<&str> = Vec::new();
    let mut fmts: Vec<&str> = Vec::new();
    for (r, f) in offers {
        if !res.contains(&r.as_str()) {
            res.push(r);
        }
        if !fmts.contains(&f.as_str()) {
            fmts.push(f);
        }
    }
    let default = offers
        .iter()
        .find(|(r, _)| r.eq_ignore_ascii_case(default_res))
        .or(offers.first())
        .map(|(r, f)| json!({"resolution": r, "file_type": f}))
        .unwrap_or_else(|| json!({}));
    json!({
        "file_options": [
            {"group": "resolution", "label": "Resolution", "values": res.iter().map(|r| json!({"id": r, "label": r.to_uppercase()})).collect::<Vec<_>>()},
            {"group": "file_type", "label": "File type", "values": fmts.iter().map(|f| json!({"id": f, "label": f.to_uppercase()})).collect::<Vec<_>>()}
        ],
        "option_sets": offers.iter().map(|(r, f)| json!([r, f])).collect::<Vec<_>>(),
        "default_file_options": default,
    })
}

/// The Poliigon-shaped `files[]` (`name`, `path`, `url`, `bytes`,
/// `container`) of a Poly Haven asset for one resolution and format.
pub fn polyhaven_download_files(id: &str, kind: &str, files: &Value, res: &str, fmt: &str) -> Vec<Value> {
    let name_of = |url: &str| url.split('?').next().and_then(|u| u.rsplit('/').next()).unwrap_or(id).to_string();
    let entry = |f: &Value, path: Option<String>| -> Option<Value> {
        let url = f.get("url")?.as_str()?;
        let name = name_of(url);
        Some(json!({"name": name, "path": path.unwrap_or(name.clone()), "url": url, "bytes": f.get("size").and_then(Value::as_u64), "checksum": f.get("md5").and_then(Value::as_str).map(|m| format!("md5:{m}")), "container": null}))
    };
    let mut out = Vec::new();
    match kind {
        "hdri" => {
            if let Some(f) = files.pointer(&format!("/hdri/{res}/{fmt}")) {
                out.extend(entry(f, None));
            }
        }
        "model" => {
            if let Some(f) = files.pointer(&format!("/{fmt}/{res}/{fmt}")) {
                out.extend(entry(f, None));
                for (rel, inc) in f.get("include").and_then(Value::as_object).into_iter().flatten() {
                    if safe_relative(rel).is_some() {
                        out.extend(entry(inc, Some(rel.replace('\\', "/"))));
                    }
                }
            }
        }
        _ => {
            for (map, by_res) in files.as_object().into_iter().flatten() {
                if ["blend", "gltf", "mtlx", "usd", "fbx"].contains(&map.as_str()) {
                    continue;
                }
                if let Some(f) = by_res.get(res).and_then(|r| r.get(fmt)) {
                    out.extend(entry(f, None));
                }
            }
        }
    }
    out
}

fn ph_kind(info: &Value) -> &'static str {
    match info.get("type").and_then(Value::as_u64) {
        Some(0) => "hdri",
        Some(2) => "model",
        _ => "texture",
    }
}

/// Poly Haven client. The asset list (a few MB) is fetched once and kept.
pub struct PolyHavenOnline {
    base: String,
    thumb_dir: PathBuf,
    http: reqwest::blocking::Client,
    dl: reqwest::blocking::Client,
    all: Mutex<Option<Value>>,
}

impl PolyHavenOnline {
    pub fn new(cache_dir: &Path) -> Result<Self, OnlineError> {
        let base = std::env::var("OPENPOLY_POLYHAVEN_API").unwrap_or_else(|_| POLYHAVEN_API.to_string());
        Ok(Self { base: base.trim_end_matches('/').into(), thumb_dir: cache_dir.join("online_thumbs"), http: http(TIMEOUT)?, dl: http(DOWNLOAD_TIMEOUT)?, all: Mutex::new(None) })
    }

    fn all(&self) -> Result<Value, OnlineError> {
        let mut g = self.all.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(v) = g.as_ref() {
            return Ok(v.clone());
        }
        let v = get_json(&self.http, &format!("{}/assets?t=all", self.base))?;
        *g = Some(v.clone());
        Ok(v)
    }
}

impl OnlineLibrary for PolyHavenOnline {
    fn libraries(&self) -> Result<Value, OnlineError> {
        let all = self.all()?;
        let mut counts = [0u64; 3];
        for v in all.as_object().into_iter().flatten().map(|(_, v)| v) {
            if let Some(c) = v.get("type").and_then(Value::as_u64).and_then(|t| counts.get_mut(t as usize)) {
                *c += 1;
            }
        }
        let libs: Vec<(String, &str, u64)> = PH_TYPES.iter().zip(counts).map(|(t, n)| (t.0.to_string(), t.1, n)).collect();
        Ok(library_list(&libs))
    }

    fn search(&self, req: &OnlineSearchRequest) -> Result<Value, OnlineError> {
        Ok(polyhaven_search(&self.all()?, req))
    }

    fn asset_details(&self, asset_id: &str) -> Result<Value, OnlineError> {
        let id = safe_id(asset_id)?;
        let mut v = get_json(&self.http, &format!("{}/info/{}", self.base, enc(id)))?;
        let kind = ph_kind(&v);
        let files = get_json(&self.http, &format!("{}/files/{}", self.base, enc(id)))?;
        let opts = options_from_offers(&ph_offers(kind, &files), "1k");
        let lib = PH_TYPES.iter().find(|t| t.2 == kind).map(|t| t.0).unwrap_or("polyhaven-textures");
        if let Some(o) = v.as_object_mut() {
            let name = o.get("name").and_then(Value::as_str).unwrap_or(id).to_string();
            o.insert("asset_id".into(), json!(id));
            o.insert("folder_name".into(), json!(name));
            o.insert("library_id".into(), json!(lib));
            o.insert("asset_type".into(), json!(kind));
            o.insert("polydex_asset_type".into(), json!(kind));
            o.insert("asset_url".into(), json!(format!("https://polyhaven.com/a/{id}")));
            for k in ["file_options", "option_sets", "default_file_options"] {
                o.insert(k.into(), opts[k].clone());
            }
            o.insert("is_watermarked".into(), json!(false));
        }
        Ok(v)
    }

    /// Without `dest_dir`: the Poliigon-shaped `{"files": [...]}` for
    /// `file_options.resolution` / `file_type` (the download job fetches
    /// them). With `dest_dir`: writes the files there directly.
    fn download(&self, req: &OnlineDownloadRequest) -> Result<Value, OnlineError> {
        let id = safe_id(&req.asset_id)?;
        let info = get_json(&self.http, &format!("{}/info/{}", self.base, enc(id)))?;
        let kind = ph_kind(&info);
        let files = get_json(&self.http, &format!("{}/files/{}", self.base, enc(id)))?;
        if req.file_options.get("dest_dir").is_none() {
            let opt = |k: &str| req.file_options.get(k).and_then(Value::as_str).map(str::to_string);
            let offers = ph_offers(kind, &files);
            let res = opt("resolution").unwrap_or_else(|| "1k".into());
            let fmt = opt("file_type").or_else(|| offers.iter().find(|o| o.0 == res).map(|o| o.1.clone())).unwrap_or_else(|| ph_formats(kind)[0].into());
            let list = polyhaven_download_files(id, kind, &files, &res, &fmt);
            if list.is_empty() {
                return Err(OnlineError::Other(format!("Poly Haven offers no {res} {fmt} files for {id}")));
            }
            return Ok(json!({ "files": list }));
        }
        let (res, dest) = download_options(req, "1k")?;
        let list = polyhaven_files(id, kind, &files, &res);
        if list.is_empty() {
            return Err(OnlineError::Other(format!("Poly Haven offers no {res} files for {id}")));
        }
        let folder = dest.join(id);
        let mut written = Vec::new();
        for (rel, url) in list {
            let bytes = get_bytes(&self.dl, &url, None)?;
            let path = folder.join(rel);
            write_file(&path, &bytes)?;
            written.push(path.to_string_lossy().into_owned());
        }
        Ok(json!({ "path": folder.to_string_lossy(), "files": written }))
    }

    fn thumbnail(&self, url: &str) -> Result<PathBuf, OnlineError> {
        cached_thumbnail(&self.http, &self.thumb_dir, url)
    }

    fn is_enabled(&self) -> bool {
        true
    }
}

// ----------------------------------------------------------------- ambientCG

/// `(library_id, name, ambientCG type, polydex type)`.
const ACG_TYPES: [(&str, &str, &str, &str); 3] =
    [("ambientcg-material", "ambientCG Materials", "Material", "texture"), ("ambientcg-hdri", "ambientCG HDRIs", "HDRI", "hdri"), ("ambientcg-3dmodel", "ambientCG Models", "3DModel", "model")];

/// The `full_json` URL for a search request.
pub fn ambientcg_search_url(base: &str, req: &OnlineSearchRequest) -> String {
    let mut types: Vec<&str> = ACG_TYPES.iter().filter(|t| req.library_id.iter().any(|l| l == t.0)).map(|t| t.2).collect();
    for k in req.asset_type.iter().chain(&req.polydex_asset_type) {
        types.extend(ACG_TYPES.iter().filter(|t| t.3 == k).map(|t| t.2));
    }
    if types.is_empty() {
        types = ACG_TYPES.iter().map(|t| t.2).collect();
    }
    types.dedup();
    let mut url = format!(
        "{base}/full_json?type={}&sort=Popular&limit={}&offset={}&include=previewData",
        enc(&types.join(",")),
        req.limit.unwrap_or(DEFAULT_LIMIT),
        req.offset.unwrap_or(0)
    );
    if let Some(q) = req.text_query() {
        url.push_str("&q=");
        url.push_str(&enc(q));
    }
    url
}

/// `full_json` answer turned into the Poliigon page shape.
pub fn ambientcg_page(v: &Value) -> Value {
    let data: Vec<Value> = v
        .get("foundAssets")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|a| {
            let id = a.get("assetId")?.as_str()?;
            let dt = a.get("dataType").and_then(Value::as_str).unwrap_or_default();
            let (lib, kind) = ACG_TYPES.iter().find(|t| t.2.eq_ignore_ascii_case(dt)).map(|t| (t.0, t.3)).unwrap_or(("ambientcg", "texture"));
            let mut srcset: Vec<Value> = Vec::new();
            for (key, url) in a.get("previewImage").and_then(Value::as_object).into_iter().flatten() {
                let Some(url) = url.as_str() else { continue };
                let mut parts = key.split('-');
                let (Some(w), Some(fmt)) = (parts.next().and_then(|w| w.parse::<u64>().ok()), parts.next()) else { continue };
                // One format per width: PNG keeps transparency for models.
                if fmt == "PNG" {
                    srcset.push(json!({"url": url, "width": w}));
                }
            }
            Some(json!({
                "asset_id": id, "library_id": lib, "name": a.get("displayName").and_then(Value::as_str).unwrap_or(id),
                "asset_type": kind, "polydex_asset_type": kind, "is_free": true,
                "asset_url": a.get("shortLink").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("https://ambientcg.com/a/{id}")),
                "previews": [{"type": "image", "srcset": srcset}],
            }))
        })
        .collect();
    json!({ "data": data, "total": v.get("numberOfResults").and_then(Value::as_u64).unwrap_or(0) })
}

/// The download whose `attribute` best matches `res` (`1K-JPG` before
/// `1K-PNG`, then the first offered): `(url, fileName)`.
pub fn ambientcg_pick_download(asset: &Value, res: &str) -> Option<(String, String)> {
    let downloads: Vec<&Value> = asset
        .pointer("/downloadFolders/default/downloadFiletypeCategories")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .flat_map(|(_, c)| c.get("downloads").and_then(Value::as_array).into_iter().flatten())
        .collect();
    let attr = |d: &Value| d.get("attribute").and_then(Value::as_str).unwrap_or_default().to_ascii_uppercase();
    let res = res.to_ascii_uppercase();
    let chosen = [format!("{res}-JPG"), format!("{res}-PNG")]
        .iter()
        .find_map(|want| downloads.iter().find(|d| &attr(d) == want))
        .or_else(|| downloads.iter().find(|d| attr(d).starts_with(&res)))
        .or(downloads.first())?;
    let url = chosen.get("downloadLink").or_else(|| chosen.get("fullDownloadPath")).and_then(Value::as_str)?;
    let name = chosen.get("fileName").and_then(Value::as_str).unwrap_or("download.zip");
    Some((url.to_string(), name.to_string()))
}

fn acg_downloads(asset: &Value) -> Vec<&Value> {
    asset
        .pointer("/downloadFolders/default/downloadFiletypeCategories")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .flat_map(|(_, c)| c.get("downloads").and_then(Value::as_array).into_iter().flatten())
        .collect()
}

/// `(resolution, file_type)` pairs from the download attributes
/// (`1K-JPG` -> `("1K", "JPG")`; `4K-JPG-LDR`-style tails stay in the type).
pub fn ambientcg_offers(asset: &Value) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for d in acg_downloads(asset) {
        let Some(attr) = d.get("attribute").and_then(Value::as_str) else { continue };
        let (r, f) = attr.split_once('-').unwrap_or((attr, ""));
        let p = (r.to_string(), f.to_string());
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out.sort_by(|a, b| res_num(&a.0).cmp(&res_num(&b.0)).then(a.1.cmp(&b.1)));
    out
}

/// The Poliigon-shaped `files[]` entry of the download with `attribute`.
pub fn ambientcg_download_file(asset: &Value, attribute: &str) -> Option<Value> {
    let d = acg_downloads(asset).into_iter().find(|d| d.get("attribute").and_then(Value::as_str).is_some_and(|a| a.eq_ignore_ascii_case(attribute)))?;
    let url = d.get("downloadLink").or_else(|| d.get("fullDownloadPath")).and_then(Value::as_str)?;
    let name = d.get("fileName").and_then(Value::as_str).unwrap_or("download.zip");
    let zip = name.to_ascii_lowercase().ends_with(".zip");
    Some(json!({"name": name, "path": name, "url": url, "bytes": d.get("size").and_then(Value::as_u64), "container": if zip { json!("zip") } else { Value::Null }}))
}

/// Extracts a zip into `folder`, refusing entries that escape it.
pub fn extract_zip(bytes: &[u8], folder: &Path) -> Result<Vec<PathBuf>, OnlineError> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| OnlineError::Other(format!("bad zip: {e}")))?;
    let mut out = Vec::new();
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).map_err(|e| OnlineError::Other(e.to_string()))?;
        if f.is_dir() {
            continue;
        }
        let Some(rel) = safe_relative(&f.name().replace('\\', "/")) else { continue };
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).map_err(io)?;
        let path = folder.join(rel);
        write_file(&path, &buf)?;
        out.push(path);
    }
    Ok(out)
}

/// ambientCG client.
pub struct AmbientCgOnline {
    base: String,
    thumb_dir: PathBuf,
    http: reqwest::blocking::Client,
    dl: reqwest::blocking::Client,
}

impl AmbientCgOnline {
    pub fn new(cache_dir: &Path) -> Result<Self, OnlineError> {
        let base = std::env::var("OPENPOLY_AMBIENTCG_API").unwrap_or_else(|_| AMBIENTCG_API.to_string());
        Ok(Self { base: base.trim_end_matches('/').into(), thumb_dir: cache_dir.join("online_thumbs"), http: http(TIMEOUT)?, dl: http(DOWNLOAD_TIMEOUT)? })
    }

    fn asset(&self, id: &str) -> Result<Value, OnlineError> {
        let v = get_json(&self.http, &format!("{}/full_json?id={}&include=downloadData,previewData,tagData", self.base, enc(id)))?;
        v.get("foundAssets")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .cloned()
            .ok_or_else(|| OnlineError::Api { status: 404, code: "not_found".into(), message: format!("ambientCG has no asset {id}") })
    }
}

impl OnlineLibrary for AmbientCgOnline {
    fn libraries(&self) -> Result<Value, OnlineError> {
        let mut libs = Vec::new();
        for (id, name, t, _) in ACG_TYPES {
            let n = get_json(&self.http, &format!("{}/full_json?type={t}&limit=1", self.base))
                .ok()
                .and_then(|v| v.get("numberOfResults").and_then(Value::as_u64))
                .unwrap_or(0);
            libs.push((id.to_string(), name, n));
        }
        Ok(library_list(&libs))
    }

    fn search(&self, req: &OnlineSearchRequest) -> Result<Value, OnlineError> {
        Ok(ambientcg_page(&get_json(&self.http, &ambientcg_search_url(&self.base, req))?))
    }

    fn asset_details(&self, asset_id: &str) -> Result<Value, OnlineError> {
        let id = safe_id(asset_id)?;
        let mut v = self.asset(id)?;
        let opts = options_from_offers(&ambientcg_offers(&v), "1K");
        let dt = v.get("dataType").and_then(Value::as_str).unwrap_or_default().to_string();
        let (lib, kind) = ACG_TYPES.iter().find(|t| t.2.eq_ignore_ascii_case(&dt)).map(|t| (t.0, t.3)).unwrap_or(("ambientcg-material", "texture"));
        if let Some(o) = v.as_object_mut() {
            let name = o.get("displayName").and_then(Value::as_str).unwrap_or(id).to_string();
            o.insert("asset_id".into(), json!(id));
            o.insert("name".into(), json!(name));
            o.insert("folder_name".into(), json!(name));
            o.insert("library_id".into(), json!(lib));
            o.insert("asset_type".into(), json!(kind));
            o.insert("polydex_asset_type".into(), json!(kind));
            for k in ["file_options", "option_sets", "default_file_options"] {
                o.insert(k.into(), opts[k].clone());
            }
            o.insert("is_watermarked".into(), json!(false));
        }
        Ok(v)
    }

    /// Without `dest_dir`: `{"files": [<the zip>]}` for
    /// `resolution`-`file_type` (e.g. `1K`-`JPG`). With `dest_dir`: writes
    /// and extracts it there directly.
    fn download(&self, req: &OnlineDownloadRequest) -> Result<Value, OnlineError> {
        let id = safe_id(&req.asset_id)?;
        if req.file_options.get("dest_dir").is_none() {
            let asset = self.asset(id)?;
            let opt = |k: &str| req.file_options.get(k).and_then(Value::as_str).map(str::to_string);
            let res = opt("resolution").unwrap_or_else(|| "1K".into());
            let attr = match opt("file_type").filter(|f| !f.is_empty()) {
                Some(f) => format!("{res}-{f}"),
                None => res,
            };
            let file = ambientcg_download_file(&asset, &attr).ok_or_else(|| OnlineError::Other(format!("ambientCG offers no {attr} download for {id}")))?;
            return Ok(json!({ "files": [file] }));
        }
        let (res, dest) = download_options(req, "1K")?;
        let asset = self.asset(id)?;
        let (url, name) = ambientcg_pick_download(&asset, &res).ok_or_else(|| OnlineError::Other(format!("ambientCG offers no download for {id}")))?;
        let bytes = get_bytes(&self.dl, &url, None)?;
        let folder = dest.join(id);
        let files = if name.to_ascii_lowercase().ends_with(".zip") {
            extract_zip(&bytes, &folder)?
        } else {
            let p = folder.join(safe_relative(&name).unwrap_or_else(|| "download".into()));
            write_file(&p, &bytes)?;
            vec![p]
        };
        Ok(json!({ "path": folder.to_string_lossy(), "files": files.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>() }))
    }

    fn thumbnail(&self, url: &str) -> Result<PathBuf, OnlineError> {
        cached_thumbnail(&self.http, &self.thumb_dir, url)
    }

    fn is_enabled(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openpoly_online::OnlinePage;

    fn ph_assets() -> Value {
        json!({
            "abandoned_parking": {"name": "Abandoned Parking", "type": 0, "categories": ["outdoor", "urban"], "tags": ["concrete"], "download_count": 500},
            "brick_wall_02": {"name": "Brick Wall 02", "type": 1, "categories": ["brick"], "tags": ["red", "wall"], "download_count": 900},
            "wooden_chair": {"name": "Wooden Chair", "type": 2, "categories": ["furniture"], "tags": ["wood"], "download_count": 100}
        })
    }

    #[test]
    fn polyhaven_search_filters_pages_and_parses() {
        let all = ph_assets();
        let v = polyhaven_search(&all, &OnlineSearchRequest::default());
        let page = OnlinePage::from_json(&v, 300);
        assert_eq!(page.total, 3);
        assert_eq!(page.assets[0].asset_id, "brick_wall_02");
        assert_eq!(page.assets[0].thumbnail_url.as_deref(), Some("https://cdn.polyhaven.com/asset_img/thumbs/brick_wall_02.png?width=512&height=512"));
        assert_eq!(page.assets[0].asset_url.as_deref(), Some("https://polyhaven.com/a/brick_wall_02"));
        assert!(page.assets[0].is_free);

        let q = OnlineSearchRequest { query: Some("wood".into()), ..Default::default() };
        let p = OnlinePage::from_json(&polyhaven_search(&all, &q), 256);
        assert_eq!(p.assets.iter().map(|a| a.asset_id.as_str()).collect::<Vec<_>>(), ["wooden_chair"]);

        let lib = OnlineSearchRequest { library_id: vec!["polyhaven-hdris".into()], ..Default::default() };
        let p = OnlinePage::from_json(&polyhaven_search(&all, &lib), 256);
        assert_eq!(p.assets.len(), 1);
        assert_eq!(p.assets[0].polydex_asset_type, "hdri");

        let paged = OnlineSearchRequest { offset: Some(1), limit: Some(1), ..Default::default() };
        let p = OnlinePage::from_json(&polyhaven_search(&all, &paged), 256);
        assert_eq!((p.total, p.assets[0].asset_id.as_str()), (3, "abandoned_parking"));
    }

    #[test]
    fn polyhaven_files_per_kind() {
        let hdri = json!({"hdri": {"2k": {"hdr": {"url": "https://dl.polyhaven.org/file/ph-assets/HDRIs/hdr/2k/x_2k.hdr"}},
                                   "1k": {"hdr": {"url": "https://dl.polyhaven.org/file/ph-assets/HDRIs/hdr/1k/x_1k.hdr"}}}});
        let f = polyhaven_files("x", "hdri", &hdri, "1k");
        assert_eq!(f, vec![(PathBuf::from("x_1k.hdr"), "https://dl.polyhaven.org/file/ph-assets/HDRIs/hdr/1k/x_1k.hdr".to_string())]);
        // Missing resolution falls back to the smallest.
        assert!(polyhaven_files("x", "hdri", &hdri, "8k")[0].1.ends_with("x_1k.hdr"));

        let tex = json!({
            "Diffuse": {"1k": {"jpg": {"url": "https://dl/x_diff_1k.jpg"}, "png": {"url": "https://dl/x_diff_1k.png"}}},
            "nor_gl": {"1k": {"jpg": {"url": "https://dl/x_nor_gl_1k.jpg"}}},
            "blend": {"1k": {"blend": {"url": "https://dl/x.blend"}}},
            "gltf": {"1k": {"gltf": {"url": "https://dl/x.gltf"}}}
        });
        let mut names: Vec<_> = polyhaven_files("x", "texture", &tex, "1k").into_iter().map(|e| e.0).collect();
        names.sort();
        assert_eq!(names, [PathBuf::from("x_diff_1k.jpg"), PathBuf::from("x_nor_gl_1k.jpg")]);

        let model = json!({"gltf": {"1k": {"gltf": {"url": "https://dl/chair_1k.gltf", "include": {
            "textures/chair_diff_1k.jpg": {"url": "https://dl/t/chair_diff_1k.jpg"},
            "../evil.jpg": {"url": "https://dl/evil.jpg"}}}}}});
        let f = polyhaven_files("chair", "model", &model, "1k");
        assert_eq!(f.len(), 2);
        assert_eq!(f[0].0, PathBuf::from("chair_1k.gltf"));
        assert_eq!(f[1].0, Path::new("textures").join("chair_diff_1k.jpg"));
    }

    fn acg_page() -> Value {
        json!({"numberOfResults": 298, "foundAssets": [{
            "assetId": "Wood099", "dataType": "Material", "displayName": "Wood 099", "shortLink": "https://ambientcg.com/a/Wood099",
            "previewImage": {
                "64-PNG": "https://acg-media.struffelproductions.com/file/ambientCG-Web/media/thumbnail/64-PNG/Wood099.png",
                "256-PNG": "https://acg-media.struffelproductions.com/file/ambientCG-Web/media/thumbnail/256-PNG/Wood099.png",
                "512-PNG": "https://acg-media.struffelproductions.com/file/ambientCG-Web/media/thumbnail/512-PNG/Wood099.png",
                "256-JPG-242424": "https://acg-media.struffelproductions.com/file/ambientCG-Web/media/thumbnail/256-JPG-242424/Wood099.jpg"
            },
            "downloadFolders": {"default": {"title": "default", "downloadFiletypeCategories": {"zip": {"title": "zip", "downloads": [
                {"downloadLink": "https://ambientcg.com/get?file=Wood099_1K-PNG.zip", "fileName": "Wood099_1K-PNG.zip", "attribute": "1K-PNG"},
                {"downloadLink": "https://ambientcg.com/get?file=Wood099_1K-JPG.zip", "fileName": "Wood099_1K-JPG.zip", "attribute": "1K-JPG"},
                {"downloadLink": "https://ambientcg.com/get?file=Wood099_2K-JPG.zip", "fileName": "Wood099_2K-JPG.zip", "attribute": "2K-JPG"}]}}}}
        }, {"assetId": "Studio001", "dataType": "HDRI", "displayName": "Studio 001"}]})
    }

    #[test]
    fn ambientcg_page_and_url() {
        let p = OnlinePage::from_json(&ambientcg_page(&acg_page()), 200);
        assert_eq!(p.total, 298);
        assert_eq!(p.assets[0].library_id, "ambientcg-material");
        assert_eq!(p.assets[0].name, "Wood 099");
        assert!(p.assets[0].thumbnail_url.as_deref().unwrap().contains("/256-PNG/"));
        assert_eq!(p.assets[1].polydex_asset_type, "hdri");
        assert_eq!(p.assets[1].asset_url.as_deref(), Some("https://ambientcg.com/a/Studio001"));

        let req = OnlineSearchRequest { query: Some(" red wood ".into()), library_id: vec!["ambientcg-hdri".into()], offset: Some(60), limit: Some(30), ..Default::default() };
        assert_eq!(ambientcg_search_url("https://x/api/v2", &req), "https://x/api/v2/full_json?type=HDRI&sort=Popular&limit=30&offset=60&include=previewData&q=red%20wood");
        assert!(ambientcg_search_url("https://x", &OnlineSearchRequest::default()).contains("type=Material%2CHDRI%2C3DModel"));
    }

    #[test]
    fn ambientcg_download_choice() {
        let a = &acg_page()["foundAssets"][0];
        assert_eq!(ambientcg_pick_download(a, "1k").unwrap().1, "Wood099_1K-JPG.zip");
        assert_eq!(ambientcg_pick_download(a, "2K").unwrap().1, "Wood099_2K-JPG.zip");
        assert_eq!(ambientcg_pick_download(a, "8K").unwrap().1, "Wood099_1K-PNG.zip");
        assert!(ambientcg_pick_download(&acg_page()["foundAssets"][1], "1K").is_none());
    }

    #[test]
    fn zip_extraction_stays_inside() {
        use std::io::Write;
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut buf);
            let o = zip::write::SimpleFileOptions::default();
            w.start_file("Wood099_1K-JPG_Color.jpg", o).unwrap();
            w.write_all(b"jpg").unwrap();
            w.start_file("../escape.txt", o).unwrap();
            w.write_all(b"no").unwrap();
            w.finish().unwrap();
        }
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Wood099");
        let files = extract_zip(buf.get_ref(), &folder).unwrap();
        assert_eq!(files, vec![folder.join("Wood099_1K-JPG_Color.jpg")]);
        assert!(!dir.path().join("escape.txt").exists());
    }

    #[test]
    fn download_needs_dest_and_valid_id() {
        let req = OnlineDownloadRequest { asset_id: "x".into(), file_options: json!({}) };
        assert!(download_options(&req, "1k").is_err());
        assert!(safe_id("../x").is_err());
        assert_eq!(safe_relative("a/./b.jpg"), Some(Path::new("a").join("b.jpg")));
        assert_eq!(safe_relative("/abs"), None);
    }

    #[test]
    fn polyhaven_ranking_prefers_name_then_tags() {
        let all = json!({
            "red_brick_02": {"name": "Red Brick 02", "type": 1, "categories": ["brick"], "tags": ["wall"], "download_count": 10},
            "old_wall": {"name": "Old Wall", "type": 1, "categories": ["plaster"], "tags": ["bricks", "red"], "download_count": 900},
            "brickyard": {"name": "Brickyard", "type": 0, "categories": ["outdoor"], "tags": [], "download_count": 5000},
            "grass": {"name": "Grass", "type": 1, "categories": ["nature"], "tags": [], "download_count": 99999}
        });
        let q = OnlineSearchRequest { query: Some("Bricks".into()), ..Default::default() };
        let ids: Vec<String> = OnlinePage::from_json(&polyhaven_search(&all, &q), 256).assets.into_iter().map(|a| a.asset_id).collect();
        assert_eq!(ids, ["red_brick_02", "old_wall", "brickyard"]);
        let q = OnlineSearchRequest { query: Some("red wall".into()), ..Default::default() };
        let ids: Vec<String> = OnlinePage::from_json(&polyhaven_search(&all, &q), 256).assets.into_iter().map(|a| a.asset_id).collect();
        assert_eq!(ids, ["old_wall", "red_brick_02"]);
        let q = OnlineSearchRequest { category: vec!["Nature".into()], ..Default::default() };
        assert_eq!(polyhaven_search(&all, &q)["total"], 1);
    }

    #[test]
    fn polyhaven_options_and_job_files() {
        let tex = json!({
            "Diffuse": {"1k": {"jpg": {"url": "https://dl/x_diff_1k.jpg", "size": 10}, "png": {"url": "https://dl/x_diff_1k.png", "size": 20}},
                        "2k": {"jpg": {"url": "https://dl/x_diff_2k.jpg", "size": 30}}},
            "nor_gl": {"1k": {"jpg": {"url": "https://dl/x_nor_gl_1k.jpg", "size": 5}}},
            "gltf": {"1k": {"gltf": {"url": "https://dl/x.gltf"}}}
        });
        let offers = ph_offers("texture", &tex);
        assert_eq!(offers, [("1k".into(), "jpg".into()), ("1k".into(), "png".into()), ("2k".into(), "jpg".into())]);
        let o = options_from_offers(&offers, "1k");
        assert_eq!(o["default_file_options"], json!({"resolution": "1k", "file_type": "jpg"}));
        assert_eq!(o["file_options"][0]["values"][1], json!({"id": "2k", "label": "2K"}));
        let m = openpoly_online::FileOptionsModel::from_detail(&o);
        assert_eq!(m.sets.len(), 3);
        let f = polyhaven_download_files("x", "texture", &tex, "1k", "jpg");
        assert_eq!(f.len(), 2);
        assert!(f.iter().any(|e| e["name"] == "x_diff_1k.jpg" && e["bytes"] == 10));

        let model = json!({"fbx": {"2k": {"fbx": {"url": "https://dl/chair_2k.fbx", "size": 7, "include": {"textures/c.jpg": {"url": "https://dl/c.jpg", "size": 3}}}}},
                           "gltf": {"1k": {"gltf": {"url": "https://dl/chair_1k.gltf"}}}});
        assert_eq!(ph_offers("model", &model), [("1k".into(), "gltf".into()), ("2k".into(), "fbx".into())]);
        let f = polyhaven_download_files("chair", "model", &model, "2k", "fbx");
        assert_eq!(f[1]["path"], "textures/c.jpg");
        let hdri = json!({"hdri": {"1k": {"hdr": {"url": "https://dl/s_1k.hdr", "size": 1}, "exr": {"url": "https://dl/s_1k.exr", "size": 2}}}});
        assert_eq!(polyhaven_download_files("s", "hdri", &hdri, "1k", "exr")[0]["name"], "s_1k.exr");
    }

    #[test]
    fn ambientcg_options_and_job_file() {
        let a = &acg_page()["foundAssets"][0];
        assert_eq!(ambientcg_offers(a), [("1K".into(), "JPG".into()), ("1K".into(), "PNG".into()), ("2K".into(), "JPG".into())]);
        let f = ambientcg_download_file(a, "2k-jpg").unwrap();
        assert_eq!(f["name"], "Wood099_2K-JPG.zip");
        assert_eq!(f["container"], "zip");
        assert!(ambientcg_download_file(a, "8K-JPG").is_none());
    }

    /// Live: `cargo test -p openpoly-online-public -- --ignored`.
    #[test]
    #[ignore]
    fn live_browse_and_download() {
        let cache = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        let sources: [(Box<dyn OnlineLibrary>, &str); 2] =
            [(Box::new(PolyHavenOnline::new(cache.path()).unwrap()), "polyhaven-textures"), (Box::new(AmbientCgOnline::new(cache.path()).unwrap()), "ambientcg-material")];
        for (src, lib) in sources {
            assert!(src.libraries().unwrap()["data"].as_array().unwrap().len() == 3);
            let req = OnlineSearchRequest { query: Some("wood".into()), library_id: vec![lib.into()], limit: Some(5), ..Default::default() };
            let page = OnlinePage::from_json(&src.search(&req).unwrap(), 256);
            assert!(!page.assets.is_empty(), "{lib}: no results");
            let a = &page.assets[0];
            assert!(src.thumbnail(a.thumbnail_url.as_deref().unwrap()).unwrap().is_file());
            let r = src.download(&OnlineDownloadRequest { asset_id: a.asset_id.clone(), file_options: json!({"resolution": "1k", "dest_dir": dest.path()}) }).unwrap();
            assert!(!r["files"].as_array().unwrap().is_empty(), "{lib}: nothing downloaded");
        }
    }
}
