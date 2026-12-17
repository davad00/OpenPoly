//! ONNX SigLIP 2 semantic search (`siglip2-b16-384`). The model files and `onnxruntime.dll` are not bundled: the
//! user points OpenPoly at their own copies (see README "Semantic
//! search"). Without them the provider reports `Unavailable` and search
//! stays name-only.
pub mod download;
mod tokenizer;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};

use ort::session::Session;
use ort::tensor::TensorElementType;
use ort::value::Tensor;
use openpoly_search::{SemanticError, SemanticProvider, SemanticStatus};
use rusqlite::Connection;

pub use tokenizer::Tokenizer;

pub const MODEL_ID: &str = "siglip2-b16-384";
pub const MODEL_DIR_ENV: &str = "OPENPOLY_SEMANTIC_MODEL_DIR";
/// Same variable the `ort` crate uses.
pub const ORT_DYLIB_ENV: &str = "ORT_DYLIB_PATH";
/// SigLIP 2 defaults (standard Hugging Face preprocessing).
pub const IMAGE_SIZE: u32 = 384;
pub const TEXT_LEN: usize = 64;

/// Where the model is looked up: `$OPENPOLY_SEMANTIC_MODEL_DIR`, else
/// `<data>/models/siglip2-b16-384`.
pub fn model_dir(data: &Path) -> PathBuf {
    std::env::var_os(MODEL_DIR_ENV)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| data.join("models").join(MODEL_ID))
}

/// `$ORT_DYLIB_PATH`, else `onnxruntime.dll` in the model dir, else next to
/// the executable.
pub fn ort_dylib(model_dir: &Path) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os(ORT_DYLIB_ENV).filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(p));
    }
    let name = if cfg!(windows) { "onnxruntime.dll" } else { "libonnxruntime.so" };
    let exe_dir = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf));
    [Some(model_dir.to_path_buf()), exe_dir].into_iter().flatten().map(|d| d.join(name)).find(|p| p.is_file())
}

/// Resizes to 384×384 (bilinear, no crop), scales to [0,1] and normalises
/// with mean = std = 0.5, NCHW.
pub fn preprocess(img: &image::DynamicImage) -> Vec<f32> {
    let rgb = img.resize_exact(IMAGE_SIZE, IMAGE_SIZE, image::imageops::FilterType::Triangle).to_rgb8();
    let plane = (IMAGE_SIZE * IMAGE_SIZE) as usize;
    let mut out = vec![0f32; plane * 3];
    for (i, px) in rgb.pixels().enumerate() {
        for c in 0..3 {
            out[c * plane + i] = (f32::from(px[c]) / 255.0 - 0.5) / 0.5;
        }
    }
    out
}

/// Lower-cased, tokenised, EOS appended, truncated/padded to 64.
pub fn text_ids(tok: &Tokenizer, text: &str) -> Vec<i64> {
    let mut ids: Vec<i64> = tok.encode(&text.trim().to_lowercase()).into_iter().map(i64::from).collect();
    ids.truncate(TEXT_LEN - usize::from(tok.eos.is_some()));
    ids.extend(tok.eos.map(i64::from));
    ids.resize(TEXT_LEN, i64::from(tok.pad));
    ids
}

pub fn normalize(v: &mut [f32]) {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 {
        v.iter_mut().for_each(|x| *x /= n);
    }
}

fn to_blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn from_blob(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// The `vectors(thumbnail, vec)` table (F-DB-VECTORS) in `semantic.sqlite`.
pub struct VectorStore {
    conn: Connection,
}

impl VectorStore {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        let conn = Connection::open(path)?;
        conn.execute_batch("CREATE TABLE IF NOT EXISTS vectors(thumbnail TEXT PRIMARY KEY, vec BLOB NOT NULL)")?;
        Ok(Self { conn })
    }

    pub fn put(&self, thumbnail: &str, v: &[f32]) -> rusqlite::Result<()> {
        self.conn.execute("INSERT OR REPLACE INTO vectors(thumbnail, vec) VALUES (?1, ?2)", (thumbnail, to_blob(v))).map(|_| ())
    }

    pub fn all(&self) -> rusqlite::Result<HashMap<String, Vec<f32>>> {
        let mut st = self.conn.prepare("SELECT thumbnail, vec FROM vectors")?;
        st.query_map([], |r| Ok((r.get::<_, String>(0)?, from_blob(&r.get::<_, Vec<u8>>(1)?))))?.collect()
    }
}

