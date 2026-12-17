//! Image-based lighting from an equirectangular environment.
//!
//! The original lights models and materials with a studio HDRI light probe
//! (`RenderStage.qml`: `lightProbe`, `probeExposure: 0.3`). That HDRI is a
//! bundled resource of the original and is not redistributable, so the
//! default environment here is a procedural studio (graded walls and floor
//! plus two soft boxes). Any HDR/EXR panorama can be used instead
//! (`Environment::from_file`).
//!
//! Diffuse light comes from a 9-coefficient spherical-harmonics projection;
//! specular reflections sample the panorama at three blur levels chosen by
//! roughness.
use crate::Preview3dError;
use std::path::Path;

pub(crate) type V3 = [f32; 3];

/// Equirectangular RGB image in linear light.
pub(crate) struct Pano {
    pub(crate) w: usize,
    pub(crate) h: usize,
    pub(crate) px: Vec<V3>,
}

impl Pano {
    fn from_fn(w: usize, h: usize, f: impl Fn(V3) -> V3) -> Self {
        let mut px = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                px.push(f(dir_of(x, y, w, h)));
            }
        }
        Self { w, h, px }
    }

    fn sample(&self, d: V3) -> V3 {
        let (u, v) = uv_of(d);
        let x = u * self.w as f32 - 0.5;
        let y = (v * self.h as f32 - 0.5).clamp(0., self.h as f32 - 1.);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let xi = |i: f32| (i as i64).rem_euclid(self.w as i64) as usize;
        let (x0i, x1i) = (xi(x0), xi(x0 + 1.));
        let (y0i, y1i) = (y0 as usize, (y0 as usize + 1).min(self.h - 1));
        let g = |x: usize, y: usize| self.px[y * self.w + x];
        let mut o = [0.; 3];
        for (c, o) in o.iter_mut().enumerate() {
            let a = g(x0i, y0i)[c] * (1. - fx) + g(x1i, y0i)[c] * fx;
            let b = g(x0i, y1i)[c] * (1. - fx) + g(x1i, y1i)[c] * fx;
            *o = a * (1. - fy) + b * fy;
        }
        o
    }

    /// Box-downsamples by an integer factor.
    fn downsample(&self, f: usize) -> Self {
        let (w, h) = ((self.w / f).max(1), (self.h / f).max(1));
        let mut px = vec![[0.; 3]; w * h];
        for y in 0..h {
            for x in 0..w {
                let mut s = [0.; 3];
                for sy in 0..f {
                    for sx in 0..f {
                        let p = self.px[(y * f + sy).min(self.h - 1) * self.w + (x * f + sx).min(self.w - 1)];
                        s = [s[0] + p[0], s[1] + p[1], s[2] + p[2]];
                    }
                }
                let n = (f * f) as f32;
                px[y * w + x] = [s[0] / n, s[1] / n, s[2] / n];
            }
        }
        Self { w, h, px }
    }

    /// Convolves with a normalised Phong lobe `cos^power` around each texel's direction.
    fn blur(&self, power: f32) -> Self {
        let dirs: Vec<(V3, f32)> = (0..self.h)
            .flat_map(|y| (0..self.w).map(move |x| (x, y)))
            .map(|(x, y)| {
                let d = dir_of(x, y, self.w, self.h);
                let solid = (std::f32::consts::PI * (y as f32 + 0.5) / self.h as f32).sin();
                (d, solid)
            })
            .collect();
        let mut px = Vec::with_capacity(self.px.len());
        for &(d, _) in &dirs {
            let mut s = [0.; 3];
            let mut wsum = 0.;
            for (i, &(e, solid)) in dirs.iter().enumerate() {
                let c = d[0] * e[0] + d[1] * e[1] + d[2] * e[2];
                if c <= 0. {
                    continue;
                }
                let wgt = c.powf(power) * solid;
                let p = self.px[i];
                s = [s[0] + p[0] * wgt, s[1] + p[1] * wgt, s[2] + p[2] * wgt];
                wsum += wgt;
            }
            px.push(if wsum > 0. { [s[0] / wsum, s[1] / wsum, s[2] / wsum] } else { [0.; 3] });
        }
        Self { w: self.w, h: self.h, px }
    }
}

/// Direction of texel centre (x, y); +Y up, u = 0.5 looks down -Z.
fn dir_of(x: usize, y: usize, w: usize, h: usize) -> V3 {
    let u = (x as f32 + 0.5) / w as f32;
    let v = (y as f32 + 0.5) / h as f32;
    let phi = (u - 0.5) * std::f32::consts::TAU;
    let theta = (0.5 - v) * std::f32::consts::PI;
    [theta.cos() * phi.sin(), theta.sin(), -theta.cos() * phi.cos()]
}

pub(crate) fn uv_of(d: V3) -> (f32, f32) {
    let u = 0.5 + d[0].atan2(-d[2]) / std::f32::consts::TAU;
    let v = 0.5 - d[1].clamp(-1., 1.).asin() / std::f32::consts::PI;
    (u, v)
}

pub struct Environment {
    pub(crate) sh: [V3; 9],
    pub(crate) sharp: Pano,
    pub(crate) mid: Pano,
    pub(crate) rough: Pano,
    /// The panoramas uploaded for the GPU model renderer (on first use).
    pub(crate) gpu: std::sync::OnceLock<crate::render::GpuEnv>,
    /// Multiplier on all environment light (the original's probe exposure).
    pub exposure: f32,
}

