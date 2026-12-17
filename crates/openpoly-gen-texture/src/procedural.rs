//! Offline backend: seamless procedural PBR maps seeded from the prompt.
//! Keyword hints pick a pattern (brick, tile, wood, metal, else noise) and a palette.
use crate::{GenError, Generator, JobOutput, JobState, JobStatus, MapType, ModelInfo, Result, TextureRequest};
use image::{ImageBuffer, Luma, Rgb};
use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Default)]
pub struct ProceduralBackend {
    jobs: Mutex<HashMap<String, (TextureRequest, u64)>>,
}
impl ProceduralBackend {
    pub fn new() -> Self {
        Self::default()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Pattern {
    Brick,
    Tile,
    Wood,
    Metal,
    Noise,
}

fn hash(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}
fn h2(x: i64, y: i64, seed: u64) -> f32 {
    let mut h = seed ^ (x as u64).wrapping_mul(0x9E3779B97F4A7C15) ^ (y as u64).wrapping_mul(0xC2B2AE3D27D4EB4F);
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51afd7ed558ccd);
    h ^= h >> 33;
    (h & 0xffffff) as f32 / 16777215.0
}
/// Tileable value noise with `p` cells per side.
fn vnoise(u: f32, v: f32, p: i64, seed: u64) -> f32 {
    let (x, y) = (u * p as f32, v * p as f32);
    let (xi, yi) = (x.floor() as i64, y.floor() as i64);
    let (fx, fy) = (x - xi as f32, y - yi as f32);
    let s = |t: f32| t * t * (3. - 2. * t);
    let g = |a: i64, b: i64| h2(a.rem_euclid(p), b.rem_euclid(p), seed);
    let a = g(xi, yi) + (g(xi + 1, yi) - g(xi, yi)) * s(fx);
    let b = g(xi, yi + 1) + (g(xi + 1, yi + 1) - g(xi, yi + 1)) * s(fx);
    a + (b - a) * s(fy)
}
fn fbm(u: f32, v: f32, seed: u64) -> f32 {
    let mut t = 0.;
    let mut amp = 0.5;
    let mut p = 4;
    for o in 0..5 {
        t += amp * vnoise(u, v, p, seed.wrapping_add(o));
        amp *= 0.5;
        p *= 2;
    }
    t / 0.97
}

struct Maps {
    height: Vec<f32>,
    color: Vec<[f32; 3]>,
    rough: Vec<f32>,
    metal: f32,
}

fn palette(prompt: &str, seed: u64) -> ([f32; 3], [f32; 3]) {
    let named: &[(&str, [f32; 3])] = &[
        ("red", [0.62, 0.2, 0.15]),
        ("brick", [0.6, 0.27, 0.18]),
        ("green", [0.25, 0.45, 0.2]),
        ("moss", [0.3, 0.42, 0.18]),
        ("blue", [0.2, 0.3, 0.6]),
        ("wood", [0.5, 0.33, 0.18]),
        ("oak", [0.55, 0.4, 0.24]),
        ("sand", [0.76, 0.68, 0.5]),
        ("white", [0.85, 0.85, 0.82]),
        ("marble", [0.88, 0.87, 0.85]),
        ("black", [0.08, 0.08, 0.09]),
        ("gold", [0.83, 0.65, 0.25]),
        ("rust", [0.5, 0.25, 0.1]),
        ("copper", [0.72, 0.42, 0.28]),
        ("metal", [0.6, 0.6, 0.62]),
        ("steel", [0.55, 0.56, 0.58]),
        ("concrete", [0.5, 0.5, 0.48]),
        ("stone", [0.45, 0.44, 0.42]),
        ("grass", [0.28, 0.5, 0.18]),
        ("dirt", [0.35, 0.26, 0.18]),
    ];
    let base = named
        .iter()
        .find(|(k, _)| prompt.contains(k))
        .map(|(_, c)| *c)
        .unwrap_or([h2(1, 0, seed) * 0.6 + 0.2, h2(2, 0, seed) * 0.6 + 0.2, h2(3, 0, seed) * 0.6 + 0.2]);
    let mortar = if prompt.contains("tile") { [0.8, 0.8, 0.78] } else { [0.62, 0.6, 0.56] };
    (base, mortar)
}

fn build(req: &TextureRequest, size: u32, variant: u32) -> Maps {
    let prompt = req.prompt.clone().unwrap_or_default().to_lowercase();
    let seed = hash(&prompt).wrapping_add(variant as u64 * 7919);
    let pat = if prompt.contains("brick") {
        Pattern::Brick
    } else if prompt.contains("tile") {
        Pattern::Tile
    } else if prompt.contains("wood") || prompt.contains("plank") || prompt.contains("oak") {
        Pattern::Wood
    } else if ["metal", "steel", "gold", "copper", "iron"].iter().any(|k| prompt.contains(k)) {
        Pattern::Metal
    } else {
        Pattern::Noise
    };
    let (base, mortar) = palette(&prompt, seed);
    let n = (size * size) as usize;
    let mut m = Maps {
        height: vec![0.; n],
        color: vec![[0.; 3]; n],
        rough: vec![0.; n],
        metal: if pat == Pattern::Metal { 1. } else { 0. },
    };
    for y in 0..size {
        for x in 0..size {
            let (u, v) = (x as f32 / size as f32, y as f32 / size as f32);
            let f = fbm(u, v, seed);
            let (mut h, mut c, mut r);
            match pat {
                Pattern::Brick | Pattern::Tile => {
                    let (cols, rows) = if pat == Pattern::Brick { (4., 8.) } else { (6., 6.) };
                    let row = (v * rows).floor();
                    let off = if pat == Pattern::Brick && row as i64 % 2 == 1 { 0.5 } else { 0. };
                    let bu = (u * cols + off).rem_euclid(cols);
                    let (fx, fy) = (bu.fract(), (v * rows).fract());
                    let gap = 0.05;
                    let d = fx.min(1. - fx).min((fy.min(1. - fy)) * cols / rows * 1.0);
                    let edge = (d / gap).clamp(0., 1.);
                    let tint = h2(bu.floor() as i64, row as i64, seed) * 0.25 - 0.12;
                    h = edge * (0.75 + 0.25 * f);
                    let b = [base[0] + tint, base[1] + tint * 0.8, base[2] + tint * 0.6];
                    c = [0, 1, 2].map(|i| mortar[i] + (b[i] * (0.8 + 0.4 * f) - mortar[i]) * edge);
                    r = 0.9 - 0.25 * edge * if pat == Pattern::Tile { 1.5 } else { 0.5 };
                }
                Pattern::Wood => {
                    let plank = (u * 5.).floor();
                    let grain = ((v * 40. + fbm(u * 0.5, v, seed) * 12. + plank * 3.).sin() * 0.5 + 0.5) * 0.6 + f * 0.4;
                    let edge = ((u * 5.).fract().min(1. - (u * 5.).fract()) / 0.02).clamp(0., 1.);
                    h = grain * 0.5 * edge + 0.5 * edge;
                    c = base.map(|b| b * (0.65 + 0.5 * grain) * (0.4 + 0.6 * edge));
                    r = 0.6 + 0.2 * grain;
                }
                Pattern::Metal => {
                    let scratch = vnoise(u * 0.05, v, 128, seed);
                    h = 0.5 + 0.1 * f;
                    c = base.map(|b| b * (0.85 + 0.2 * f));
                    r = 0.25 + 0.3 * f + 0.2 * scratch;
                }
                Pattern::Noise => {
                    h = f;
                    c = base.map(|b| b * (0.6 + 0.6 * f));
                    r = 0.7 + 0.25 * (1. - f);
                }
            }
            h = h.clamp(0., 1.);
            c = c.map(|v| v.clamp(0., 1.));
            r = r.clamp(0.02, 1.);
            let i = (y * size + x) as usize;
            m.height[i] = h;
            m.color[i] = c;
            m.rough[i] = r;
        }
    }
    m
}

fn png<P: image::Pixel<Subpixel = u8> + image::PixelWithColorType>(img: ImageBuffer<P, Vec<u8>>) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).expect("png encode");
    out.into_inner()
}