/// Loads `DirectML.dll` from the model folder first, so the DirectML
/// provider gets the downloaded version rather than the old System32 copy.
fn preload_directml(dir: &Path) {
    #[cfg(windows)]
    {
        let p = dir.join("DirectML.dll");
        if p.is_file() {
            let w: Vec<u16> = p.as_os_str().to_string_lossy().encode_utf16().chain([0]).collect();
            // SAFETY: NUL-terminated path; the module stays loaded for the process.
            unsafe { windows_sys::Win32::System::LibraryLoader::LoadLibraryW(w.as_ptr()) };
        }
    }
    #[cfg(not(windows))]
    let _ = dir;
}

/// True when the model folder has every file the provider needs.
pub fn model_present(dir: &Path) -> bool {
    download::plan().iter().all(|i| dir.join(i.file).is_file() || i.file == "DirectML.dll")
}

/// `auto` (default: DirectML, CPU if it fails), `cpu` or `directml`.
pub const DEVICE_ENV: &str = "OPENPOLY_SEMANTIC_DEVICE";
/// Images per vision-model run while indexing.
pub const EMBED_BATCH: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device {
    Auto,
    Cpu,
    DirectMl,
}

impl Device {
    pub fn from_env() -> Self {
        match std::env::var(DEVICE_ENV).unwrap_or_default().to_ascii_lowercase().as_str() {
            "cpu" => Self::Cpu,
            "directml" | "dml" | "gpu" => Self::DirectMl,
            _ if cfg!(windows) => Self::Auto,
            _ => Self::Cpu,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Cpu => "CPU",
            Self::DirectMl => "DirectML",
        }
    }
}

/// `<model dir>/cache`, where CPU sessions save their optimised graph.
/// Overridable with `OPENPOLY_SEMANTIC_CACHE_DIR`.
fn cache_dir(dir: &Path) -> PathBuf {
    std::env::var_os("OPENPOLY_SEMANTIC_CACHE_DIR").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| dir.join("cache"))
}

/// Path of the cached optimised graph, keyed by source size and mtime so a
/// replaced model is re-optimised.
fn cached_model(src: &Path, cache: &Path) -> Option<PathBuf> {
    let m = std::fs::metadata(src).ok()?;
    let mtime = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    let stem = src.file_stem()?.to_string_lossy();
    Some(cache.join(format!("{stem}.{}-{mtime}.cpu.ort.onnx", m.len())))
}

