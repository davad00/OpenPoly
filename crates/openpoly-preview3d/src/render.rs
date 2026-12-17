//! CPU preview renderer for models, materials and HDRIs.
//!
//! The original draws these with Qt Quick 3D (render3d.dll, see
//! see docs/viewer3d.md). GPUI offers no way to run custom GPU
//! shaders inside an element, so this module ray-casts (sphere, wall, map,
//! HDRI) or rasterises (models) on all CPU cores with rayon into an RGBA
//! image that the UI shows and re-renders while the user orbits or the idle
//! spin runs. Scene parameters follow the REA findings and the original QML:
//! 23.5° vertical lens, sphere radius 10 at distance 55, model framing
//! radius / tan(fov/2) × 1.1 from a 3/4 angle, the listed light brightnesses,
//! image-based lighting from a studio environment at probe exposure 0.3
//! (`env.rs`) and a Filmic (Hable) tonemapper. Supersampling stands in for
//! MSAA.
use crate::Preview3dError;
use crate::env::Environment;
use crate::model::{self, MatDesc, TexSrc};
use image::RgbaImage;
use rayon::prelude::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

pub const FOV_DEG: f32 = 23.5;
const SPHERE_RADIUS: f32 = 10.;
const SPHERE_DISTANCE: f32 = 55.;
const MAP_FOV_DEG: f32 = 30.;
/// Not established by REA; a typical panorama viewer lens.
const HDRI_FOV_DEG: f32 = 70.;
const TEXTURE_MAX: u32 = 1024;
const HDRI_MAX: u32 = 2048;
const BACKGROUND: [f32; 3] = [0.018, 0.018, 0.02];
/// Rows per parallel raster band.
const BAND: u32 = 16;

type V3 = [f32; 3];
fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn mul(a: V3, s: f32) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn mulv(a: V3, b: V3) -> V3 {
    [a[0] * b[0], a[1] * b[1], a[2] * b[2]]
}
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn norm(a: V3) -> V3 {
    let l = dot(a, a).sqrt();
    if l > 0. { mul(a, 1. / l) } else { a }
}
fn lerp(a: V3, b: V3, t: f32) -> V3 {
    add(mul(a, 1. - t), mul(b, t))
}

/// Direction a Qt directional light shines along for Euler angles (degrees):
/// the light's -Z axis rotated by X (pitch) then Y (yaw).
fn light_dir(pitch: f32, yaw: f32) -> V3 {
    let (p, y) = (pitch.to_radians(), yaw.to_radians());
    let d = [0., -p.sin(), -p.cos()];
    norm([d[0] * y.cos() + d[2] * y.sin(), d[1], -d[0] * y.sin() + d[2] * y.cos()])
}

/// Material viewer kind (the original's Sphere, TiledWall and TiledMap).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MaterialView {
    #[default]
    Sphere,
    Wall,
    Map,
}

/// Orbit state. Angles in degrees; `zoom` multiplies the camera distance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
    pub material: MaterialView,
}

impl Default for View {
    fn default() -> Self {
        Self { yaw: 0., pitch: 0., zoom: 1., material: MaterialView::Sphere }
    }
}

impl View {
    /// The original's model framing: camera at (0.7, 0.5, 0.7) × distance
    /// from the bounds centre (`RenderModel.qml` `frameCamera`).
    pub fn model_home() -> Self {
        let (x, y, z) = (0.7f32, 0.5f32, 0.7f32);
        let len = (x * x + y * y + z * z).sqrt();
        Self { yaw: x.atan2(z).to_degrees(), pitch: (y / len).asin().to_degrees(), zoom: len, material: MaterialView::Sphere }
    }
}

/// Idle spin speed of the original's model and sphere viewers
/// (`spinRadiansPerSecond: -2π/40`), in degrees per second.
pub const IDLE_SPIN_DEG_PER_SEC: f32 = -9.;

/// Texture paths of a material asset, by map type.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MaterialMaps {
    pub color: Option<PathBuf>,
    pub normal: Option<PathBuf>,
    pub roughness: Option<PathBuf>,
    pub gloss: Option<PathBuf>,
    pub ao: Option<PathBuf>,
    pub metalness: Option<PathBuf>,
    /// Packed AO (R), roughness (G), metalness (B).
    pub arm: Option<PathBuf>,
}

impl MaterialMaps {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    /// Guesses the maps next to a model file from common file-name tokens
    /// (used for thumbnails, where only the model path is known).
    pub fn guess_near(model: &Path) -> Self {
        let mut m = Self::default();
        let Some(dir) = model.parent() else { return m };
        let Ok(rd) = std::fs::read_dir(dir) else { return m };
        let mut files: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                matches!(model::ext_of(p).as_str(), "jpg" | "jpeg" | "png" | "tif" | "tiff" | "webp" | "exr")
            })
            .collect();
        files.sort();
        // Smallest file per map type loads fastest.
        files.sort_by_key(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(u64::MAX));
        for p in files {
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
            let toks: Vec<&str> = stem.split(|c: char| !c.is_ascii_alphanumeric()).collect();
            let has = |names: &[&str]| toks.iter().any(|t| names.contains(t));
            let slot = if has(&["col", "color", "colour", "basecolor", "albedo", "diffuse", "diff", "base"]) {
                &mut m.color
            } else if has(&["nrm", "normal", "nor", "normalgl", "nrml"]) {
                &mut m.normal
            } else if has(&["rough", "roughness"]) {
                &mut m.roughness
            } else if has(&["gloss", "glossiness"]) {
                &mut m.gloss
            } else if has(&["ao", "ambientocclusion", "occlusion"]) {
                &mut m.ao
            } else if has(&["metal", "metalness", "metallic"]) {
                &mut m.metalness
            } else if has(&["arm"]) {
                &mut m.arm
            } else {
                continue;
            };
            if slot.is_none() {
                *slot = Some(p);
            }
        }
        m
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum PreviewSource {
    /// A model file plus the asset's own texture maps, which the original
    /// links onto materials the file does not texture itself.
    Model(PathBuf, MaterialMaps),
    Material(MaterialMaps),
    Hdri(PathBuf),
}

