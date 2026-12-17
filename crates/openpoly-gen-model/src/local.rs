//! Offline backend: builds a procedural OBJ mesh chosen from prompt keywords
//! (sphere, cylinder, cone, torus, box; default a rounded "blob" seeded by the prompt).
//! Works with no network and no model weights.

use crate::{GenError, JobState, JobStatus, ModelBackend, ModelRequest, Output, Result};
use std::f32::consts::TAU;
use std::fmt::Write;
use std::path::Path;

pub struct LocalProcedural;

impl ModelBackend for LocalProcedural {
    fn name(&self) -> &str {
        "Local (procedural)"
    }
    fn submit(&self, req: &ModelRequest) -> Result<String> {
        let p = req.prompt.clone().unwrap_or_default().to_lowercase();
        let shape = ["sphere", "ball", "cylinder", "barrel", "can", "cone", "torus", "ring", "donut", "box", "cube", "crate"]
            .into_iter()
            .find(|k| p.contains(k))
            .unwrap_or("blob");
        let seed = p.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
        Ok(format!("local:{shape}:{seed}"))
    }
    fn poll(&self, job_id: &str) -> Result<JobState> {
        if !job_id.starts_with("local:") {
            return Err(GenError::Invalid(format!("unknown job {job_id}")));
        }
        Ok(JobState { status: JobStatus::Succeeded, error: None, outputs: vec![Output { location: job_id.into(), ext: "obj".into() }] })
    }
    fn fetch(&self, out: &Output, dest: &Path) -> Result<()> {
        let mut parts = out.location.split(':').skip(1);
        let shape = parts.next().unwrap_or("blob");
        let seed: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        std::fs::write(dest, mesh_obj(shape, seed))?;
        Ok(())
    }
}

/// Parametric (u,v) surface as an OBJ grid with normals.
fn mesh_obj(shape: &str, seed: u32) -> String {
    let (nu, nv) = (48usize, 24usize);
    let wob = |i: u32| ((seed >> (i * 4)) & 15) as f32 / 15.0;
    let (a, b, c) = (wob(0), wob(1), wob(2));
    let point = |u: f32, v: f32| -> [f32; 3] {
        let (th, ph) = (u * TAU, v * std::f32::consts::PI);
        match shape {
            "cylinder" | "barrel" | "can" => {
                let bulge = if shape == "barrel" { 1.0 + 0.15 * (ph).sin() } else { 1.0 };
                [0.5 * bulge * th.cos(), v - 0.5, 0.5 * bulge * th.sin()]
            }
            "cone" => [0.5 * (1.0 - v) * th.cos(), v - 0.5, 0.5 * (1.0 - v) * th.sin()],
            "torus" | "ring" | "donut" => {
                let r = 0.4 + 0.15 * (v * TAU).cos();
                [r * th.cos(), 0.15 * (v * TAU).sin(), r * th.sin()]
            }
            "box" | "cube" | "crate" => {
                let s = [ph.sin() * th.cos(), ph.cos(), ph.sin() * th.sin()];
                let m = s.iter().fold(0f32, |m, x| m.max(x.abs())).max(1e-4);
                [0.5 * s[0] / m, 0.5 * s[1] / m, 0.5 * s[2] / m]
            }
            "sphere" | "ball" => [0.5 * ph.sin() * th.cos(), 0.5 * ph.cos(), 0.5 * ph.sin() * th.sin()],
            _ => {
                let r = 0.5 * (1.0 + 0.12 * (3.0 * th + a * 6.0).sin() * (2.0 * ph + b * 6.0).sin() + 0.08 * (5.0 * ph + c * 6.0).cos());
                [r * ph.sin() * th.cos(), r * ph.cos(), r * ph.sin() * th.sin()]
            }
        }
    };
    let mut s = String::from("# OpenPoly procedural model\no generated\n");
    let mut pts = Vec::new();
    for j in 0..=nv {
        for i in 0..=nu {
            let p = point(i as f32 / nu as f32, j as f32 / nv as f32);
            let _ = writeln!(s, "v {:.5} {:.5} {:.5}", p[0], p[1], p[2]);
            let _ = writeln!(s, "vt {:.5} {:.5}", i as f32 / nu as f32, 1.0 - j as f32 / nv as f32);
            pts.push(p);
        }
    }
    let w = nu + 1;
    for j in 0..nv {
        for i in 0..nu {
            let (a, b, c, d) = (j * w + i + 1, j * w + i + 2, (j + 1) * w + i + 2, (j + 1) * w + i + 1);
            let _ = writeln!(s, "f {a}/{a} {b}/{b} {c}/{c} {d}/{d}");
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generate;
    use std::time::Duration;

    #[test]
    fn local_writes_obj_asset() {
        let dir = std::env::temp_dir().join(format!("opx-genmodel-local-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let req = ModelRequest { prompt: Some("wooden barrel".into()), ..Default::default() };
        let g = generate(&LocalProcedural, &req, &dir, Duration::from_secs(1), Duration::ZERO).unwrap();
        let g2 = generate(&LocalProcedural, &req, &dir, Duration::from_secs(1), Duration::ZERO).unwrap();
        assert_eq!(g2.asset_dir, dir.join("WoodenBarrel_2"));
        let txt = std::fs::read_to_string(&g.model_path).unwrap();
        assert_eq!(txt.lines().filter(|l| l.starts_with("f ")).count(), 48 * 24);
        assert!(tobj_like_ok(&txt));
    }

    fn tobj_like_ok(t: &str) -> bool {
        let nv = t.lines().filter(|l| l.starts_with("v ")).count();
        t.lines().filter(|l| l.starts_with("f ")).all(|l| l.split_whitespace().skip(1).all(|i| i.split('/').next().unwrap().parse::<usize>().unwrap() <= nv))
    }
}