fn render(map: MapType, m: &Maps, s: u32) -> Vec<u8> {
    let at = |x: i64, y: i64| m.height[(y.rem_euclid(s as i64) as u32 * s + x.rem_euclid(s as i64) as u32) as usize];
    let b = |v: f32| (v.clamp(0., 1.) * 255.) as u8;
    match map {
        MapType::Basecolor => {
            png(ImageBuffer::from_fn(s, s, |x, y| Rgb(m.color[(y * s + x) as usize].map(|c| b(c.powf(1. / 2.2) * 0.9 + c * 0.1)))))
        }
        MapType::Normal => png(ImageBuffer::from_fn(s, s, |x, y| {
            let (x, y) = (x as i64, y as i64);
            let k = s as f32 / 128.;
            let dx = (at(x + 1, y) - at(x - 1, y)) * k;
            let dy = (at(x, y + 1) - at(x, y - 1)) * k;
            let l = (dx * dx + dy * dy + 1.).sqrt();
            Rgb([b((-dx / l) * 0.5 + 0.5), b((dy / l) * 0.5 + 0.5), b((1. / l) * 0.5 + 0.5)])
        })),
        MapType::Roughness => png(ImageBuffer::from_fn(s, s, |x, y| Luma([b(m.rough[(y * s + x) as usize])]))),
        MapType::Metalness => png(ImageBuffer::from_fn(s, s, |_, _| Luma([b(m.metal)]))),
        MapType::Height => png(ImageBuffer::from_fn(s, s, |x, y| Luma([b(m.height[(y * s + x) as usize])]))),
        MapType::Ao => png(ImageBuffer::from_fn(s, s, |x, y| {
            let (x, y) = (x as i64, y as i64);
            let h = at(x, y);
            let r = (s / 128).max(2) as i64;
            let avg = (at(x + r, y) + at(x - r, y) + at(x, y + r) + at(x, y - r)) / 4.;
            Luma([b(1. - (avg - h).max(0.) * 2.5)])
        })),
    }
}