struct Texture {
    w: usize,
    h: usize,
    px: Vec<[f32; 4]>,
}

impl Texture {
    fn load(path: &Path, max: u32, srgb: bool) -> Result<Self, Preview3dError> {
        let img = image::open(path).map_err(|e| Preview3dError::Load(format!("{}: {e}", path.display())))?;
        Ok(Self::from_image(img, max, srgb))
    }
    fn from_image(img: image::DynamicImage, max: u32, srgb: bool) -> Self {
        let img = if img.width() > max || img.height() > max { img.thumbnail(max, max) } else { img };
        let rgba = img.to_rgba32f();
        let (w, h) = (rgba.width() as usize, rgba.height() as usize);
        let lin = |c: f32| if srgb { srgb_to_linear(c) } else { c };
        let px = rgba.pixels().map(|p| [lin(p[0]), lin(p[1]), lin(p[2]), p[3]]).collect();
        Self { w, h, px }
    }
    /// Bilinear sample with wrap-around.
    fn sample(&self, u: f32, v: f32) -> [f32; 4] {
        let x = (u - u.floor()) * self.w as f32 - 0.5;
        let y = (v - v.floor()) * self.h as f32 - 0.5;
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let wrap = |i: f32, n: usize| (i as i64).rem_euclid(n as i64) as usize;
        let (x0i, y0i) = (wrap(x0, self.w), wrap(y0, self.h));
        let (x1i, y1i) = ((x0i + 1) % self.w, (y0i + 1) % self.h);
        let g = |x: usize, y: usize| self.px[y * self.w + x];
        let mut out = [0.; 4];
        for (i, o) in out.iter_mut().enumerate() {
            let a = g(x0i, y0i)[i] * (1. - fx) + g(x1i, y0i)[i] * fx;
            let b = g(x0i, y1i)[i] * (1. - fx) + g(x1i, y1i)[i] * fx;
            *o = a * (1. - fy) + b * fy;
        }
        out
    }
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}
fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0., 1.);
    if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1. / 2.4) - 0.055 }
}

/// Hable/Uncharted 2 curve (Qt Quick 3D's Filmic tonemapper).
fn filmic(c: V3) -> V3 {
    fn h(x: f32) -> f32 {
        let (a, b, c, d, e, f) = (0.15, 0.5, 0.1, 0.2, 0.02, 0.3);
        ((x * (a * x + c * b) + d * e) / (x * (a * x + b) + d * f)) - e / f
    }
    let white = 1. / h(11.2);
    let exposure_bias = 2.;
    [h(c[0] * exposure_bias) * white, h(c[1] * exposure_bias) * white, h(c[2] * exposure_bias) * white]
}

struct Mesh {
    positions: Vec<V3>,
    /// File normals, or area-weighted vertex normals when the file has none.
    normals: Vec<V3>,
    file_normals: bool,
    uvs: Option<Vec<[f32; 2]>>,
    triangles: Vec<[u32; 3]>,
    tri_mat: Vec<u32>,
    materials: Vec<Material>,
    center: V3,
    radius: f32,
}

#[derive(Default)]
struct Material {
    color: Option<Arc<Texture>>,
    normal: Option<Arc<Texture>>,
    roughness: Option<Arc<Texture>>,
    gloss: Option<Arc<Texture>>,
    ao: Option<Arc<Texture>>,
    metalness: Option<Arc<Texture>>,
    arm: Option<Arc<Texture>>,
    /// Linear colour multiplied with the colour map (or used alone).
    base: V3,
    rough_f: f32,
    metal_f: f32,
}

enum Kind {
    Model(Mesh),
    Material(Box<Material>),
    Hdri(Texture),
}

/// Loaded scene data; reused for every re-render while orbiting.
pub struct Scene {
    kind: Kind,
    env: Arc<Environment>,
    /// The mesh uploaded for the GPU renderer (on first `render_viewer`).
    gpu_mesh: OnceLock<Option<gpu::GpuMesh>>,
}
mod gpu;
pub(crate) use gpu::GpuEnv;
/// Whether `Scene::render_viewer` draws models on the GPU (a hardware
/// adapter exists and `OPENPOLY_CPU_RENDER` is not set).
pub fn gpu_available() -> bool {
    gpu::available()
}

fn studio_env() -> Arc<Environment> {
    static ENV: OnceLock<Arc<Environment>> = OnceLock::new();
    ENV.get_or_init(|| Arc::new(Environment::studio())).clone()
}

#[derive(Default)]
struct TexCache(HashMap<(PathBuf, bool), Arc<Texture>>);

impl TexCache {
    fn file(&mut self, p: &Path, srgb: bool) -> Result<Arc<Texture>, Preview3dError> {
        if let Some(t) = self.0.get(&(p.to_path_buf(), srgb)) {
            return Ok(t.clone());
        }
        let t = Arc::new(Texture::load(p, TEXTURE_MAX, srgb)?);
        self.0.insert((p.to_path_buf(), srgb), t.clone());
        Ok(t)
    }
    fn opt(&mut self, p: &Option<PathBuf>, srgb: bool) -> Result<Option<Arc<Texture>>, Preview3dError> {
        p.as_deref().map(|p| self.file(p, srgb)).transpose()
    }
    /// Model textures that fail to load are dropped rather than failing the model.
    fn src(&mut self, s: Option<TexSrc>, srgb: bool) -> Option<Arc<Texture>> {
        match s? {
            TexSrc::File(p) => self.file(&p, srgb).ok(),
            TexSrc::Image(img) => Some(Arc::new(Texture::from_image(img, TEXTURE_MAX, srgb))),
        }
    }
}

fn material_from_maps(m: &MaterialMaps, cache: &mut TexCache) -> Result<Material, Preview3dError> {
    let color = cache.opt(&m.color, true)?;
    Ok(Material {
        base: if color.is_some() { [1.; 3] } else { [0.5; 3] },
        color,
        normal: cache.opt(&m.normal, false)?,
        roughness: cache.opt(&m.roughness, false)?,
        gloss: cache.opt(&m.gloss, false)?,
        ao: cache.opt(&m.ao, false)?,
        metalness: cache.opt(&m.metalness, false)?,
        arm: cache.opt(&m.arm, false)?,
        rough_f: 0.6,
        metal_f: 0.,
    })
}