/// Opens one session. DirectML: memory pattern off, sequential execution
/// (required by the EP), registration errors reported so `Auto` can fall back
/// to CPU. CPU: all cores, full graph optimisation, and the optimised graph is
/// saved once and loaded afterwards with optimisation off (faster start).
fn open_session(path: &Path, want: Device, cache: &Path) -> Result<(Session, Device), String> {
    use ort::execution_providers::{CPUExecutionProvider, DirectMLExecutionProvider};
    use ort::session::builder::GraphOptimizationLevel;
    let err = |e: ort::Error| format!("{}: {e}", path.display());
    if want != Device::Cpu {
        let dml = Session::builder()
            .and_then(|b| b.with_execution_providers([DirectMLExecutionProvider::default().build().error_on_failure()]))
            .and_then(|b| b.with_memory_pattern(false))
            .and_then(|b| b.with_parallel_execution(false))
            .and_then(|b| b.with_optimization_level(GraphOptimizationLevel::Level3))
            .and_then(|b| b.commit_from_file(path));
        match dml {
            Ok(s) => return Ok((s, Device::DirectMl)),
            Err(e) if want == Device::Auto => tracing::warn!("DirectML unavailable, using CPU: {e}"),
            Err(e) => return Err(err(e)),
        }
    }
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let base = || {
        Session::builder()
            .and_then(|b| b.with_execution_providers([CPUExecutionProvider::default().build()]))
            .and_then(|b| b.with_intra_threads(threads))
    };
    if let Some(cached) = cached_model(path, cache) {
        if cached.is_file() {
            match base().and_then(|b| b.with_optimization_level(GraphOptimizationLevel::Disable)).and_then(|b| b.commit_from_file(&cached)) {
                Ok(s) => return Ok((s, Device::Cpu)),
                Err(e) => tracing::warn!("cached model {} unusable, rebuilding: {e}", cached.display()),
            }
        }
        if std::fs::create_dir_all(cache).is_ok() {
            let tmp = cached.with_extension("part");
            let s = base()
                .and_then(|b| b.with_optimization_level(GraphOptimizationLevel::Level2))
                .and_then(|b| b.with_optimized_model_path(&tmp))
                .and_then(|b| b.commit_from_file(path))
                .map_err(err)?;
            if std::fs::rename(&tmp, &cached).is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
            return Ok((s, Device::Cpu));
        }
    }
    let s = base().and_then(|b| b.with_optimization_level(GraphOptimizationLevel::Level3)).and_then(|b| b.commit_from_file(path)).map_err(err)?;
    Ok((s, Device::Cpu))
}

struct Model {
    text: Mutex<Session>,
    vision: Mutex<Session>,
    tok: Tokenizer,
    ids_i32: bool,
    device: Device,
}

fn run_pooled(session: &Mutex<Session>, input: ort::value::DynValue) -> Result<Vec<f32>, String> {
    let mut s = session.lock().unwrap();
    let name = s.inputs.first().map(|i| i.name.clone()).ok_or("model has no inputs")?;
    let out = s.run(vec![(name, input)]).map_err(|e| e.to_string())?;
    let value = out.get("pooler_output").unwrap_or(&out[0]);
    let (_, data) = value.try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
    let mut v = data.to_vec();
    normalize(&mut v);
    Ok(v)
}

impl Model {
    fn load(dir: &Path) -> Result<Self, String> {
        let dylib = ort_dylib(dir).ok_or_else(|| {
            format!("onnxruntime.dll not found (set {ORT_DYLIB_ENV} or copy it to {})", dir.display())
        })?;
        let text_path = ["text_model.onnx", "text_model_fp16.onnx"].iter().map(|n| dir.join(n)).find(|p| p.is_file());
        let (Some(text_path), vision_path, tok_path) =
            (text_path, dir.join("vision_model.onnx"), dir.join("tokenizer.model"))
        else {
            return Err(format!("model files not found in {}", dir.display()));
        };
        if !vision_path.is_file() || !tok_path.is_file() {
            return Err(format!("model files not found in {}", dir.display()));
        }
        let tok = Tokenizer::from_bytes(&std::fs::read(&tok_path).map_err(|e| e.to_string())?)?;
        preload_directml(dir);
        ort::init_from(dylib.to_string_lossy()).with_name("openpoly").commit().map_err(|e| e.to_string())?;
        let want = Device::from_env();
        let cache = cache_dir(dir);
        let (text, device) = open_session(&text_path, want, &cache)?;
        // The vision model follows the text model's device so a DirectML
        // failure is detected once.
        let (vision, _) = open_session(&vision_path, device, &cache)?;
        let ids_i32 = text.inputs.first().and_then(|i| i.input_type.tensor_type()) == Some(TensorElementType::Int32);
        tracing::info!("semantic model on {}", device.name());
        Ok(Self { text: Mutex::new(text), vision: Mutex::new(vision), tok, ids_i32, device })
    }