fn smooth(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

fn studio(d: V3) -> V3 {
    // Walls fade from a mid grey at the horizon to a brighter ceiling; the
    // floor is darker. Two soft boxes (key front-right, rim back-left).
    let y = d[1];
    let wall = if y >= 0. { 2.2 + 1.6 * y } else { 2.2 - 1.6 * (-y).sqrt() };
    let mut c = [wall; 3];
    let boxes: [(V3, f32, f32); 2] = [([0.55, 0.62, 0.56], 0.93, 22.), ([-0.6, 0.35, -0.72], 0.96, 9.)];
    for (axis, cos_r, power) in boxes {
        let l = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
        let c0 = (d[0] * axis[0] + d[1] * axis[1] + d[2] * axis[2]) / l;
        let k = smooth(cos_r - 0.02, cos_r + 0.01, c0) * power;
        c = [c[0] + k, c[1] + k, c[2] + k * 0.97];
    }
    c
}

impl Environment {
    /// Procedural studio environment (default lighting).
    pub fn studio() -> Self {
        Self::from_pano(Pano::from_fn(256, 128, studio), 0.3)
    }

    /// Lights with an HDR/EXR (or LDR) panorama.
    pub fn from_file(path: &Path, exposure: f32) -> Result<Self, Preview3dError> {
        let img = image::open(path).map_err(|e| Preview3dError::Load(format!("{}: {e}", path.display())))?;
        let img = img.resize_exact(256, 128, image::imageops::FilterType::Triangle).to_rgb32f();
        let hdr = matches!(
            path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(),
            Some("hdr" | "exr")
        );
        let lin = |c: f32| if hdr { c } else if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
        let px = img.pixels().map(|p| [lin(p[0]), lin(p[1]), lin(p[2])]).collect();
        Ok(Self::from_pano(Pano { w: 256, h: 128, px }, exposure))
    }

    fn from_pano(sharp: Pano, exposure: f32) -> Self {
        let small = sharp.downsample(4); // 64x32
        let mid = small.blur(24.);
        let rough = small.downsample(2).blur(3.);
        // SH projection (Ramamoorthi & Hanrahan).
        let mut sh = [[0.; 3]; 9];
        let mut wsum = 0.;
        for y in 0..small.h {
            for x in 0..small.w {
                let d = dir_of(x, y, small.w, small.h);
                let solid = (std::f32::consts::PI * (y as f32 + 0.5) / small.h as f32).sin();
                let b = basis(d);
                let c = small.px[y * small.w + x];
                for i in 0..9 {
                    for k in 0..3 {
                        sh[i][k] += c[k] * b[i] * solid;
                    }
                }
                wsum += solid;
            }
        }
        let norm = 4. * std::f32::consts::PI / wsum;
        for s in sh.iter_mut() {
            for k in s.iter_mut() {
                *k *= norm;
            }
        }
        Self { sh, sharp, mid, rough, exposure, gpu: Default::default() }
    }

    /// Diffuse irradiance divided by pi (so `albedo * diffuse(n)` is the
    /// outgoing radiance of a Lambertian surface), times exposure.
    pub fn diffuse(&self, n: V3) -> V3 {
        const A: [f32; 9] = [3.141593, 2.094395, 2.094395, 2.094395, 0.785398, 0.785398, 0.785398, 0.785398, 0.785398];
        let b = basis(n);
        let mut e = [0.; 3];
        for i in 0..9 {
            for k in 0..3 {
                e[k] += A[i] * self.sh[i][k] * b[i];
            }
        }
        let s = self.exposure / std::f32::consts::PI;
        [e[0].max(0.) * s, e[1].max(0.) * s, e[2].max(0.) * s]
    }

    /// Prefiltered radiance along reflection direction `r`, times exposure.
    pub fn specular(&self, r: V3, roughness: f32) -> V3 {
        let t = roughness.clamp(0., 1.);
        let c = if t < 0.35 {
            let k = t / 0.35;
            lerp(self.sharp.sample(r), self.mid.sample(r), k)
        } else {
            let k = ((t - 0.35) / 0.65).min(1.);
            lerp(self.mid.sample(r), self.rough.sample(r), k)
        };
        [c[0] * self.exposure, c[1] * self.exposure, c[2] * self.exposure]
    }
}

fn lerp(a: V3, b: V3, t: f32) -> V3 {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

fn basis(d: V3) -> [f32; 9] {
    let (x, y, z) = (d[0], d[1], d[2]);
    [
        0.282095,
        0.488603 * y,
        0.488603 * z,
        0.488603 * x,
        1.092548 * x * y,
        1.092548 * y * z,
        0.315392 * (3. * z * z - 1.),
        1.092548 * x * z,
        0.546274 * (x * x - y * y),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uniform_environment_gives_uniform_light() {
        let env = Environment::from_pano(Pano::from_fn(64, 32, |_| [2.; 3]), 1.);
        for n in [[0., 1., 0.], [1., 0., 0.], [0., 0., -1.]] {
            let d = env.diffuse(n);
            assert!((d[0] - 2.).abs() < 0.1, "{d:?}");
            assert!((env.specular(n, 0.5)[1] - 2.).abs() < 0.1);
        }
    }

    #[test]
    fn studio_is_brighter_from_above() {
        let env = Environment::studio();
        assert!(env.diffuse([0., 1., 0.])[0] > env.diffuse([0., -1., 0.])[0]);
    }
}