impl Scene {
    /// Loads geometry or textures. Slow (file IO and decoding); call off the UI thread.
    pub fn load(src: &PreviewSource) -> Result<Self, Preview3dError> {
        let kind = match src {
            PreviewSource::Model(p, maps) => Kind::Model(load_mesh(p, maps)?),
            PreviewSource::Hdri(p) => Kind::Hdri(Texture::load(p, HDRI_MAX, !is_hdr_file(p))?),
            PreviewSource::Material(m) => {
                let mat = material_from_maps(m, &mut TexCache::default())?;
                if mat.color.is_none() && mat.normal.is_none() && mat.roughness.is_none() && mat.arm.is_none() {
                    return Err(Preview3dError::Load("no colour, normal or roughness map".into()));
                }
                Kind::Material(Box::new(mat))
            }
        };
        Ok(Self { kind, env: studio_env(), gpu_mesh: OnceLock::new() })
    }

    /// Lights models and materials with a panorama instead of the default studio.
    pub fn set_environment(&mut self, env: Environment) {
        self.env = Arc::new(env);
    }

    pub fn is_material(&self) -> bool {
        matches!(self.kind, Kind::Material(_))
    }

    /// Triangle count of a model scene (0 for materials and HDRIs).
    pub fn triangles(&self) -> usize {
        match &self.kind {
            Kind::Model(m) => m.triangles.len(),
            _ => 0,
        }
    }

    /// Renders `w`×`h` pixels with `ss`×`ss` supersampling.
    pub fn render(&self, view: &View, w: u32, h: u32, ss: u32) -> RgbaImage {
        self.render_in(&self.env, view, w, h, ss)
    }
    /// Like `render`, but lights models and materials with `env` instead of
    /// the scene's own environment (the viewer's HDRI picker).
    pub fn render_in(&self, env: &Environment, view: &View, w: u32, h: u32, ss: u32) -> RgbaImage {
        self.render_with(env, view, w, h, ss, false)
    }
    /// The interactive viewer's render: models go to the GPU when one is
    /// available (`gpu_available`), falling back to the CPU; materials and
    /// HDRIs always use the CPU. `env` None = the scene's own lighting.
    pub fn render_viewer(&self, env: Option<&Environment>, view: &View, w: u32, h: u32, ss: u32) -> RgbaImage {
        self.render_with(env.unwrap_or(&self.env), view, w, h, ss, true)
    }
    fn render_with(&self, env: &Environment, view: &View, w: u32, h: u32, ss: u32, use_gpu: bool) -> RgbaImage {
        let ss = ss.max(1);
        let (rw, rh) = (w * ss, h * ss);
        let hdr = match &self.kind {
            Kind::Model(m) => use_gpu
                .then(|| gpu::render_model(m, &self.gpu_mesh, env, view, rw, rh))
                .flatten()
                .unwrap_or_else(|| render_model(m, env, view, rw, rh)),
            Kind::Hdri(t) => render_hdri(t, view, rw, rh),
            Kind::Material(m) => render_material(m, env, view, rw, rh),
        };
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let n = (ss * ss) as f32;
        buf.par_chunks_mut((w * 4) as usize).enumerate().for_each(|(y, row)| {
            let y = y as u32;
            for x in 0..w {
                let mut c = [0.; 3];
                for sy in 0..ss {
                    for sx in 0..ss {
                        c = add(c, hdr[((y * ss + sy) * rw + x * ss + sx) as usize]);
                    }
                }
                let c = mul(c, 1. / n);
                let o = (x * 4) as usize;
                row[o..o + 4].copy_from_slice(&[to8(c[0]), to8(c[1]), to8(c[2]), 255]);
            }
        });
        RgbaImage::from_raw(w, h, buf).expect("buffer size matches")
    }
}

/// Renders a model thumbnail the way the original's preview generator frames
/// it (3/4 view, studio lighting), `size`×`size` pixels.
pub fn render_model_thumbnail(path: &Path, maps: &MaterialMaps, size: u32) -> Result<RgbaImage, Preview3dError> {
    let scene = Scene::load(&PreviewSource::Model(path.to_path_buf(), maps.clone()))?;
    Ok(scene.render(&View::model_home(), size, size, 2))
}

fn to8(c: f32) -> u8 {
    (c.clamp(0., 1.) * 255. + 0.5) as u8
}

fn is_hdr_file(p: &Path) -> bool {
    matches!(model::ext_of(p).as_str(), "hdr" | "exr")
}

/// Tonemapped display colour (sRGB-encoded, 0..1) from linear radiance.
fn display(c: V3) -> V3 {
    let t = filmic(c);
    [linear_to_srgb(t[0]), linear_to_srgb(t[1]), linear_to_srgb(t[2])]
}

struct Camera {
    eye: V3,
    right: V3,
    up: V3,
    fwd: V3,
    tan_half: f32,
}

impl Camera {
    fn orbit(target: V3, distance: f32, yaw: f32, pitch: f32, fov: f32) -> Self {
        let (y, p) = (yaw.to_radians(), pitch.clamp(-89., 89.).to_radians());
        let offset = [p.cos() * y.sin(), p.sin(), p.cos() * y.cos()];
        let eye = add(target, mul(offset, distance));
        Self::look(eye, target, fov)
    }
    fn look(eye: V3, target: V3, fov: f32) -> Self {
        let fwd = norm(sub(target, eye));
        let right = norm(cross(fwd, [0., 1., 0.]));
        let up = cross(right, fwd);
        Self { eye, right, up, fwd, tan_half: (fov.to_radians() / 2.).tan() }
    }
    /// Ray direction through pixel centre (x, y) of a w×h image.
    fn ray(&self, x: u32, y: u32, w: u32, h: u32) -> V3 {
        let aspect = w as f32 / h as f32;
        let sx = ((x as f32 + 0.5) / w as f32 * 2. - 1.) * self.tan_half * aspect;
        let sy = (1. - (y as f32 + 0.5) / h as f32 * 2.) * self.tan_half;
        norm(add(self.fwd, add(mul(self.right, sx), mul(self.up, sy))))
    }
}