    /// Embeds a batch of decoded images in one run (NCHW, batch = len).
    fn image_vectors(&self, imgs: &[Vec<f32>]) -> Result<Vec<Vec<f32>>, String> {
        let s = IMAGE_SIZE as usize;
        let flat: Vec<f32> = imgs.concat();
        let input = Tensor::from_array(([imgs.len(), 3, s, s], flat)).map_err(|e| e.to_string())?.into_dyn();
        let mut sess = self.vision.lock().unwrap();
        let name = sess.inputs.first().map(|i| i.name.clone()).ok_or("model has no inputs")?;
        let out = sess.run(vec![(name, input)]).map_err(|e| e.to_string())?;
        let value = out.get("pooler_output").unwrap_or(&out[0]);
        let (_, data) = value.try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
        let dim = data.len() / imgs.len();
        Ok(data.chunks_exact(dim).map(|c| {
            let mut v = c.to_vec();
            normalize(&mut v);
            v
        }).collect())
    }

    fn text_vector(&self, text: &str) -> Result<Vec<f32>, String> {
        let ids = text_ids(&self.tok, text);
        let shape = [1usize, TEXT_LEN];
        let input = if self.ids_i32 {
            Tensor::from_array((shape, ids.iter().map(|&i| i as i32).collect::<Vec<_>>())).map(|t| t.into_dyn())
        } else {
            Tensor::from_array((shape, ids)).map(|t| t.into_dyn())
        }
        .map_err(|e| e.to_string())?;
        run_pooled(&self.text, input)
    }

    fn image_vector(&self, img: &image::DynamicImage) -> Result<Vec<f32>, String> {
        let s = IMAGE_SIZE as usize;
        let input = Tensor::from_array(([1usize, 3, s, s], preprocess(img))).map_err(|e| e.to_string())?.into_dyn();
        run_pooled(&self.vision, input)
    }
}

#[derive(Default)]
struct Index {
    vectors: HashMap<String, Vec<f32>>,
    assets: Vec<(i64, String)>,
}

struct Shared {
    state: Mutex<(SemanticStatus, Option<String>)>,
    model: OnceLock<Model>,
    index: Mutex<Index>,
}

/// Loads the model on a worker thread, then embeds library thumbnails that
/// have no vector yet whenever `sync` is called.
pub struct OnnxSemantic {
    shared: Arc<Shared>,
    tx: Mutex<Sender<Vec<(i64, String)>>>,
}

impl OnnxSemantic {
    pub fn new(data: &Path) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new((SemanticStatus::Loading, None)),
            model: OnceLock::new(),
            index: Mutex::new(Index::default()),
        });
        let (tx, rx) = channel();
        let (dir, db) = (model_dir(data), data.join("semantic.sqlite"));
        let worker = shared.clone();
        let spawned = std::thread::Builder::new().name("openpoly-semantic".into()).spawn(move || worker_main(&worker, &dir, &db, rx));
        if let Err(e) = spawned {
            *shared.state.lock().unwrap() = (SemanticStatus::Unavailable, Some(e.to_string()));
        }
        Self { shared, tx: Mutex::new(tx) }
    }
}

fn worker_main(shared: &Shared, dir: &Path, db: &Path, rx: Receiver<Vec<(i64, String)>>) {
    let set = |s, d: Option<String>| *shared.state.lock().unwrap() = (s, d);
    let model = loop {
        match Model::load(dir) {
            Ok(m) => break m,
            Err(e) => {
                tracing::info!("semantic search unavailable: {e}");
                set(SemanticStatus::Unavailable, Some(e));
                if model_present(dir) {
                    return;
                }
                // Wait for the in-app download (files are renamed into place
                // only when complete), then load without a restart.
                while !model_present(dir) {
                    std::thread::sleep(std::time::Duration::from_secs(3));
                }
                set(SemanticStatus::Loading, None);
            }
        }
    };
    let store = match VectorStore::open(db) {
        Ok(s) => s,
        Err(e) => {
            set(SemanticStatus::Unavailable, Some(format!("{}: {e}", db.display())));
            return;
        }
    };
    shared.index.lock().unwrap().vectors = store.all().unwrap_or_default();
    let model = shared.model.get_or_init(|| model);
    set(SemanticStatus::Ready, None);
    tracing::info!("semantic search ready ({})", dir.display());
    while let Ok(mut batch) = rx.recv() {
        while let Ok(newer) = rx.try_recv() {
            batch = newer;
        }
        let missing: Vec<String> = {
            let idx = shared.index.lock().unwrap();
            let mut m: Vec<String> = batch.iter().map(|(_, t)| t.clone()).filter(|t| !idx.vectors.contains_key(t)).collect();
            m.dedup();
            m
        };
        embed_all(model, &store, shared, missing);
    }
}

