//! OpenPoly MCP server (Model Context Protocol, JSON-RPC 2.0).
//!
//! The original Polydex only advertises "Polydex MCP" as a "SOON" Pro item;
//! there is no implementation to port (see docs/mcp.md). This crate reads the
//! library the way the app does (`openpoly-index` database, `openpoly-search`
//! name index), sends assets to DCCs through the running app's local HTTP API
//! (`/dcc_clients/send`, port from `runtime.json`) and runs generation through
//! the [`Generator`] trait.

pub mod generators;
pub mod http;

use openpoly_core::{AppPaths, Asset, AssetType};
use openpoly_index::DatabaseApi;
use openpoly_search::NameIndex;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

pub const PROTOCOL_VERSION: &str = "2025-06-18";

/// Generation backend (texture or model). The integration step adapts
/// `openpoly-gen-texture` / `openpoly-gen-model` to this.
pub trait Generator: Send + Sync {
    /// Runs one generation and returns a JSON summary (output paths, job id...).
    fn generate(&self, args: &Value) -> Result<Value, String>;
}

pub struct Server {
    paths: AppPaths,
    db: Mutex<Option<Arc<DatabaseApi>>>,
    texture: Option<Box<dyn Generator>>,
    model: Option<Box<dyn Generator>>,
}

type ToolResult = Result<Value, String>;

impl Server {
    pub fn new(paths: AppPaths) -> Self {
        Self { paths, db: Mutex::new(None), texture: None, model: None }
    }
    pub fn with_texture_generator(mut self, g: Box<dyn Generator>) -> Self {
        self.texture = Some(g);
        self
    }
    pub fn with_model_generator(mut self, g: Box<dyn Generator>) -> Self {
        self.model = Some(g);
        self
    }

    fn db(&self) -> Result<Arc<DatabaseApi>, String> {
        let mut g = self.db.lock().unwrap();
        if g.is_none() {
            let p = self.paths.library_db();
            if !p.exists() {
                return Err(format!("no library database at {}; open OpenPoly and add a library first", p.display()));
            }
            *g = Some(Arc::new(DatabaseApi::open(&p).map_err(|e| e.to_string())?));
        }
        Ok(g.clone().unwrap())
    }