fn background(y: u32, h: u32) -> V3 {
    let t = y as f32 / h as f32;
    lerp(mul(BACKGROUND, 2.2), BACKGROUND, t)
}

/// Fills a `w`×`h` buffer row by row in parallel.
fn par_rows(w: u32, h: u32, f: impl Fn(u32, u32) -> V3 + Sync) -> Vec<V3> {
    let mut out = vec![[0.; 3]; (w * h) as usize];
    out.par_chunks_mut(w as usize).enumerate().for_each(|(y, row)| {
        for (x, px) in row.iter_mut().enumerate() {
            *px = f(x as u32, y as u32);
        }
    });
    out
}

// ---------------------------------------------------------------- models

fn load_mesh(path: &Path, maps: &MaterialMaps) -> Result<Mesh, Preview3dError> {
    let data = model::load(path)?;
    let (lo, hi) = data.bounds().ok_or_else(|| Preview3dError::Load("no geometry".into()))?;
    let center = mul(add(lo, hi), 0.5);
    let radius = (dot(sub(hi, lo), sub(hi, lo)).sqrt() / 2.).max(1e-6);
    let file_normals = data.normals.is_some();
    let normals = match data.normals {
        Some(n) => n.into_iter().map(norm).collect(),
        None => {
            let mut normals = vec![[0.; 3]; data.positions.len()];
            for t in &data.triangles {
                let [a, b, c] = t.map(|i| data.positions[i as usize]);
                let n = cross(sub(b, a), sub(c, a));
                for &i in t {
                    normals[i as usize] = add(normals[i as usize], n);
                }
            }
            normals
        }
    };
    let mut cache = TexCache::default();
    let has_uv = data.uvs.is_some();
    let linked = if has_uv && !maps.is_empty() { Some(material_from_maps(maps, &mut cache)?) } else { None };
    let materials = data
        .materials
        .into_iter()
        .map(|d: MatDesc| {
            let color = if has_uv { cache.src(d.color, true) } else { None };
            let normal = if has_uv { cache.src(d.normal, false) } else { None };
            let mut m = Material {
                base: [d.base[0], d.base[1], d.base[2]],
                color,
                normal,
                rough_f: d.roughness.clamp(0.04, 1.),
                metal_f: d.metalness.clamp(0., 1.),
                ..Default::default()
            };
            // The original links the asset's own maps onto the model.
            if let Some(l) = linked.as_ref().filter(|_| m.color.is_none()) {
                m.color = l.color.clone();
                if m.color.is_some() {
                    m.base = [1.; 3];
                }
                m.normal = m.normal.or_else(|| l.normal.clone());
                m.roughness = l.roughness.clone();
                m.gloss = l.gloss.clone();
                m.ao = l.ao.clone();
                m.metalness = l.metalness.clone();
                m.arm = l.arm.clone();
            }
            m
        })
        .collect();
    Ok(Mesh {
        positions: data.positions,
        normals,
        file_normals,
        uvs: data.uvs,
        triangles: data.triangles,
        tri_mat: data.tri_mat,
        materials,
        center,
        radius,
    })
}

#[derive(Clone, Copy)]
struct Frag {
    z: f32,
    tri: u32,
    b1: f32,
    b2: f32,
}
const EMPTY: Frag = Frag { z: f32::INFINITY, tri: u32::MAX, b1: 0., b2: 0. };

