//! Model statistics for the details panel, and the CPU preview renderer
//! (`render`) for models, materials and HDRIs. The original renders with
//! render3d.dll (Qt Quick 3D + assimp/ufbx); OpenPoly reads glTF/GLB,
//! OBJ (+MTL), FBX (binary and ASCII, `fbx.rs`) and BLEND (`blend.rs`) in
//! pure Rust. Other model formats (3DS, C4D, MAX, USD, ...) return
//! `Preview3dError::Unsupported`.
use std::path::Path;
use thiserror::Error;

pub mod blend;
pub mod env;
pub mod fbx;
pub mod model;
pub mod render;
pub use env::Environment;
pub use model::MODEL_EXTENSIONS;
pub use render::{
    IDLE_SPIN_DEG_PER_SEC, MaterialMaps, gpu_available, MaterialView, PreviewSource, Scene, View, render_model_thumbnail,
};

#[derive(Debug, Clone, PartialEq)]
pub struct Bounds {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelInfo {
    pub meshes: usize,
    pub vertices: usize,
    pub triangles: usize,
    pub materials: usize,
    pub bounds: Option<Bounds>,
}

#[derive(Debug, Error)]
pub enum Preview3dError {
    #[error("{0} files are not supported yet")]
    Unsupported(String),
    #[error("could not read the model: {0}")]
    Load(String),
}

fn grow(b: &mut Option<Bounds>, p: [f32; 3]) {
    match b {
        None => *b = Some(Bounds { min: p, max: p }),
        Some(b) => {
            for i in 0..3 {
                b.min[i] = b.min[i].min(p[i]);
                b.max[i] = b.max[i].max(p[i]);
            }
        }
    }
}

/// Reads mesh statistics of a model file.
pub fn load_model(path: &Path) -> Result<ModelInfo, Preview3dError> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "gltf" | "glb" => load_gltf(path),
        "obj" => load_obj(path),
        "fbx" | "blend" => {
            let m = model::load(path)?;
            let bounds = m.bounds().map(|(min, max)| Bounds { min, max });
            Ok(ModelInfo {
                meshes: m.meshes,
                vertices: m.file_vertices,
                triangles: m.triangles.len(),
                // The loaders append one default material.
                materials: m.materials.len().saturating_sub(1),
                bounds,
            })
        }
        "" => Err(Preview3dError::Unsupported("Extensionless".into())),
        other => Err(Preview3dError::Unsupported(other.to_ascii_uppercase())),
    }
}

fn load_gltf(path: &Path) -> Result<ModelInfo, Preview3dError> {
    let (doc, buffers, _) = gltf::import(path).map_err(|e| Preview3dError::Load(e.to_string()))?;
    let mut info = ModelInfo { meshes: doc.meshes().len(), vertices: 0, triangles: 0, materials: doc.materials().len(), bounds: None };
    for mesh in doc.meshes() {
        for prim in mesh.primitives() {
            let reader = prim.reader(|b| buffers.get(b.index()).map(|d| &d.0[..]));
            let mut count = 0;
            if let Some(pos) = reader.read_positions() {
                for p in pos {
                    grow(&mut info.bounds, p);
                    count += 1;
                }
            }
            info.vertices += count;
            if prim.mode() == gltf::mesh::Mode::Triangles {
                info.triangles += match reader.read_indices() {
                    Some(i) => i.into_u32().count() / 3,
                    None => count / 3,
                };
            }
        }
    }
    Ok(info)
}

fn load_obj(path: &Path) -> Result<ModelInfo, Preview3dError> {
    let opts = tobj::LoadOptions { triangulate: true, single_index: true, ..Default::default() };
    let (models, materials) = tobj::load_obj(path, &opts).map_err(|e| Preview3dError::Load(e.to_string()))?;
    let mut info = ModelInfo {
        meshes: models.len(),
        vertices: 0,
        triangles: 0,
        materials: materials.map(|m| m.len()).unwrap_or(0),
        bounds: None,
    };
    for m in &models {
        let pos = &m.mesh.positions;
        info.vertices += pos.len() / 3;
        info.triangles += m.mesh.indices.len() / 3;
        for p in pos.chunks_exact(3) {
            grow(&mut info.bounds, [p[0], p[1], p[2]]);
        }
    }
    if info.vertices == 0 {
        return Err(Preview3dError::Load("no geometry".into()));
    }
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gltf_triangle() {
        // 3 float3 positions = 36 bytes.
        let mut bytes = Vec::new();
        for v in [0f32, 0., 0., 1., 0., 0., 0., 1., 0.] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        const B64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut enc = String::new();
        for c in bytes.chunks(3) {
            let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
            for i in 0..4 {
                if i <= c.len() {
                    enc.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
                } else {
                    enc.push('=');
                }
            }
        }
        let json = format!(
            r#"{{"asset":{{"version":"2.0"}},"scenes":[{{"nodes":[0]}}],"nodes":[{{"mesh":0}}],
            "meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}}}}]}}],
            "buffers":[{{"byteLength":36,"uri":"data:application/octet-stream;base64,{enc}"}}],
            "bufferViews":[{{"buffer":0,"byteLength":36}}],
            "accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}}]}}"#
        );
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("tri.gltf");
        std::fs::write(&p, json).unwrap();
        let info = load_model(&p).unwrap();
        assert_eq!(info.meshes, 1);
        assert_eq!(info.vertices, 3);
        assert_eq!(info.triangles, 1);
        assert_eq!(info.bounds.unwrap().max, [1., 1., 0.]);
    }

    #[test]
    fn obj_triangle() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("tri.obj");
        std::fs::write(&p, "o tri\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
        let info = load_model(&p).unwrap();
        assert_eq!(info.meshes, 1);
        assert_eq!(info.vertices, 3);
        assert_eq!(info.triangles, 1);
    }

    #[test]
    fn bad_and_unsupported() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("bad.gltf");
        std::fs::write(&p, "not json").unwrap();
        assert!(matches!(load_model(&p), Err(Preview3dError::Load(_))));
        assert!(matches!(load_model(Path::new("x.3ds")), Err(Preview3dError::Unsupported(_))));
        let fbx = dir.path().join("bad.fbx");
        std::fs::write(&fbx, "garbage").unwrap();
        assert!(matches!(load_model(&fbx), Err(Preview3dError::Load(_))));
    }
    #[test]
    fn fbx_and_blend_stats() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("quad.fbx");
        std::fs::write(&p, fbx::tests::ASCII_CUBE_FACE).unwrap();
        let info = load_model(&p).unwrap();
        assert_eq!((info.meshes, info.vertices, info.triangles, info.materials), (1, 4, 2, 1));
        let p = dir.path().join("quad.blend");
        std::fs::write(&p, blend::tests::quad_blend()).unwrap();
        let info = load_model(&p).unwrap();
        assert_eq!((info.meshes, info.vertices, info.triangles), (1, 4, 2));
    }
}
