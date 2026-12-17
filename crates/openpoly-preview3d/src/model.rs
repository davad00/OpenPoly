//! Format-independent model data (geometry, file normals, UVs, materials)
//! read from glTF/GLB, OBJ, FBX and BLEND files.
use crate::{Preview3dError, fbx, blend};
use std::path::{Path, PathBuf};

pub type V3 = [f32; 3];

/// Where a texture comes from.
pub enum TexSrc {
    File(PathBuf),
    /// Embedded image (glTF buffers, FBX embedded content).
    Image(image::DynamicImage),
}

pub struct MatDesc {
    /// Linear base colour factor (RGBA).
    pub base: [f32; 4],
    pub color: Option<TexSrc>,
    pub normal: Option<TexSrc>,
    pub roughness: f32,
    pub metalness: f32,
}

impl Default for MatDesc {
    fn default() -> Self {
        Self { base: [0.8, 0.8, 0.8, 1.], color: None, normal: None, roughness: 0.6, metalness: 0. }
    }
}

/// Triangulated geometry in world space, +Y up.
#[derive(Default)]
pub struct ModelData {
    pub positions: Vec<V3>,
    /// Per-vertex normals from the file, when it has them.
    pub normals: Option<Vec<V3>>,
    /// Per-vertex UVs in image space (v = 0 is the top row).
    pub uvs: Option<Vec<[f32; 2]>>,
    pub triangles: Vec<[u32; 3]>,
    /// Material index per triangle.
    pub tri_mat: Vec<u32>,
    pub materials: Vec<MatDesc>,
    pub meshes: usize,
    /// Vertex count as the file stores it (before corner splitting).
    pub file_vertices: usize,
}

impl ModelData {
    /// Appends one mesh. `normals`/`uvs` must be empty or match `pos` in length.
    pub fn push(&mut self, pos: Vec<V3>, normals: Vec<V3>, uvs: Vec<[f32; 2]>, tris: Vec<([u32; 3], u32)>) {
        let base = self.positions.len() as u32;
        let n = pos.len();
        let had = self.positions.len();
        self.positions.extend(pos);
        let fill_n = |v: &mut Option<Vec<V3>>, new: Vec<V3>| match (v.as_mut(), new.len() == n && n > 0) {
            (Some(v), true) => v.extend(new),
            (Some(v), false) => v.extend(std::iter::repeat_n([0.; 3], n)),
            (None, true) => {
                let mut all = vec![[0.; 3]; had];
                all.extend(new);
                *v = Some(all);
            }
            (None, false) => {}
        };
        fill_n(&mut self.normals, normals);
        match (self.uvs.as_mut(), uvs.len() == n && n > 0) {
            (Some(v), true) => v.extend(uvs),
            (Some(v), false) => v.extend(std::iter::repeat_n([0.; 2], n)),
            (None, true) => {
                let mut all = vec![[0.; 2]; had];
                all.extend(uvs);
                self.uvs = Some(all);
            }
            (None, false) => {}
        }
        for (t, m) in tris {
            if t.iter().all(|&i| (i as usize) < n) {
                self.triangles.push([base + t[0], base + t[1], base + t[2]]);
                self.tri_mat.push(m);
            }
        }
        self.meshes += 1;
    }

    pub fn bounds(&self) -> Option<(V3, V3)> {
        let mut it = self.positions.iter();
        let first = *it.next()?;
        let (mut lo, mut hi) = (first, first);
        for p in it {
            for i in 0..3 {
                lo[i] = lo[i].min(p[i]);
                hi[i] = hi[i].max(p[i]);
            }
        }
        Some((lo, hi))
    }
}