fn render_model(mesh: &Mesh, env: &Environment, view: &View, w: u32, h: u32) -> Vec<V3> {
    let distance = mesh.radius / (FOV_DEG.to_radians() / 2.).tan() * 1.1 * view.zoom;
    let cam = Camera::orbit(mesh.center, distance, view.yaw, view.pitch, FOV_DEG);
    let near = (distance - mesh.radius * 2.).max(distance * 1e-3);
    let aspect = w as f32 / h as f32;
    // Screen space: (x, y, view depth).
    let proj: Vec<[f32; 3]> = mesh
        .positions
        .par_iter()
        .map(|&p| {
            let d = sub(p, cam.eye);
            let (x, y, z) = (dot(d, cam.right), dot(d, cam.up), dot(d, cam.fwd));
            let sx = (x / (z * cam.tan_half * aspect) * 0.5 + 0.5) * w as f32;
            let sy = (0.5 - y / (z * cam.tan_half) * 0.5) * h as f32;
            [sx, sy, z]
        })
        .collect();
    // Bin triangles into horizontal bands.
    let bands = h.div_ceil(BAND) as usize;
    let mut bins: Vec<Vec<u32>> = vec![Vec::new(); bands];
    for (ti, t) in mesh.triangles.iter().enumerate() {
        let [a, b, c] = t.map(|i| proj[i as usize]);
        if a[2] < near || b[2] < near || c[2] < near {
            continue;
        }
        let y0 = a[1].min(b[1]).min(c[1]).floor();
        let y1 = a[1].max(b[1]).max(c[1]).ceil();
        let x0 = a[0].min(b[0]).min(c[0]);
        let x1 = a[0].max(b[0]).max(c[0]);
        if y1 < 0. || y0 >= h as f32 || x1 < 0. || x0 >= w as f32 {
            continue;
        }
        let (b0, b1) = ((y0.max(0.) as u32 / BAND) as usize, ((y1 as u32).min(h - 1) / BAND) as usize);
        for bin in &mut bins[b0..=b1] {
            bin.push(ti as u32);
        }
    }
    let mut gbuf = vec![EMPTY; (w * h) as usize];
    gbuf.par_chunks_mut((BAND * w) as usize).zip(bins.par_iter()).enumerate().for_each(|(band, (buf, bin))| {
        let ry0 = band as u32 * BAND;
        let ry1 = (ry0 + BAND).min(h) - 1;
        for &ti in bin {
            let t = mesh.triangles[ti as usize];
            let [a, b, c] = t.map(|i| proj[i as usize]);
            let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            if area.abs() < 1e-12 {
                continue;
            }
            let x0 = a[0].min(b[0]).min(c[0]).floor().max(0.) as u32;
            let x1 = (a[0].max(b[0]).max(c[0]).ceil() as i64).min(w as i64 - 1);
            let y0 = (a[1].min(b[1]).min(c[1]).floor().max(0.) as u32).max(ry0);
            let y1 = (a[1].max(b[1]).max(c[1]).ceil() as i64).min(ry1 as i64);
            if x1 < 0 || y1 < y0 as i64 {
                continue;
            }
            let (iza, izb, izc) = (1. / a[2], 1. / b[2], 1. / c[2]);
            let inv = 1. / area;
            for y in y0..=y1 as u32 {
                let py = y as f32 + 0.5;
                let row = ((y - ry0) * w) as usize;
                for x in x0..=x1 as u32 {
                    let px = x as f32 + 0.5;
                    let w0 = ((b[0] - px) * (c[1] - py) - (b[1] - py) * (c[0] - px)) * inv;
                    let w1 = ((c[0] - px) * (a[1] - py) - (c[1] - py) * (a[0] - px)) * inv;
                    let w2 = 1. - w0 - w1;
                    if w0 < 0. || w1 < 0. || w2 < 0. {
                        continue;
                    }
                    let iz = w0 * iza + w1 * izb + w2 * izc;
                    let z = 1. / iz;
                    let f = &mut buf[row + x as usize];
                    if z < f.z {
                        // Perspective-correct barycentrics.
                        *f = Frag { z, tri: ti, b1: w1 * izb * z, b2: w2 * izc * z };
                    }
                }
            }
        }
    });
    let lights = [(light_dir(-35., 30.), 1.5 * 1.6), (light_dir(-20., -120.), 0.5 * 1.6)];
    par_rows(w, h, |x, y| {
        let f = gbuf[(y * w + x) as usize];
        if f.tri == u32::MAX {
            return display(background(y, h));
        }
        let t = mesh.triangles[f.tri as usize];
        let (b1, b2) = (f.b1, f.b2);
        let b0 = 1. - b1 - b2;
        let [pa, pb, pc] = t.map(|i| mesh.positions[i as usize]);
        let p = add(add(mul(pa, b0), mul(pb, b1)), mul(pc, b2));
        let face = norm(cross(sub(pb, pa), sub(pc, pa)));
        let vn = t.map(|i| {
            let n = mesh.normals[i as usize];
            // Degenerate (or, for computed normals, opposing) normals fall back to the face normal.
            if dot(n, n) < 1e-20 || (!mesh.file_normals && dot(n, face) <= 0.) { face } else { norm(n) }
        });
        let mut n = norm(add(add(mul(vn[0], b0), mul(vn[1], b1)), mul(vn[2], b2)));
        let view_dir = norm(sub(p, cam.eye));
        // Two-sided: shade the side facing the camera.
        if dot(face, view_dir) > 0. {
            n = mul(n, -1.);
        }
        let mat = &mesh.materials[mesh.tri_mat[f.tri as usize].min(mesh.materials.len() as u32 - 1) as usize];
        let (uv, tangent) = match &mesh.uvs {
            Some(uvs) => {
                let [ua, ub, uc] = t.map(|i| uvs[i as usize]);
                let uv = [ua[0] * b0 + ub[0] * b1 + uc[0] * b2, ua[1] * b0 + ub[1] * b1 + uc[1] * b2];
                // Per-triangle tangent from UV derivatives (v points down in image space).
                let (e1, e2) = (sub(pb, pa), sub(pc, pa));
                let (du1, dv1, du2, dv2) = (ub[0] - ua[0], ub[1] - ua[1], uc[0] - ua[0], uc[1] - ua[1]);
                let r = du1 * dv2 - du2 * dv1;
                let tg = if r.abs() > 1e-12 { mul(sub(mul(e1, dv2), mul(e2, dv1)), 1. / r) } else { [1., 0., 0.] };
                let tg = norm(sub(tg, mul(n, dot(n, tg))));
                (uv, tg)
            }
            None => ([0., 0.], norm(cross([0., 1., 0.], n))),
        };
        let s = surface(mat, uv[0], uv[1], n, tangent);
        display(shade(&s, view_dir, &lights, env))
    })
}

// ---------------------------------------------------------------- HDRIs

fn render_hdri(tex: &Texture, view: &View, w: u32, h: u32) -> Vec<V3> {
    let cam = Camera::orbit([0.; 3], 1., view.yaw + 180., -view.pitch, HDRI_FOV_DEG / view.zoom.max(0.2));
    par_rows(w, h, |x, y| {
        let d = cam.ray(x, y, w, h);
        let (u, v) = crate::env::uv_of(d);
        let s = tex.sample(u, v.clamp(0., 0.9999));
        display([s[0], s[1], s[2]])
    })
}

// ---------------------------------------------------------------- materials

struct Surface {
    albedo: V3,
    normal: V3,
    roughness: f32,
    metalness: f32,
    ao: f32,
}

fn surface(m: &Material, u: f32, v: f32, n: V3, tangent: V3) -> Surface {
    let albedo = match &m.color {
        Some(t) => {
            let c = t.sample(u, v);
            mulv([c[0], c[1], c[2]], m.base)
        }
        None => m.base,
    };
    let arm = m.arm.as_ref().map(|t| t.sample(u, v));
    let mut roughness = m.rough_f;
    let mut metalness = m.metal_f;
    let mut ao = 1.;
    if let Some(a) = arm {
        ao = a[0];
        roughness = a[1];
        metalness = a[2];
    }
    if let Some(t) = &m.roughness {
        roughness = t.sample(u, v)[0];
    } else if let Some(t) = &m.gloss {
        roughness = 1. - t.sample(u, v)[0];
    }
    if let Some(t) = &m.metalness {
        metalness = t.sample(u, v)[0];
    }
    if let Some(t) = &m.ao {
        ao = t.sample(u, v)[0];
    }
    let normal = match &m.normal {
        Some(t) => {
            let s = t.sample(u, v);
            let tn = [s[0] * 2. - 1., s[1] * 2. - 1., s[2] * 2. - 1.];
            let b = cross(n, tangent);
            norm(add(add(mul(tangent, tn[0]), mul(b, tn[1])), mul(n, tn[2].max(0.05))))
        }
        None => n,
    };
    Surface { albedo, normal, roughness: roughness.clamp(0.04, 1.), metalness: metalness.clamp(0., 1.), ao }
}