impl Generator for ProceduralBackend {
    fn name(&self) -> &str {
        "Local (procedural)"
    }
    fn models(&self) -> Result<Vec<ModelInfo>> {
        Ok(vec![ModelInfo { id: "procedural-v1".into(), name: "Procedural PBR (offline)".into() }])
    }
    fn submit(&self, req: &TextureRequest) -> Result<String> {
        if req.prompt.as_deref().unwrap_or("").trim().is_empty() && req.image.is_none() {
            return Err(GenError::Invalid("prompt or image required".into()));
        }
        let mut jobs = self.jobs.lock().unwrap();
        let id = format!("local-{}", jobs.len() + 1);
        jobs.insert(id.clone(), (req.clone(), 0));
        Ok(id)
    }
    fn poll(&self, job_id: &str) -> Result<JobStatus> {
        let jobs = self.jobs.lock().unwrap();
        let (req, _) = jobs.get(job_id).ok_or(GenError::Invalid(format!("unknown job {job_id}")))?;
        let maps = req.maps.clone().unwrap_or(MapType::PBR.to_vec());
        let outputs = (0..req.count.max(1))
            .flat_map(|v| maps.iter().map(move |m| JobOutput { map_type: *m, variant: v, source: format!("{job_id}/{}/{v}", m.wire()) }))
            .collect();
        Ok(JobStatus { job_id: job_id.into(), state: JobState::Succeeded, outputs, error: None })
    }
    fn fetch(&self, output: &JobOutput) -> Result<Vec<u8>> {
        let job_id = output.source.split('/').next().unwrap_or("");
        let req = self.jobs.lock().unwrap().get(job_id).map(|j| j.0.clone()).ok_or(GenError::Invalid("unknown job".into()))?;
        let size = req.pixels().min(2048);
        let mut req = req;
        if let Some(img) = &req.image
            && req.prompt.is_none()
        {
            req.prompt = Some(img.clone());
        }
        let m = build(&req, size, output.variant);
        Ok(render(output.map_type, &m, size))
    }
}