    /// Handles one JSON-RPC line; `None` for notifications.
    pub fn handle_line(&self, line: &str) -> Option<String> {
        let line = line.trim();
        if line.is_empty() {
            return None;
        }
        let req: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => return Some(err_resp(Value::Null, -32700, &format!("parse error: {e}")).to_string()),
        };
        self.handle(&req).map(|v| v.to_string())
    }

    pub fn handle(&self, req: &Value) -> Option<Value> {
        let id = req.get("id").cloned();
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or(json!({}));
        let id = id?; // notifications (initialized, cancelled...) get no reply
        Some(match method {
            "initialize" => ok_resp(
                id,
                json!({
                    "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL_VERSION),
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {"name": "openpoly", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": "Search and inspect the local OpenPoly asset library, fetch thumbnails, send assets to Blender/Cinema 4D/3ds Max, and generate PBR textures or 3D models."
                }),
            ),
            "ping" => ok_resp(id, json!({})),
            "tools/list" => ok_resp(id, json!({"tools": tool_defs()})),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                match self.call(name, &args) {
                    None => err_resp(id, -32602, &format!("unknown tool: {name}")),
                    Some(Ok(content)) => ok_resp(id, json!({"content": content, "isError": false})),
                    Some(Err(msg)) => ok_resp(id, json!({"content": [{"type": "text", "text": msg}], "isError": true})),
                }
            }
            _ => err_resp(id, -32601, &format!("method not found: {method}")),
        })
    }

    /// Returns MCP `content` items.
    fn call(&self, name: &str, args: &Value) -> Option<ToolResult> {
        let text = |r: ToolResult| r.map(|v| json!([{"type": "text", "text": serde_json::to_string_pretty(&v).unwrap()}]));
        Some(match name {
            "search_assets" => text(self.search(args)),
            "get_asset" => text(self.get_asset(args)),
            "list_libraries" => text(self.list_libraries()),
            "get_thumbnail" => self.thumbnail(args),
            "send_to_dcc" => text(self.send_to_dcc(args)),
            "generate_texture" => text(run_gen(self.texture.as_deref(), "texture", args)),
            "generate_model" => text(run_gen(self.model.as_deref(), "model", args)),
            _ => return None,
        })
    }

    fn search(&self, args: &Value) -> ToolResult {
        let db = self.db()?;
        let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(25).clamp(1, 200) as usize;
        let query = args.get("query").and_then(Value::as_str).unwrap_or("").trim().to_string();
        let types: Vec<AssetType> = str_list(args, "types").iter().filter_map(|s| AssetType::parse_filter(s)).collect();
        let exts: Vec<String> = str_list(args, "extensions").iter().map(|s| s.trim_start_matches('.').to_ascii_lowercase()).collect();
        let folder = args.get("folder").and_then(Value::as_str).map(openpoly_index::clean_path);
        let keep = |a: &Asset| {
            (types.is_empty() || types.contains(&a.asset_type))
                && (exts.is_empty() || a.metadata.extensions.iter().any(|e| exts.contains(&e.to_ascii_lowercase())))
                && folder.as_ref().is_none_or(|f| openpoly_index::clean_path(&a.directory_path).to_lowercase().starts_with(&f.to_lowercase()))
                && !a.hide_toplevel_auto
                && !a.hide_toplevel_user
        };
        let (assets, scores): (Vec<Asset>, Vec<Option<f64>>) = if query.is_empty() {
            let q = openpoly_index::AssetQuery { types: types.clone(), per_page: 500, ..Default::default() };
            let page = db.query_assets(&q).map_err(|e| e.to_string())?;
            page.assets.into_iter().filter(|a| keep(a)).take(limit).map(|a| (a, None)).unzip()
        } else {
            let index = NameIndex::with_folders(db.all_names().map_err(|e| e.to_string())?);
            let hits = index.name_scores(&query, None, 2000);
            let ids: Vec<i64> = hits.iter().map(|h| h.id).collect();
            let mut by_id: std::collections::HashMap<i64, Asset> =
                db.assets_by_ids(&ids).map_err(|e| e.to_string())?.into_iter().map(|a| (a.id, a)).collect();
            hits.iter()
                .filter_map(|h| by_id.remove(&h.id).map(|a| (a, Some(h.score))))
                .filter(|(a, _)| keep(a))
                .take(limit)
                .unzip()
        };
        let results: Vec<Value> = assets.iter().zip(scores).map(|(a, s)| {
            let mut v = asset_summary(a);
            if let Some(s) = s {
                v["score"] = json!(s);
            }
            v
        }).collect();
        Ok(json!({"query": query, "count": results.len(), "assets": results}))
    }

    fn get_asset(&self, args: &Value) -> ToolResult {
        let db = self.db()?;
        let id = asset_id(args)?;
        let a = db.asset(id).map_err(|e| e.to_string())?.ok_or(format!("asset {id} not found"))?;
        let files = db.files_for_asset(&a).map_err(|e| e.to_string())?;
        let mut v = asset_summary(&a);
        v["metadata"] = serde_json::to_value(&a.metadata).unwrap();
        v["files"] = files.iter().map(|f| json!({
            "path": f.path().to_string_lossy(),
            "extension": f.extension.name(),
            "file_type": f.file_type.name(),
            "map": f.sub_type.name(),
            "resolution": f.resolution,
            "bytes": f.byte_size,
        })).collect();
        Ok(v)
    }

    fn list_libraries(&self) -> ToolResult {
        let db = self.db()?;
        let dirs = db.toplevel_directories().map_err(|e| e.to_string())?;
        let paths: Vec<String> = dirs.iter().map(|d| d.absolute_path.clone()).collect();
        let counts = db.count_by_prefix(&paths, false).unwrap_or_default();
        Ok(json!({"libraries": dirs.iter().map(|d| json!({
            "id": d.id, "name": d.display_name, "path": d.absolute_path,
            "assets": counts.get(&d.absolute_path).copied().unwrap_or(0),
        })).collect::<Vec<_>>()}))
    }

    fn thumbnail(&self, args: &Value) -> ToolResult {
        let db = self.db()?;
        let id = asset_id(args)?;
        let a = db.asset(id).map_err(|e| e.to_string())?.ok_or(format!("asset {id} not found"))?;
        let path = [&a.thumbnail_path_override, &a.thumbnail_path].into_iter().find(|p| !p.is_empty() && Path::new(p).is_file());
        let Some(path) = path else {
            return Ok(json!([{"type": "text", "text": format!("asset {id} ({}) has no preview image", a.name)}]));
        };
        let ext = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let mime = match ext.as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "webp" => "image/webp",
            "gif" => "image/gif",
            _ => return Ok(json!([{"type": "text", "text": format!("preview of asset {id} is {path} ({ext}; not an MCP image type)")}])),
        };
        let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
        const MAX: usize = 8 << 20;
        if bytes.len() > MAX {
            return Err(format!("preview {path} is larger than 8 MB"));
        }
        Ok(json!([
            {"type": "image", "data": base64(&bytes), "mimeType": mime},
            {"type": "text", "text": format!("{} ({path})", a.name)}
        ]))
    }

    fn send_to_dcc(&self, args: &Value) -> ToolResult {
        let id = asset_id(args)?;
        let dcc = args.get("dcc").and_then(Value::as_str).unwrap_or("blender");
        let kind = openpoly_dcc::DccKind::parse(dcc).ok_or(format!("unknown DCC {dcc}; use blender, cinema4d or 3dsmax"))?;
        let rt: Value = std::fs::read_to_string(self.paths.runtime_json())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .ok_or("OpenPoly is not running (no runtime.json); start the app to send assets")?;
        let port = rt.get("http_port").and_then(Value::as_u64).ok_or("runtime.json has no http_port")? as u16;
        let body = json!({"asset_id": id, "dcc": kind.key()});
        let resp = http_post(port, "/dcc_clients/send", &body)?;
        if resp.get("status").and_then(Value::as_str) == Some("success") {
            Ok(json!({"asset_id": id, "dcc": kind.label(), "result": resp.get("results")}))
        } else {
            Err(format!("app refused: {}", resp.get("message").and_then(Value::as_str).unwrap_or("unknown error")))
        }
    }
}