/// GGX/Schlick direct lighting plus image-based diffuse and specular light.
fn shade(s: &Surface, view_dir: V3, lights: &[(V3, f32)], env: &Environment) -> V3 {
    let n = s.normal;
    let vd = mul(view_dir, -1.);
    let nv = dot(n, vd).max(1e-4);
    let f0 = lerp([0.04; 3], s.albedo, s.metalness);
    let diffuse = mul(s.albedo, 1. - s.metalness);
    let a = s.roughness * s.roughness;
    let a2 = a * a;
    let k = (s.roughness + 1.).powi(2) / 8.;
    let mut c = [0.; 3];
    for &(l, intensity) in lights {
        let ld = mul(l, -1.);
        let nl = dot(n, ld);
        if nl <= 0. {
            continue;
        }
        let hv = norm(add(ld, vd));
        let nh = dot(n, hv).max(0.);
        let vh = dot(vd, hv).max(0.);
        let d = a2 / (std::f32::consts::PI * (nh * nh * (a2 - 1.) + 1.).powi(2));
        let g = (nv / (nv * (1. - k) + k)) * (nl / (nl * (1. - k) + k));
        let fw = (1. - vh).powi(5);
        let f = add(mul(f0, 1. - fw), [fw; 3]);
        let spec = mul(f, d * g / (4. * nv * nl).max(1e-4));
        let kd = mul(sub([1.; 3], f), 1. / std::f32::consts::PI);
        let term = add(mulv(kd, diffuse), spec);
        c = add(c, mul(term, nl * intensity * std::f32::consts::PI));
    }
    // Image-based light: SH irradiance plus prefiltered reflection with the
    // analytic split-sum approximation (Karis 2014, mobile variant).
    let r = sub(mul(n, 2. * dot(n, vd)), vd);
    let (c0, c1) = ([-1., -0.0275, -0.572, 0.022], [1., 0.0425, 1.04, -0.04]);
    let rr: [f32; 4] = std::array::from_fn(|i| s.roughness * c0[i] + c1[i]);
    let a004 = (rr[0] * rr[0]).min((-9.28 * nv).exp2()) * rr[0] + rr[1];
    let (sa, sb) = (a004 * -1.04 + rr[2], a004 * 1.04 + rr[3]);
    let spec_ibl = mulv(env.specular(r, s.roughness), add(mul(f0, sa), [sb; 3]));
    let ibl = add(mulv(diffuse, env.diffuse(n)), spec_ibl);
    add(c, mul(ibl, s.ao))
}

fn render_material(m: &Material, env: &Environment, view: &View, w: u32, h: u32) -> Vec<V3> {
    match view.material {
        MaterialView::Sphere => render_sphere(m, env, view, w, h),
        MaterialView::Wall => render_plane(m, env, view, w, h, false),
        MaterialView::Map => render_plane(m, env, view, w, h, true),
    }
}

fn material_lights() -> [(V3, f32); 3] {
    // Key light from F-R3D-MATERIAL; the two fill lights' angles are not
    // recorded, so they sit to the side and behind.
    [(light_dir(-39.68, -46.94), 2.5), (light_dir(-10., 120.), 1.), (light_dir(-60., 200.), 1.)]
}

fn render_sphere(m: &Material, env: &Environment, view: &View, w: u32, h: u32) -> Vec<V3> {
    // The camera is fixed; orbiting spins the sphere so lighting stays put.
    let cam = Camera::look([0., 0., SPHERE_DISTANCE * view.zoom], [0.; 3], FOV_DEG);
    let lights = material_lights();
    let (yr, pr) = (view.yaw.to_radians(), view.pitch.clamp(-89., 89.).to_radians());
    // Rotate world -> object: inverse of pitch (X) then yaw (Y).
    let to_obj = |v: V3| -> V3 {
        let v = [v[0], v[1] * pr.cos() + v[2] * pr.sin(), -v[1] * pr.sin() + v[2] * pr.cos()];
        [v[0] * yr.cos() - v[2] * yr.sin(), v[1], v[0] * yr.sin() + v[2] * yr.cos()]
    };
    let to_world = |v: V3| -> V3 {
        let v = [v[0] * yr.cos() + v[2] * yr.sin(), v[1], -v[0] * yr.sin() + v[2] * yr.cos()];
        [v[0], v[1] * pr.cos() - v[2] * pr.sin(), v[1] * pr.sin() + v[2] * pr.cos()]
    };
    par_rows(w, h, |x, y| {
        let d = cam.ray(x, y, w, h);
        let oc = cam.eye;
        let b = dot(oc, d);
        let disc = b * b - (dot(oc, oc) - SPHERE_RADIUS * SPHERE_RADIUS);
        if disc < 0. {
            return display(background(y, h));
        }
        let t = -b - disc.sqrt();
        let n = norm(add(oc, mul(d, t)));
        let on = to_obj(n);
        let u = 0.5 + on[0].atan2(on[2]) / std::f32::consts::TAU;
        let v = 0.5 - on[1].clamp(-1., 1.).asin() / std::f32::consts::PI;
        let tangent_obj = norm([on[2], 0., -on[0]]);
        let tangent = if dot(tangent_obj, tangent_obj) > 0. { to_world(tangent_obj) } else { [1., 0., 0.] };
        // Two horizontal repeats keep the texel density even-ish.
        let s = surface(m, u * 2., v, n, tangent);
        display(shade(&s, d, &lights, env))
    })
}