/// Decodes and preprocesses the next batch on a second thread while the
/// current one runs through the model, `EMBED_BATCH` images per run.
fn embed_all(model: &Model, store: &VectorStore, shared: &Shared, missing: Vec<String>) {
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<(String, Vec<f32>)>>(2);
    std::thread::scope(|sc| {
        sc.spawn(move || {
            for chunk in missing.chunks(EMBED_BATCH) {
                let batch: Vec<(String, Vec<f32>)> = std::thread::scope(|inner| {
                    let hs: Vec<_> = chunk
                        .iter()
                        .map(|t| inner.spawn(move || image::open(t).map(|i| (t.clone(), preprocess(&i))).map_err(|e| tracing::debug!("no vector for {t}: {e}")).ok()))
                        .collect();
                    hs.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
                });
                if tx.send(batch).is_err() {
                    return;
                }
            }
        });
        for batch in rx {
            if batch.is_empty() {
                continue;
            }
            let pixels: Vec<Vec<f32>> = batch.iter().map(|b| b.1.clone()).collect();
            // Fall back to one image per run if the model has a fixed batch of 1.
            let vecs = model.image_vectors(&pixels).or_else(|_| pixels.iter().map(|p| model.image_vectors(std::slice::from_ref(p)).map(|mut v| v.remove(0))).collect());
            match vecs {
                Ok(vecs) => {
                    let mut idx = shared.index.lock().unwrap();
                    for ((thumb, _), v) in batch.into_iter().zip(vecs) {
                        if let Err(e) = store.put(&thumb, &v) {
                            tracing::warn!("semantic store write failed: {e}");
                        }
                        idx.vectors.insert(thumb, v);
                    }
                }
                Err(e) => tracing::warn!("embedding failed: {e}"),
            }
        }
    });
}

impl SemanticProvider for OnnxSemantic {
    fn status(&self) -> SemanticStatus {
        self.shared.state.lock().unwrap().0
    }

    fn detail(&self) -> Option<String> {
        self.shared.state.lock().unwrap().1.clone()
    }

    fn text_vector(&self, text: &str) -> Result<Vec<f32>, SemanticError> {
        self.model()?.text_vector(text).map_err(SemanticError::Other)
    }

    fn image_vector(&self, image: &[u8]) -> Result<Vec<f32>, SemanticError> {
        let img = image::load_from_memory(image).map_err(|e| SemanticError::Other(e.to_string()))?;
        self.model()?.image_vector(&img).map_err(SemanticError::Other)
    }

    fn search(&self, vector: &[f32], limit: usize) -> Vec<(i64, f32)> {
        let idx = self.shared.index.lock().unwrap();
        rank(&idx.assets, &idx.vectors, vector, limit)
    }

    fn asset_vector(&self, asset_id: i64) -> Option<Vec<f32>> {
        let idx = self.shared.index.lock().unwrap();
        idx.assets.iter().find(|(id, _)| *id == asset_id).and_then(|(_, t)| idx.vectors.get(t).cloned())
    }
    fn sync(&self, items: Vec<(i64, String)>) {
        self.shared.index.lock().unwrap().assets = items.clone();
        let _ = self.tx.lock().unwrap().send(items);
    }
}