fn run_gen(g: Option<&dyn Generator>, what: &str, args: &Value) -> ToolResult {
    if args.get("prompt").and_then(Value::as_str).is_none_or(|p| p.trim().is_empty()) {
        return Err("prompt is required".into());
    }
    g.ok_or(format!("{what} generation is not configured in this build"))?.generate(args)
}

fn asset_summary(a: &Asset) -> Value {
    json!({
        "id": a.id,
        "name": a.name,
        "type": a.asset_type.name(),
        "folder": a.directory_path,
        "provider": a.provider_source,
        "extensions": a.metadata.extensions,
        "resolution": a.metadata.resolution,
        "has_thumbnail": !(a.thumbnail_path.is_empty() && a.thumbnail_path_override.is_empty()),
    })
}

fn asset_id(args: &Value) -> Result<i64, String> {
    args.get("asset_id").and_then(Value::as_i64).ok_or_else(|| "asset_id (integer) is required".into())
}

fn str_list(args: &Value, key: &str) -> Vec<String> {
    match args.get(key) {
        Some(Value::String(s)) => s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect(),
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        _ => Vec::new(),
    }
}

fn ok_resp(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}
pub(crate) fn err_resp(id: Value, code: i64, msg: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": msg}})
}

fn http_post(port: u16, path: &str, body: &Value) -> Result<Value, String> {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).map_err(|e| format!("cannot reach OpenPoly on port {port}: {e}"))?;
    s.set_read_timeout(Some(std::time::Duration::from_secs(15))).ok();
    let b = body.to_string();
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
        b.len()
    );
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&buf);
    let body = text.split_once("\r\n\r\n").map(|x| x.1).unwrap_or("");
    serde_json::from_str(body).map_err(|e| format!("bad response from app: {e}"))
}

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

fn tool_defs() -> Value {
    let id_prop = json!({"asset_id": {"type": "integer", "description": "Asset id from search_assets"}});
    let gen_props = |extra: Value| {
        let mut p = json!({
            "prompt": {"type": "string", "description": "What to generate"},
            "name": {"type": "string", "description": "Asset name (optional)"},
            "output_dir": {"type": "string", "description": "Library folder to save into (optional)"}
        });
        p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        json!({"type": "object", "properties": p, "required": ["prompt"]})
    };
    json!([
        {"name": "search_assets", "title": "Search assets",
         "description": "Search the local asset library by name/keywords. Filters: asset types (model, material, image, hdri, project, file), file extensions, folder. An empty query lists assets.",
         "inputSchema": {"type": "object", "properties": {
            "query": {"type": "string"},
            "types": {"type": "array", "items": {"type": "string"}},
            "extensions": {"type": "array", "items": {"type": "string"}},
            "folder": {"type": "string", "description": "Absolute folder to search under"},
            "limit": {"type": "integer", "minimum": 1, "maximum": 200, "default": 25}}},
         "annotations": {"readOnlyHint": true}},
        {"name": "get_asset", "title": "Asset details",
         "description": "Details of one asset: type, folder, metadata and every file with its PBR map type and resolution.",
         "inputSchema": {"type": "object", "properties": id_prop, "required": ["asset_id"]},
         "annotations": {"readOnlyHint": true}},
        {"name": "list_libraries", "title": "List libraries",
         "description": "The library folders indexed by OpenPoly with asset counts.",
         "inputSchema": {"type": "object", "properties": {}},
         "annotations": {"readOnlyHint": true}},
        {"name": "get_thumbnail", "title": "Asset thumbnail",
         "description": "The asset's preview image (PNG/JPEG/WebP) as MCP image content.",
         "inputSchema": {"type": "object", "properties": id_prop, "required": ["asset_id"]},
         "annotations": {"readOnlyHint": true}},
        {"name": "send_to_dcc", "title": "Send to DCC",
         "description": "Import the asset into a connected Blender, Cinema 4D or 3ds Max session through the running OpenPoly app (queued in the importer tray when no plugin is connected).",
         "inputSchema": {"type": "object", "properties": {
            "asset_id": {"type": "integer"},
            "dcc": {"type": "string", "enum": ["blender", "cinema4d", "3dsmax"], "default": "blender"}}, "required": ["asset_id"]}},
        {"name": "generate_texture", "title": "Generate PBR texture",
         "description": "Generate a tileable PBR material (color, normal, roughness... maps) from a prompt and save it into the library.",
         "inputSchema": gen_props(json!({"resolution": {"type": "integer", "enum": [512, 1024, 2048], "default": 1024}, "seed": {"type": "integer"}}))},
        {"name": "generate_model", "title": "Generate 3D model",
         "description": "Generate a 3D model (GLB) from a prompt and save it into the library.",
         "inputSchema": gen_props(json!({"image_path": {"type": "string", "description": "Optional reference image"}, "seed": {"type": "integer"}}))}
    ])
}