pub fn ext_of(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

/// Model formats the viewer, stats and thumbnails can read.
pub const MODEL_EXTENSIONS: &[&str] = &["glb", "gltf", "obj", "fbx", "blend"];

pub fn load(path: &Path) -> Result<ModelData, Preview3dError> {
    let data = match ext_of(path).as_str() {
        "gltf" | "glb" => gltf_data(path)?,
        "obj" => obj_data(path)?,
        "fbx" => fbx::load(path)?,
        "blend" => blend::load(path)?,
        "" => return Err(Preview3dError::Unsupported("Extensionless".into())),
        other => return Err(Preview3dError::Unsupported(other.to_ascii_uppercase())),
    };
    if data.triangles.is_empty() {
        return Err(Preview3dError::Load("no triangles".into()));
    }
    Ok(data)
}

type Mat4 = [[f32; 4]; 4];
fn mat_mul(a: &Mat4, b: &Mat4) -> Mat4 {
    // Column-major: m[col][row].
    let mut r = [[0.; 4]; 4];
    for c in 0..4 {
        for row in 0..4 {
            r[c][row] = (0..4).map(|k| a[k][row] * b[c][k]).sum();
        }
    }
    r
}
pub fn transform(m: &Mat4, p: V3) -> V3 {
    [
        m[0][0] * p[0] + m[1][0] * p[1] + m[2][0] * p[2] + m[3][0],
        m[0][1] * p[0] + m[1][1] * p[1] + m[2][1] * p[2] + m[3][1],
        m[0][2] * p[0] + m[1][2] * p[1] + m[2][2] * p[2] + m[3][2],
    ]
}
/// Transforms a direction by the matrix's linear part (fine for normals under
/// rotation and uniform scale; renormalised by the renderer).
pub fn transform_dir(m: &Mat4, d: V3) -> V3 {
    [
        m[0][0] * d[0] + m[1][0] * d[1] + m[2][0] * d[2],
        m[0][1] * d[0] + m[1][1] * d[1] + m[2][1] * d[2],
        m[0][2] * d[0] + m[1][2] * d[1] + m[2][2] * d[2],
    ]
}
pub const IDENTITY: Mat4 = [[1., 0., 0., 0.], [0., 1., 0., 0.], [0., 0., 1., 0.], [0., 0., 0., 1.]];
pub fn mul4(a: &Mat4, b: &Mat4) -> Mat4 {
    mat_mul(a, b)
}

fn gltf_image(img: &gltf::image::Data) -> Option<image::DynamicImage> {
    use gltf::image::Format;
    let (w, h) = (img.width, img.height);
    let px = img.pixels.clone();
    Some(match img.format {
        Format::R8G8B8A8 => image::DynamicImage::ImageRgba8(image::RgbaImage::from_raw(w, h, px)?),
        Format::R8G8B8 => image::DynamicImage::ImageRgb8(image::RgbImage::from_raw(w, h, px)?),
        Format::R8 => image::DynamicImage::ImageLuma8(image::GrayImage::from_raw(w, h, px)?),
        Format::R8G8 => image::DynamicImage::ImageLumaA8(image::GrayAlphaImage::from_raw(w, h, px)?),
        _ => return None,
    })
}

fn gltf_data(path: &Path) -> Result<ModelData, Preview3dError> {
    let (doc, buffers, images) = gltf::import(path).map_err(|e| Preview3dError::Load(e.to_string()))?;
    let mut out = ModelData::default();
    let tex = |t: Option<gltf::texture::Texture>| t.and_then(|t| images.get(t.source().index())).and_then(gltf_image).map(TexSrc::Image);
    for m in doc.materials() {
        let pbr = m.pbr_metallic_roughness();
        let c = pbr.base_color_factor();
        out.materials.push(MatDesc {
            base: c,
            color: tex(pbr.base_color_texture().map(|i| i.texture())),
            normal: tex(m.normal_texture().map(|n| n.texture())),
            roughness: pbr.roughness_factor(),
            metalness: pbr.metallic_factor(),
        });
    }
    let default_mat = out.materials.len() as u32;
    out.materials.push(MatDesc::default());
    let mut stack: Vec<(gltf::Node, Mat4)> = match doc.default_scene().or_else(|| doc.scenes().next()) {
        Some(s) => s.nodes().map(|n| (n, IDENTITY)).collect(),
        None => doc.nodes().map(|n| (n, IDENTITY)).collect(),
    };
    while let Some((node, parent)) = stack.pop() {
        let m = mat_mul(&parent, &node.transform().matrix());
        if let Some(mesh) = node.mesh() {
            for prim in mesh.primitives() {
                if prim.mode() != gltf::mesh::Mode::Triangles {
                    continue;
                }
                let reader = prim.reader(|b| buffers.get(b.index()).map(|d| &d.0[..]));
                let Some(p) = reader.read_positions() else { continue };
                let pos: Vec<V3> = p.map(|p| transform(&m, p)).collect();
                out.file_vertices += pos.len();
                let normals: Vec<V3> =
                    reader.read_normals().map(|n| n.map(|n| transform_dir(&m, n)).collect()).unwrap_or_default();
                let uvs: Vec<[f32; 2]> = reader.read_tex_coords(0).map(|t| t.into_f32().collect()).unwrap_or_default();
                let count = pos.len() as u32;
                let idx: Vec<u32> = match reader.read_indices() {
                    Some(i) => i.into_u32().collect(),
                    None => (0..count).collect(),
                };
                let mat = prim.material().index().map(|i| i as u32).unwrap_or(default_mat);
                let tris = idx.chunks_exact(3).map(|t| ([t[0], t[1], t[2]], mat)).collect();
                out.push(pos, normals, uvs, tris);
            }
        }
        stack.extend(node.children().map(|c| (c, m)));
    }
    Ok(out)
}

fn obj_data(path: &Path) -> Result<ModelData, Preview3dError> {
    let opts = tobj::LoadOptions { triangulate: true, single_index: true, ..Default::default() };
    let (models, mats) = tobj::load_obj(path, &opts).map_err(|e| Preview3dError::Load(e.to_string()))?;
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut out = ModelData::default();
    let resolve = |name: &str| -> Option<TexSrc> {
        // MTL map lines may carry options ("-bm 1 file.png"): the file is the last token.
        let name = name.split_whitespace().last()?;
        let p = dir.join(name.replace('\\', "/"));
        if p.is_file() {
            return Some(TexSrc::File(p));
        }
        let base = Path::new(name).file_name()?;
        let p = dir.join(base);
        p.is_file().then_some(TexSrc::File(p))
    };
    for m in mats.unwrap_or_default() {
        let srgb = |c: f32| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
        let kd = m.diffuse.unwrap_or([0.8; 3]);
        let mut d = MatDesc {
            base: [kd[0], kd[1], kd[2], m.dissolve.unwrap_or(1.)],
            color: m.diffuse_texture.as_deref().and_then(resolve),
            normal: m.normal_texture.as_deref().and_then(resolve),
            ..Default::default()
        };
        // Kd is a display colour; treat it as sRGB like most exporters write it.
        for c in &mut d.base[..3] {
            *c = srgb(*c);
        }
        if d.color.is_some() {
            d.base = [1., 1., 1., d.base[3]];
        }
        if let Some(ns) = m.shininess {
            d.roughness = (1. - (ns / 1000.).clamp(0., 1.).sqrt()).clamp(0.1, 1.);
        }
        out.materials.push(d);
    }
    let default_mat = out.materials.len() as u32;
    out.materials.push(MatDesc::default());
    for m in &models {
        let pos: Vec<V3> = m.mesh.positions.chunks_exact(3).map(|p| [p[0], p[1], p[2]]).collect();
        out.file_vertices += pos.len();
        let normals: Vec<V3> = m.mesh.normals.chunks_exact(3).map(|p| [p[0], p[1], p[2]]).collect();
        let uvs: Vec<[f32; 2]> = m.mesh.texcoords.chunks_exact(2).map(|t| [t[0], 1. - t[1]]).collect();
        let mat = m.mesh.material_id.map(|i| i as u32).filter(|&i| i < default_mat).unwrap_or(default_mat);
        let tris = m.mesh.indices.chunks_exact(3).map(|t| ([t[0], t[1], t[2]], mat)).collect();
        out.push(pos, normals, uvs, tris);
    }
    Ok(out)
}