fn render_plane(m: &Material, env: &Environment, view: &View, w: u32, h: u32, flat: bool) -> Vec<V3> {
    let (fov, tiles) = if flat { (MAP_FOV_DEG, 3.) } else { (FOV_DEG, 2.) };
    let size = 20.;
    let fit = size / 2. / (fov.to_radians() / 2.).tan();
    let (yaw, pitch) = if flat { (0., 0.) } else { (view.yaw.clamp(-60., 60.), view.pitch.clamp(-60., 60.)) };
    let cam = Camera::orbit([0.; 3], fit * view.zoom, yaw, pitch, fov);
    let lights = material_lights();
    let n = [0., 0., 1.];
    let pan = if flat { [view.yaw / 90., view.pitch / 90.] } else { [0., 0.] };
    par_rows(w, h, |x, y| {
        let d = cam.ray(x, y, w, h);
        if d[2] >= -1e-6 {
            return display(background(y, h));
        }
        let t = -cam.eye[2] / d[2];
        let p = add(cam.eye, mul(d, t));
        if !flat && (p[0].abs() > size / 2. || p[1].abs() > size / 2.) {
            return display(background(y, h));
        }
        let u = p[0] / size * tiles + 0.5 + pan[0];
        let v = -p[1] / size * tiles + 0.5 + pan[1];
        let s = surface(m, u, v, n, [1., 0., 0.]);
        if flat {
            [linear_to_srgb(s.albedo[0]), linear_to_srgb(s.albedo[1]), linear_to_srgb(s.albedo[2])]
        } else {
            display(shade(&s, d, &lights, env))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_png(dir: &Path, name: &str, rgb: [u8; 3]) -> PathBuf {
        let p = dir.join(name);
        image::RgbImage::from_pixel(8, 8, image::Rgb(rgb)).save(&p).unwrap();
        p
    }

    fn model(p: PathBuf) -> PreviewSource {
        PreviewSource::Model(p, MaterialMaps::default())
    }

    #[test]
    fn sphere_draws_material_in_centre() {
        let dir = tempfile::tempdir().unwrap();
        let col = write_png(dir.path(), "m_COL.png", [200, 30, 30]);
        let scene = Scene::load(&PreviewSource::Material(MaterialMaps { color: Some(col), ..Default::default() })).unwrap();
        let img = scene.render(&View::default(), 64, 64, 1);
        let c = img.get_pixel(32, 32);
        assert!(c[0] > c[1] + 40, "centre should be red: {c:?}");
        let corner = img.get_pixel(0, 0);
        assert!(corner[0] < 70 && corner[0].abs_diff(corner[1]) < 5, "corner is background: {corner:?}");
        for v in [MaterialView::Wall, MaterialView::Map] {
            let img = scene.render(&View { material: v, ..Default::default() }, 32, 32, 2);
            assert!(img.get_pixel(16, 16)[0] > 100);
        }
    }

    #[test]
    fn model_is_framed() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("quad.obj");
        std::fs::write(&p, "v -1 -1 0\nv 1 -1 0\nv 1 1 0\nv -1 1 0\nf 1 2 3 4\n").unwrap();
        let scene = Scene::load(&model(p)).unwrap();
        let img = scene.render(&View::default(), 64, 64, 1);
        let centre = img.get_pixel(32, 32)[0];
        assert!(centre > img.get_pixel(1, 1)[0] + 30, "model visible in centre");
        // Rotating 90° shows the quad edge-on: centre column is mostly background.
        let side = scene.render(&View { yaw: 90., ..Default::default() }, 64, 64, 1);
        assert!(side.get_pixel(10, 32)[0] < centre);
    }

    #[test]
    fn obj_file_normals_are_used() {
        // Split vertices with a shared smooth normal: both faces get the same
        // normal, so the crease between them shades evenly.
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("crease.obj");
        std::fs::write(
            &p,
            "v -1 -1 0\nv 0 -1 0.5\nv 0 1 0.5\nv -1 1 0\nv 0 -1 0.5\nv 1 -1 0\nv 1 1 0\nv 0 1 0.5\nvn 0 0 1\n\
             f 1//1 2//1 3//1 4//1\nf 5//1 6//1 7//1 8//1\n",
        )
        .unwrap();
        let scene = Scene::load(&model(p)).unwrap();
        let Kind::Model(m) = &scene.kind else { panic!() };
        assert!(m.file_normals);
        let img = scene.render(&View::default(), 64, 64, 1);
        let (l, r) = (img.get_pixel(24, 32)[0] as i32, img.get_pixel(40, 32)[0] as i32);
        assert!((l - r).abs() <= 8, "both faces shade alike with the file normal: {l} vs {r}");
    }

    #[test]
    fn obj_texture_from_mtl() {
        let dir = tempfile::tempdir().unwrap();
        write_png(dir.path(), "green.png", [20, 200, 20]);
        std::fs::write(dir.path().join("m.mtl"), "newmtl g\nKd 1 1 1\nmap_Kd green.png\n").unwrap();
        let p = dir.path().join("quad.obj");
        std::fs::write(
            &p,
            "mtllib m.mtl\nv -1 -1 0\nv 1 -1 0\nv 1 1 0\nv -1 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nusemtl g\nf 1/1 2/2 3/3 4/4\n",
        )
        .unwrap();
        let img = Scene::load(&model(p.clone())).unwrap().render(&View::default(), 32, 32, 1);
        let c = img.get_pixel(16, 16);
        assert!(c[1] > c[0] + 40, "textured green: {c:?}");
        // Linked asset maps colour a model whose file has no texture.
        let bare = dir.path().join("bare.obj");
        std::fs::write(&bare, "v -1 -1 0\nv 1 -1 0\nv 1 1 0\nv -1 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nf 1/1 2/2 3/3 4/4\n").unwrap();
        let red = write_png(dir.path(), "x_COL.png", [220, 20, 20]);
        let maps = MaterialMaps { color: Some(red), ..Default::default() };
        assert_eq!(MaterialMaps::guess_near(&bare).color, maps.color);
        let img = Scene::load(&PreviewSource::Model(bare, maps)).unwrap().render(&View::default(), 32, 32, 1);
        let c = img.get_pixel(16, 16);
        assert!(c[0] > c[1] + 40, "linked red: {c:?}");
    }

    #[test]
    fn gpu_matches_cpu() {
        if !gpu_available() {
            eprintln!("no GPU adapter; skipped");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let tex = write_png(dir.path(), "green.png", [40, 180, 60]);
        let p = dir.path().join("cube.obj");
        // Textured, two-sided quad pair (front face and a back-facing one).
        std::fs::write(
            &p,
            "v -1 -1 0\nv 1 -1 0\nv 1 1 0\nv -1 1 0\nv -1 -1 -1\nv -1 1 -1\nv 1 1 -1\nv 1 -1 -1\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nvn 0 0 1\nf 1/1/1 2/2/1 3/3/1 4/4/1\nf 5/1 6/2 7/3 8/4\n",
        )
        .unwrap();
        let maps = MaterialMaps { color: Some(tex), ..Default::default() };
        let scene = Scene::load(&PreviewSource::Model(p, maps)).unwrap();
        for view in [View::model_home(), View { yaw: 200., pitch: -20., ..View::model_home() }] {
            let cpu = scene.render(&view, 96, 96, 1);
            let gpu = scene.render_viewer(None, &view, 96, 96, 1);
            let diff: f64 = cpu.pixels().zip(gpu.pixels()).map(|(a, b)| (0..3).map(|i| (a[i] as f64 - b[i] as f64).abs()).sum::<f64>()).sum();
            let mean = diff / (96. * 96. * 3.);
            assert!(mean < 4., "mean channel difference {mean:.2} at {view:?}");
        }
    }
    #[test]
    fn render_in_uses_given_environment() {
        let dir = tempfile::tempdir().unwrap();
        let p = write_png(dir.path(), "sky_COL.png", [255, 255, 255]);
        let scene = Scene::load(&PreviewSource::Material(MaterialMaps { color: Some(p), ..Default::default() })).unwrap();
        let blue = write_png(dir.path(), "blue.png", [10, 40, 255]);
        let env = Environment::from_file(&blue, 1.).unwrap();
        let studio = scene.render(&View::default(), 32, 32, 1);
        let lit = scene.render_in(&env, &View::default(), 32, 32, 1);
        let (s, l) = (studio.get_pixel(16, 16), lit.get_pixel(16, 16));
        let tint = |p: &image::Rgba<u8>| p[2] as i32 - p[0] as i32;
        assert!(tint(l) > tint(s) + 15, "blue-lit {l:?} vs studio {s:?}");
    }
    #[test]
    fn fbx_and_blend_render() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("t.fbx");
        std::fs::write(&f, crate::fbx::tests::binary_triangle()).unwrap();
        let b = dir.path().join("q.blend");
        std::fs::write(&b, crate::blend::tests::quad_blend()).unwrap();
        for p in [f, b] {
            let img = render_model_thumbnail(&p, &MaterialMaps::default(), 48).unwrap();
            let lit = img.pixels().filter(|p| p[0] > 60).count();
            assert!(lit > 50, "{} shows geometry ({lit} lit px)", p.display());
        }
    }

    /// Frame-rate check: `cargo test -p openpoly-preview3d --release fps -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn fps() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sphere.obj");
        let (nu, nv) = (400usize, 200usize);
        let mut s = String::new();
        for j in 0..=nv {
            for i in 0..=nu {
                let (th, ph) = (j as f32 / nv as f32 * std::f32::consts::PI, i as f32 / nu as f32 * std::f32::consts::TAU);
                let (x, y, z) = (th.sin() * ph.cos(), th.cos(), th.sin() * ph.sin());
                s += &format!("v {x} {y} {z}\nvn {x} {y} {z}\n");
            }
        }
        for j in 0..nv {
            for i in 0..nu {
                let a = j * (nu + 1) + i + 1;
                let (b, c, d) = (a + 1, a + nu + 2, a + nu + 1);
                s += &format!("f {a}//{a} {b}//{b} {c}//{c} {d}//{d}\n");
            }
        }
        std::fs::write(&p, s).unwrap();
        let scene = Scene::load(&model(p)).unwrap();
        for (px, ss) in [(256, 1), (512, 1), (512, 2)] {
            let n = 30;
            let t = std::time::Instant::now();
            for k in 0..n {
                scene.render(&View { yaw: k as f32 * 3., ..View::model_home() }, px, px, ss);
            }
            let fps = n as f64 / t.elapsed().as_secs_f64();
            println!("FPS model {px}x{px} ss{ss} tris={}: {fps:.1}", scene.triangles());
        }
        // Same scene and method through the viewer's GPU path (render +
        // readback). The first call uploads the mesh and is not timed.
        if gpu_available() {
            scene.render_viewer(None, &View::model_home(), 64, 64, 1);
            for (px, ss) in [(256, 1), (512, 1), (512, 2)] {
                let n = 30;
                let t = std::time::Instant::now();
                for k in 0..n {
                    scene.render_viewer(None, &View { yaw: k as f32 * 3., ..View::model_home() }, px, px, ss);
                }
                let fps = n as f64 / t.elapsed().as_secs_f64();
                println!("GPU FPS model {px}x{px} ss{ss} tris={}: {fps:.1}", scene.triangles());
            }
        } else {
            println!("GPU FPS: no hardware adapter");
        }
    }

    #[test]
    fn hdri_renders_and_unsupported_model() {
        let dir = tempfile::tempdir().unwrap();
        let p = write_png(dir.path(), "sky.png", [40, 90, 200]);
        let scene = Scene::load(&PreviewSource::Hdri(p)).unwrap();
        let img = scene.render(&View::default(), 16, 16, 1);
        let c = img.get_pixel(8, 8);
        assert!(c[2] > c[0]);
        assert!(matches!(Scene::load(&model("x.3ds".into())), Err(Preview3dError::Unsupported(_))));
    }
}