impl OnnxSemantic {
    /// Execution provider in use once the model is loaded.
    pub fn device(&self) -> Option<Device> {
        self.shared.model.get().map(|m| m.device)
    }

    fn model(&self) -> Result<&Model, SemanticError> {
        match self.status() {
            SemanticStatus::Ready => self.shared.model.get().ok_or(SemanticError::Loading),
            SemanticStatus::Loading => Err(SemanticError::Loading),
            SemanticStatus::Unavailable => Err(SemanticError::Unavailable),
        }
    }
}

/// Cosine (dot of unit vectors) of every asset whose thumbnail has a vector,
/// most similar first.
pub fn rank(assets: &[(i64, String)], vectors: &HashMap<String, Vec<f32>>, query: &[f32], limit: usize) -> Vec<(i64, f32)> {
    let mut out: Vec<(i64, f32)> = assets
        .iter()
        .filter_map(|(id, t)| vectors.get(t).filter(|v| v.len() == query.len()).map(|v| (*id, v.iter().zip(query).map(|(a, b)| a * b).sum())))
        .collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out.truncate(limit);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn similar_excludes_the_asset_itself() {
        struct P(Vec<(i64, String)>, HashMap<String, Vec<f32>>);
        impl SemanticProvider for P {
            fn status(&self) -> SemanticStatus { SemanticStatus::Ready }
            fn text_vector(&self, _: &str) -> Result<Vec<f32>, SemanticError> { Err(SemanticError::Unavailable) }
            fn image_vector(&self, _: &[u8]) -> Result<Vec<f32>, SemanticError> { Err(SemanticError::Unavailable) }
            fn search(&self, v: &[f32], n: usize) -> Vec<(i64, f32)> { rank(&self.0, &self.1, v, n) }
            fn asset_vector(&self, id: i64) -> Option<Vec<f32>> { self.0.iter().find(|a| a.0 == id).and_then(|a| self.1.get(&a.1).cloned()) }
        }
        let assets = vec![(1, "a".to_string()), (2, "b".into()), (3, "c".into())];
        let vecs = HashMap::from([("a".to_string(), vec![1.0, 0.0]), ("b".into(), vec![0.6, 0.8]), ("c".into(), vec![0.0, 1.0])]);
        let r = P(assets, vecs).similar(1, 5);
        assert_eq!(r.iter().map(|x| x.0).collect::<Vec<_>>(), vec![2, 3]);
    }

    #[test]
    fn preprocess_is_nchw_in_minus_one_to_one() {
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(8, 4, image::Rgb([255, 0, 128])));
        let v = preprocess(&img);
        let plane = (IMAGE_SIZE * IMAGE_SIZE) as usize;
        assert_eq!(v.len(), plane * 3);
        assert_eq!((v[0], v[plane], (v[2 * plane] * 100.0).round()), (1.0, -1.0, 0.0));
    }

    #[test]
    fn store_round_trips_and_rank_orders_by_cosine() {
        let dir = tempfile::tempdir().unwrap();
        let store = VectorStore::open(&dir.path().join("s.sqlite")).unwrap();
        store.put("a.png", &[1.0, 0.0]).unwrap();
        store.put("b.png", &[0.6, 0.8]).unwrap();
        let vecs = store.all().unwrap();
        let assets = vec![(1, "a.png".to_string()), (2, "b.png".to_string()), (3, "c.png".to_string())];
        let hits = rank(&assets, &vecs, &[0.0, 1.0], 10);
        assert_eq!(hits.iter().map(|h| h.0).collect::<Vec<_>>(), vec![2, 1]);
    }

    #[test]
    fn missing_model_is_unavailable_with_reason() {
        let dir = tempfile::tempdir().unwrap();
        let s = OnnxSemantic::new(dir.path());
        for _ in 0..200 {
            if s.status() != SemanticStatus::Loading {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(s.status(), SemanticStatus::Unavailable);
        assert!(s.detail().is_some());
        assert!(matches!(s.text_vector("rock"), Err(SemanticError::Unavailable)));
    }
}
