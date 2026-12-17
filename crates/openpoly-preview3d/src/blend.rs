//! Blender `.blend` mesh reader, written from the public file-format notes
//! (`doc/blender_file_format` in the Blender sources: file header, file
//! blocks and the SDNA catalogue).
//!
//! The original loads BLEND files through Assimp, whose importer reads the
//! classic mesh layout (`MVert`/`MPoly`/`MLoop`, older `MFace`). This reader
//! supports that layout and also the attribute layout of Blender 3.5+
//! (`position` vertex layer, `.corner_vert` loop layer, poly/face offsets).
//! Gzip- and Zstandard-compressed files (Blender's "Compress" save setting;
//! zstd since 3.0, decoded with the pure-Rust `ruzstd`) are read; the 5.x
//! large-header format returns an error. UVs come from the first UV map
//! (`MLoopUV` layer or float2 corner attribute); materials come from the
//! mesh/object material slots, with Principled BSDF Base Color, Roughness,
//! Metallic and the image textures feeding Base Color and Normal (packed
//! images or files resolved relative to the .blend). Objects place their
//! meshes with `obmat`; Blender is Z-up, so the result is turned Y-up.
use crate::Preview3dError;
use crate::model::{IDENTITY, MatDesc, ModelData, TexSrc, V3, transform};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

fn err(s: &str) -> Preview3dError {
    Preview3dError::Load(format!("BLEND: {s}"))
}

struct Field {
    name: String,
    ty: usize,
    offset: usize,
    size: usize,
    is_ptr: bool,
}

struct Struct {
    ty: usize,
    fields: Vec<Field>,
}

struct Block {
    code: [u8; 4],
    sdna: usize,
    count: usize,
    data: std::ops::Range<usize>,
}

struct Blend {
    d: Vec<u8>,
    ptr: usize,
    le: bool,
    blocks: Vec<Block>,
    by_addr: HashMap<u64, usize>,
    types: Vec<String>,
    tlen: Vec<usize>,
    structs: Vec<Struct>,
    struct_of_type: HashMap<usize, usize>,
}

fn base_name(name: &str) -> (&str, bool, usize) {
    let is_ptr = name.starts_with('*') || name.starts_with("(*");
    let mut count = 1;
    for part in name.split('[').skip(1) {
        if let Some(n) = part.strip_suffix(']').and_then(|n| n.parse::<usize>().ok()) {
            count *= n;
        }
    }
    let n = name.trim_start_matches(['*', '(']);
    let n = n.split(['[', ')']).next().unwrap_or(n);
    (n, is_ptr, count)
}

impl Blend {
    fn parse(d: Vec<u8>) -> Result<Self, Preview3dError> {
        if d.len() < 12 || &d[..7] != b"BLENDER" {
            return Err(err("not a .blend file"));
        }
        let ptr = match d[7] {
            b'_' => 4,
            b'-' => 8,
            _ => return Err(err("unsupported file header (Blender 5 format?)")),
        };
        let le = match d[8] {
            b'v' => true,
            b'V' => false,
            _ => return Err(err("bad endian flag")),
        };
        let mut b = Blend {
            d,
            ptr,
            le,
            blocks: Vec::new(),
            by_addr: HashMap::new(),
            types: Vec::new(),
            tlen: Vec::new(),
            structs: Vec::new(),
            struct_of_type: HashMap::new(),
        };
        let mut at = 12;
        let mut dna = None;
        loop {
            let h = 16 + ptr;
            if at + h > b.d.len() {
                return Err(err("truncated file"));
            }
            let code: [u8; 4] = b.d[at..at + 4].try_into().unwrap();
            let len = b.u32(at + 4) as usize;
            let addr = b.uptr(at + 8);
            let sdna = b.u32(at + 8 + ptr) as usize;
            let count = b.u32(at + 12 + ptr) as usize;
            let start = at + h;
            let end = start.checked_add(len).filter(|&e| e <= b.d.len()).ok_or_else(|| err("block past end"))?;
            if &code == b"ENDB" {
                break;
            }
            if &code == b"DNA1" {
                dna = Some(start..end);
            }
            b.by_addr.insert(addr, b.blocks.len());
            b.blocks.push(Block { code, sdna, count, data: start..end });
            at = end;
        }
        let dna = dna.ok_or_else(|| err("no SDNA block"))?;
        b.parse_sdna(dna)?;
        Ok(b)
    }

    fn u16(&self, at: usize) -> u16 {
        let s: [u8; 2] = self.d[at..at + 2].try_into().unwrap();
        if self.le { u16::from_le_bytes(s) } else { u16::from_be_bytes(s) }
    }
    fn u32(&self, at: usize) -> u32 {
        let s: [u8; 4] = self.d[at..at + 4].try_into().unwrap();
        if self.le { u32::from_le_bytes(s) } else { u32::from_be_bytes(s) }
    }
    fn f32(&self, at: usize) -> f32 {
        f32::from_bits(self.u32(at))
    }
    fn uptr(&self, at: usize) -> u64 {
        if self.ptr == 4 {
            self.u32(at) as u64
        } else {
            let s: [u8; 8] = self.d[at..at + 8].try_into().unwrap();
            if self.le { u64::from_le_bytes(s) } else { u64::from_be_bytes(s) }
        }
    }

    fn parse_sdna(&mut self, r: std::ops::Range<usize>) -> Result<(), Preview3dError> {
        let end = r.end;
        let mut at = r.start;
        let need = |at: usize, n: usize| if at + n <= end { Ok(()) } else { Err(err("truncated SDNA")) };
        let expect = |s: &Self, at: usize, tag: &[u8]| {
            if s.d.get(at..at + 4) == Some(tag) { Ok(()) } else { Err(err("bad SDNA")) }
        };
        let strings = |s: &Self, at: &mut usize, n: usize| -> Result<Vec<String>, Preview3dError> {
            let mut v = Vec::with_capacity(n.min(100_000));
            for _ in 0..n {
                let rest = s.d.get(*at..end).ok_or_else(|| err("truncated SDNA"))?;
                let z = rest.iter().position(|&c| c == 0).ok_or_else(|| err("truncated SDNA"))?;
                v.push(String::from_utf8_lossy(&rest[..z]).into_owned());
                *at += z + 1;
            }
            Ok(v)
        };
        // Alignment is relative to the start of the SDNA data.
        let align = |at: usize| r.start + ((at - r.start + 3) & !3);
        expect(self, at, b"SDNA")?;
        expect(self, at + 4, b"NAME")?;
        need(at, 12)?;
        let n = self.u32(at + 8) as usize;
        at += 12;
        let names = strings(self, &mut at, n)?;
        at = align(at);
        expect(self, at, b"TYPE")?;
        need(at, 8)?;
        let n = self.u32(at + 4) as usize;
        at += 8;
        self.types = strings(self, &mut at, n)?;
        at = align(at);
        expect(self, at, b"TLEN")?;
        at += 4;
        need(at, self.types.len() * 2)?;
        self.tlen = (0..self.types.len()).map(|i| self.u16(at + i * 2) as usize).collect();
        at = align(at + self.types.len() * 2);
        expect(self, at, b"STRC")?;
        need(at, 8)?;
        let n = self.u32(at + 4) as usize;
        at += 8;
        for si in 0..n {
            need(at, 4)?;
            let ty = self.u16(at) as usize;
            let nf = self.u16(at + 2) as usize;
            at += 4;
            need(at, nf * 4)?;
            let mut off = 0;
            let mut fields = Vec::with_capacity(nf);
            for _ in 0..nf {
                let fty = self.u16(at) as usize;
                let fname = names.get(self.u16(at + 2) as usize).ok_or_else(|| err("bad SDNA name"))?;
                at += 4;
                let (base, is_ptr, count) = base_name(fname);
                let size = if is_ptr { self.ptr } else { *self.tlen.get(fty).ok_or_else(|| err("bad SDNA type"))? };
                fields.push(Field { name: base.to_string(), ty: fty, offset: off, size: size * count, is_ptr });
                off += size * count;
            }
            self.struct_of_type.insert(ty, si);
            self.structs.push(Struct { ty, fields });
        }
        Ok(())
    }

    fn field(&self, sdna: usize, name: &str) -> Option<&Field> {
        self.structs.get(sdna)?.fields.iter().find(|f| f.name == name)
    }
    fn struct_size(&self, sdna: usize) -> usize {
        self.structs.get(sdna).and_then(|s| self.tlen.get(s.ty)).copied().unwrap_or(0)
    }
    fn sdna_of(&self, type_name: &str) -> Option<usize> {
        let t = self.types.iter().position(|t| t == type_name)?;
        self.struct_of_type.get(&t).copied()
    }

    /// Reads an int-like field (char/short/int) of the struct at `base`.
    fn int(&self, sdna: usize, base: usize, name: &str) -> Option<i64> {
        let f = self.field(sdna, name)?;
        let at = base + f.offset;
        Some(match self.tlen.get(f.ty)? {
            1 => self.d[at] as i8 as i64,
            2 => self.u16(at) as i16 as i64,
            4 => self.u32(at) as i32 as i64,
            _ => return None,
        })
    }
    fn ptr(&self, sdna: usize, base: usize, name: &str) -> Option<u64> {
        let f = self.field(sdna, name).filter(|f| f.is_ptr)?;
        Some(self.uptr(base + f.offset)).filter(|&p| p != 0)
    }
    fn block_at(&self, addr: u64) -> Option<&Block> {
        self.by_addr.get(&addr).map(|&i| &self.blocks[i])
    }
    /// Raw bytes of the block a pointer points to.
    fn deref(&self, addr: Option<u64>) -> Option<std::ops::Range<usize>> {
        self.block_at(addr?).map(|b| b.data.clone())
    }

    fn float(&self, sdna: usize, base: usize, name: &str) -> Option<f32> {
        let f = self.field(sdna, name).filter(|f| !f.is_ptr && self.tlen.get(f.ty) == Some(&4))?;
        (base + f.offset + 4 <= self.d.len()).then(|| self.f32(base + f.offset))
    }
    /// A NUL-terminated `char[N]` field.
    fn string(&self, sdna: usize, base: usize, name: &str) -> Option<String> {
        let f = self.field(sdna, name).filter(|f| !f.is_ptr)?;
        let raw = self.d.get(base + f.offset..base + f.offset + f.size)?;
        let z = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
        Some(String::from_utf8_lossy(&raw[..z]).into_owned())
    }
    /// `(address, data start)` of the elements of the `ListBase` field `name`
    /// (each element starts with its `next` pointer).
    fn list(&self, sdna: usize, base: usize, name: &str) -> Vec<(u64, usize)> {
        let mut out = Vec::new();
        let Some(f) = self.field(sdna, name).filter(|f| !f.is_ptr && f.size == 2 * self.ptr) else { return out };
        let mut addr = self.uptr(base + f.offset);
        while addr != 0 && out.len() < 100_000 {
            let Some(blk) = self.block_at(addr) else { break };
            if blk.data.len() < self.ptr || out.iter().any(|&(a, _)| a == addr) {
                break;
            }
            out.push((addr, blk.data.start));
            addr = self.uptr(blk.data.start);
        }
        out
    }
    /// Pointer array (`**mat`) with `n` entries.
    fn ptr_array(&self, addr: Option<u64>, n: usize) -> Vec<u64> {
        let Some(r) = self.deref(addr) else { return Vec::new() };
        (0..n).map(|i| r.start + i * self.ptr).take_while(|&at| at + self.ptr <= r.end).map(|at| self.uptr(at)).collect()
    }

    /// `(name, CustomData type, data)` of the layers of a `CustomData` field.
    fn layers(&self, mesh_sdna: usize, mesh: usize, field: &str) -> Vec<(String, i64, std::ops::Range<usize>)> {
        let mut out = Vec::new();
        let Some(f) = self.field(mesh_sdna, field) else { return out };
        let Some(cd) = self.sdna_of("CustomData") else { return out };
        let base = mesh + f.offset;
        let Some(layers) = self.deref(self.ptr(cd, base, "layers")) else { return out };
        let n = self.int(cd, base, "totlayer").unwrap_or(0).max(0) as usize;
        let Some(ls) = self.sdna_of("CustomDataLayer") else { return out };
        let size = self.struct_size(ls);
        let name_off = self.field(ls, "name").map(|f| f.offset);
        for i in 0..n {
            let at = layers.start + i * size;
            if at + size > layers.end {
                break;
            }
            let name = name_off
                .map(|o| {
                    let raw = &self.d[at + o..(at + o + 64).min(at + size)];
                    let z = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
                    String::from_utf8_lossy(&raw[..z]).into_owned()
                })
                .unwrap_or_default();
            let ty = self.int(ls, at, "type").unwrap_or(-1);
            if let Some(data) = self.deref(self.ptr(ls, at, "data")) {
                out.push((name, ty, data));
            }
        }
        out
    }
}

fn int_of(b: &Blend, sdna: usize, base: usize, names: &[&str]) -> Option<usize> {
    names.iter().find_map(|n| b.int(sdna, base, n)).map(|v| v.max(0) as usize)
}

/// `CustomData` layer types (`DNA_customdata_types.h`).
const CD_MLOOPUV: i64 = 16;
const CD_PROP_INT32: i64 = 11;
const CD_PROP_FLOAT2: i64 = 49;

struct Poly {
    verts: Vec<u32>,
    /// Index of the first corner (`None` for pre-2.63 `MFace` faces).
    first_corner: Option<usize>,
    /// Material slot.
    mat: u32,
}

struct Geometry {
    pos: Vec<V3>,
    polys: Vec<Poly>,
    /// Per-corner UVs of the first UV map (Blender convention, v up).
    uvs: Option<Vec<[f32; 2]>>,
}

fn layer_of<'a>(
    b: &Blend,
    me_sdna: usize,
    me: usize,
    fields: &[&str],
    pick: impl Fn(&str, i64) -> bool,
) -> Option<std::ops::Range<usize>> {
    fields.iter().flat_map(|f| b.layers(me_sdna, me, f)).find(|(n, t, _)| pick(n, *t)).map(|(_, _, r)| r)
}

/// Mesh geometry in object space: positions, polygons and UVs.
fn mesh_geometry(b: &Blend, me_sdna: usize, me: usize) -> Option<Geometry> {
    let totvert = int_of(b, me_sdna, me, &["totvert", "verts_num"])?;
    // Positions: classic MVert array, or the "position" attribute.
    let mut pos = Vec::with_capacity(totvert.min(1 << 24));
    if let Some(r) = b.deref(b.ptr(me_sdna, me, "mvert")) {
        let mv = b.sdna_of("MVert")?;
        let size = b.struct_size(mv);
        let co = b.field(mv, "co")?.offset;
        for i in 0..totvert {
            let at = r.start + i * size + co;
            if at + 12 > r.end {
                break;
            }
            pos.push([b.f32(at), b.f32(at + 4), b.f32(at + 8)]);
        }
    } else {
        let r = layer_of(b, me_sdna, me, &["vdata", "vert_data"], |n, _| n == "position")?;
        for i in 0..totvert {
            let at = r.start + i * 12;
            if at + 12 > r.end {
                break;
            }
            pos.push([b.f32(at), b.f32(at + 4), b.f32(at + 8)]);
        }
    }
    let n = pos.len() as u32;
    let mut polys = Vec::new();
    let totpoly = int_of(b, me_sdna, me, &["totpoly", "faces_num"]).unwrap_or(0);
    let totloop = int_of(b, me_sdna, me, &["totloop", "corners_num"]).unwrap_or(0);
    // Corner -> vertex.
    let mut corner_vert: Vec<u32> = Vec::new();
    if let Some(r) = b.deref(b.ptr(me_sdna, me, "mloop")) {
        let ml = b.sdna_of("MLoop")?;
        let size = b.struct_size(ml);
        let v = b.field(ml, "v")?.offset;
        corner_vert = (0..totloop).map(|i| r.start + i * size + v).take_while(|&at| at + 4 <= r.end).map(|at| b.u32(at)).collect();
    } else if let Some(r) = layer_of(b, me_sdna, me, &["ldata", "corner_data"], |n, _| n == ".corner_vert") {
        corner_vert = (0..totloop).map(|i| r.start + i * 4).take_while(|&at| at + 4 <= r.end).map(|at| b.u32(at)).collect();
    }
    // Face -> material slot, from the "material_index" attribute (3.4+).
    let face_mat: Vec<u32> = layer_of(b, me_sdna, me, &["pdata", "face_data"], |n, t| n == "material_index" && t == CD_PROP_INT32)
        .map(|r| (0..totpoly).map(|i| r.start + i * 4).take_while(|&at| at + 4 <= r.end).map(|at| b.u32(at)).collect())
        .unwrap_or_default();
    let mat_of = |i: usize, own: Option<i64>| face_mat.get(i).copied().or(own.map(|m| m.max(0) as u32)).unwrap_or(0);
    let corners = |s: usize, c: usize| corner_vert.get(s..s + c).map(|v| v.to_vec()).unwrap_or_default();
    if let Some(r) = b.deref(b.ptr(me_sdna, me, "mpoly")) {
        let mp = b.sdna_of("MPoly")?;
        let size = b.struct_size(mp);
        for i in 0..totpoly {
            let at = r.start + i * size;
            if at + size > r.end {
                break;
            }
            let s = b.int(mp, at, "loopstart")?.max(0) as usize;
            let c = b.int(mp, at, "totloop")?.max(0) as usize;
            polys.push(Poly { verts: corners(s, c), first_corner: Some(s), mat: mat_of(i, b.int(mp, at, "mat_nr")) });
        }
    } else if let Some(r) = b.deref(b.ptr(me_sdna, me, "poly_offset_indices").or_else(|| b.ptr(me_sdna, me, "face_offset_indices")))
    {
        let offs: Vec<usize> =
            (0..=totpoly).map(|i| r.start + i * 4).take_while(|&at| at + 4 <= r.end).map(|at| b.u32(at) as usize).collect();
        for (i, w) in offs.windows(2).enumerate() {
            let c = w[1].saturating_sub(w[0]);
            polys.push(Poly { verts: corners(w[0], c), first_corner: Some(w[0]), mat: mat_of(i, None) });
        }
    } else if let Some(r) = b.deref(b.ptr(me_sdna, me, "mface")) {
        // Pre-2.63 tessellated faces (v4 == 0 means a triangle).
        let mf = b.sdna_of("MFace")?;
        let size = b.struct_size(mf);
        let totface = int_of(b, me_sdna, me, &["totface"]).unwrap_or(0);
        for i in 0..totface {
            let at = r.start + i * size;
            if at + size > r.end {
                break;
            }
            let v: Vec<u32> = ["v1", "v2", "v3", "v4"].iter().filter_map(|k| b.int(mf, at, k)).map(|x| x as u32).collect();
            if v.len() == 4 {
                let verts = if v[3] == 0 { v[..3].to_vec() } else { v };
                polys.push(Poly { verts, first_corner: None, mat: mat_of(i, b.int(mf, at, "mat_nr")) });
            }
        }
    }
    polys.retain(|p| p.verts.len() >= 3 && p.verts.iter().all(|&v| v < n));
    // UVs: classic MLoopUV layer, or a float2 corner attribute (3.5+).
    // Internal attributes start with '.' (".pn.UVMap" pins and the like).
    let read_uvs = |r: std::ops::Range<usize>, stride: usize, off: usize| -> Vec<[f32; 2]> {
        (0..totloop).map(|i| r.start + i * stride + off).take_while(|&at| at + 8 <= r.end).map(|at| [b.f32(at), b.f32(at + 4)]).collect()
    };
    let mut uvs = None;
    if let Some(r) = layer_of(b, me_sdna, me, &["ldata", "corner_data"], |_, t| t == CD_MLOOPUV) {
        let (stride, off) = b
            .sdna_of("MLoopUV")
            .map(|s| (b.struct_size(s), b.field(s, "uv").map(|f| f.offset).unwrap_or(0)))
            .unwrap_or((12, 0));
        uvs = Some(read_uvs(r, stride.max(8), off));
    } else if let Some(r) = layer_of(b, me_sdna, me, &["ldata", "corner_data"], |n, t| t == CD_PROP_FLOAT2 && !n.starts_with('.')) {
        uvs = Some(read_uvs(r, 8, 0));
    }
    let uvs = uvs.filter(|u| u.len() == corner_vert.len() && !u.is_empty());
    Some(Geometry { pos, polys, uvs })
}

/// Resolves a Blender image path (`//` = next to the .blend) to a file.
fn image_file(path: &str, dir: Option<&Path>) -> Option<PathBuf> {
    let rel = path.strip_prefix("//");
    let norm = rel.unwrap_or(path).replace('\\', "/");
    let mut tries = Vec::new();
    match (rel, dir) {
        (Some(_), Some(d)) => tries.push(d.join(&norm)),
        (None, _) => tries.push(PathBuf::from(&norm)),
        _ => {}
    }
    if let (Some(d), Some(name)) = (dir, Path::new(&norm).file_name()) {
        tries.push(d.join(name));
        tries.push(d.join("textures").join(name));
    }
    tries.into_iter().find(|p| p.is_file())
}

/// Texture of an `Image` ID: packed data first, then the file on disk.
fn image_source(b: &Blend, addr: u64, dir: Option<&Path>) -> Option<TexSrc> {
    let im = b.sdna_of("Image")?;
    let base = b.block_at(addr)?.data.start;
    let pf_sdna = b.sdna_of("PackedFile");
    let mut packed: Vec<u64> = b.ptr(im, base, "packedfile").into_iter().collect();
    if let Some(ipf) = b.sdna_of("ImagePackedFile") {
        packed.extend(b.list(im, base, "packedfiles").into_iter().filter_map(|(_, at)| b.ptr(ipf, at, "packedfile")));
    }
    if let Some(pf) = pf_sdna {
        for p in packed {
            let Some(at) = b.block_at(p).map(|k| k.data.start) else { continue };
            let size = b.int(pf, at, "size").unwrap_or(0).max(0) as usize;
            let Some(r) = b.deref(b.ptr(pf, at, "data")) else { continue };
            let bytes = &b.d[r.start..(r.start + size).min(r.end)];
            if let Ok(img) = image::load_from_memory(bytes) {
                return Some(TexSrc::Image(img));
            }
        }
    }
    let path = b.string(im, base, "filepath").or_else(|| b.string(im, base, "name"))?;
    image_file(&path, dir).map(TexSrc::File)
}

/// Material as the viewer needs it: Principled BSDF inputs (or the
/// material's viewport colour), and the image textures feeding Base Color
/// and Normal. Without a Principled BSDF, the first image texture node is
/// used as the colour map.
fn material(b: &Blend, addr: u64, dir: Option<&Path>) -> MatDesc {
    let mut d = MatDesc::default();
    let (Some(ma), Some(base)) = (b.sdna_of("Material"), b.block_at(addr).map(|k| k.data.start)) else { return d };
    if let (Some(r), Some(g), Some(bl)) = (b.float(ma, base, "r"), b.float(ma, base, "g"), b.float(ma, base, "b")) {
        d.base = [r, g, bl, 1.];
    }
    if let Some(v) = b.float(ma, base, "roughness") {
        d.roughness = v;
    }
    if let Some(v) = b.float(ma, base, "metallic") {
        d.metalness = v;
    }
    let (Some(nt), Some(nd), Some(lk), Some(so)) =
        (b.sdna_of("bNodeTree"), b.sdna_of("bNode"), b.sdna_of("bNodeLink"), b.sdna_of("bNodeSocket"))
    else {
        return d;
    };
    if b.int(ma, base, "use_nodes") == Some(0) {
        return d;
    }
    let Some(tree) = b.ptr(ma, base, "nodetree").and_then(|p| b.block_at(p)).map(|k| k.data.start) else { return d };
    let nodes: Vec<(u64, usize, String)> =
        b.list(nt, tree, "nodes").into_iter().map(|(a, at)| (a, at, b.string(nd, at, "idname").unwrap_or_default())).collect();
    // (from node, to node, to-socket identifier)
    let links: Vec<(u64, u64, String)> = b
        .list(nt, tree, "links")
        .into_iter()
        .filter_map(|(_, at)| {
            let sock = b.ptr(lk, at, "tosock").and_then(|p| b.block_at(p)).map(|k| k.data.start)?;
            Some((b.ptr(lk, at, "fromnode")?, b.ptr(lk, at, "tonode")?, b.string(so, sock, "identifier").unwrap_or_default()))
        })
        .collect();
    let node = |a: u64| nodes.iter().find(|n| n.0 == a);
    let tex_image = |n: &(u64, usize, String)| (n.2 == "ShaderNodeTexImage").then(|| b.ptr(nd, n.1, "id")).flatten();
    // Image texture feeding `socket` of `to` (directly or through other nodes).
    let upstream = |to: u64, socket: &str| -> Option<u64> {
        let mut stack: Vec<u64> = links.iter().filter(|l| l.1 == to && l.2 == socket).map(|l| l.0).collect();
        let mut seen = Vec::new();
        while let Some(a) = stack.pop() {
            if seen.contains(&a) || seen.len() > 64 {
                continue;
            }
            seen.push(a);
            let Some(n) = node(a) else { continue };
            if let Some(img) = tex_image(n) {
                return Some(img);
            }
            stack.extend(links.iter().filter(|l| l.1 == a).map(|l| l.0));
        }
        None
    };
    if let Some(p) = nodes.iter().find(|n| n.2 == "ShaderNodeBsdfPrincipled") {
        // Unlinked input values.
        for sock in b.list(nd, p.1, "inputs").into_iter().map(|(_, at)| at) {
            let id = b.string(so, sock, "identifier").unwrap_or_default();
            let Some(v) = b.deref(b.ptr(so, sock, "default_value")) else { continue };
            let f = |i: usize| (v.start + i * 4 + 4 <= v.end).then(|| b.f32(v.start + i * 4));
            match id.as_str() {
                "Base Color" => {
                    if let (Some(r), Some(g), Some(bl), Some(a)) = (f(0), f(1), f(2), f(3)) {
                        d.base = [r, g, bl, a];
                    }
                }
                "Roughness" => d.roughness = f(0).unwrap_or(d.roughness),
                "Metallic" => d.metalness = f(0).unwrap_or(d.metalness),
                _ => {}
            }
        }
        d.color = upstream(p.0, "Base Color").and_then(|i| image_source(b, i, dir));
        d.normal = upstream(p.0, "Normal").and_then(|i| image_source(b, i, dir));
    } else if let Some(img) = nodes.iter().find_map(tex_image) {
        d.color = image_source(b, img, dir);
    }
    if d.color.is_some() {
        d.base = [1., 1., 1., d.base[3]];
    }
    d
}

/// Reads a `.blend` file: plain, gzip (Blender < 3.0 "Compress") or
/// Zstandard (3.0+ "Compress", a series of frames plus a seek-table
/// skippable frame).
pub fn load(path: &Path) -> Result<ModelData, Preview3dError> {
    let d = std::fs::read(path).map_err(|e| Preview3dError::Load(e.to_string()))?;
    from_bytes_in(decompress(d)?, path.parent())
}

pub(crate) fn decompress(d: Vec<u8>) -> Result<Vec<u8>, Preview3dError> {
    if d.starts_with(&[0x1f, 0x8b]) {
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(&d[..]).read_to_end(&mut out).map_err(|e| err(&format!("gzip: {e}")))?;
        return Ok(out);
    }
    if !d.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
        return Ok(d);
    }
    let mut out = Vec::new();
    let mut src = &d[..];
    while src.len() >= 4 {
        let magic = u32::from_le_bytes(src[..4].try_into().unwrap());
        if magic & 0xffff_fff0 == 0x184d_2a50 {
            // Skippable frame (Blender's seek table).
            if src.len() < 8 {
                break;
            }
            let len = u32::from_le_bytes(src[4..8].try_into().unwrap()) as usize;
            src = src.get(8 + len..).unwrap_or(&[]);
            continue;
        }
        let mut dec = ruzstd::decoding::StreamingDecoder::new(&mut src).map_err(|e| err(&format!("zstd: {e}")))?;
        dec.read_to_end(&mut out).map_err(|e| err(&format!("zstd: {e}")))?;
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) fn from_bytes(d: Vec<u8>) -> Result<ModelData, Preview3dError> {
    from_bytes_in(d, None)
}

/// Parses an uncompressed `.blend`; `dir` resolves relative image paths.
pub(crate) fn from_bytes_in(d: Vec<u8>, dir: Option<&Path>) -> Result<ModelData, Preview3dError> {
    let b = Blend::parse(d)?;
    let me_sdna = b.sdna_of("Mesh").ok_or_else(|| err("no Mesh struct"))?;
    // Mesh address -> (object matrix, object material slots) per object.
    struct Placement {
        m: [[f32; 4]; 4],
        /// Material overrides per slot (object-linked materials).
        mats: Vec<Option<u64>>,
    }
    let mut placements: HashMap<u64, Vec<Placement>> = HashMap::new();
    if let Some(ob) = b.sdna_of("Object") {
        for blk in b.blocks.iter().filter(|k| &k.code[..2] == b"OB" && k.sdna == ob) {
            let base = blk.data.start;
            let Some(data) = b.ptr(ob, base, "data") else { continue };
            let mut m = IDENTITY;
            if let Some(f) = b.field(ob, "obmat").or_else(|| b.field(ob, "object_to_world")) {
                for (c, col) in m.iter_mut().enumerate() {
                    for (r, v) in col.iter_mut().enumerate() {
                        *v = b.f32(base + f.offset + (c * 4 + r) * 4);
                    }
                }
            }
            let totcol = int_of(&b, ob, base, &["totcol"]).unwrap_or(0);
            let obmats = b.ptr_array(b.ptr(ob, base, "mat"), totcol);
            let bits = b.deref(b.ptr(ob, base, "matbits"));
            let mats = (0..totcol)
                .map(|k| {
                    let on = bits.as_ref().is_some_and(|r| r.start + k < r.end && b.d[r.start + k] != 0);
                    obmats.get(k).copied().filter(|&a| on && a != 0)
                })
                .collect();
            placements.entry(data).or_default().push(Placement { m, mats });
        }
    }
    let mut out = ModelData::default();
    out.materials.push(Default::default());
    // Material address -> index in `out.materials`.
    let mut mat_index: HashMap<u64, u32> = HashMap::new();
    let addrs: HashMap<usize, u64> = b.by_addr.iter().map(|(&a, &i)| (i, a)).collect();
    for (i, blk) in b.blocks.iter().enumerate() {
        if &blk.code[..2] != b"ME" || blk.sdna != me_sdna || blk.count == 0 {
            continue;
        }
        let me = blk.data.start;
        let Some(g) = mesh_geometry(&b, me_sdna, me) else { continue };
        let totcol = int_of(&b, me_sdna, me, &["totcol"]).unwrap_or(0);
        let mesh_mats = b.ptr_array(b.ptr(me_sdna, me, "mat"), totcol);
        let default = || vec![Placement { m: IDENTITY, mats: Vec::new() }];
        let places = addrs.get(&i).and_then(|a| placements.remove(a)).unwrap_or_else(default);
        out.file_vertices += g.pos.len();
        // Split vertices per distinct (vertex, UV) so seams keep their UVs.
        let mut corner_ix: HashMap<(u32, u32, u32), u32> = HashMap::new();
        let mut verts: Vec<u32> = Vec::new();
        let mut vuv: Vec<[f32; 2]> = Vec::new();
        let mut polys: Vec<(Vec<u32>, u32)> = Vec::new();
        for p in &g.polys {
            let ids = p
                .verts
                .iter()
                .enumerate()
                .map(|(k, &v)| {
                    let uv = match (&g.uvs, p.first_corner) {
                        (Some(u), Some(c)) => u.get(c + k).copied(),
                        _ => None,
                    };
                    let key = uv.map_or((v, 0, 0), |u| (v, u[0].to_bits(), u[1].to_bits()));
                    *corner_ix.entry(key).or_insert_with(|| {
                        verts.push(v);
                        // Blender UVs have v up; ModelData uses image space.
                        vuv.push(uv.map_or([0., 0.], |u| [u[0], 1. - u[1]]));
                        verts.len() as u32 - 1
                    })
                })
                .collect();
            polys.push((ids, p.mat));
        }
        let has_uv = g.uvs.is_some();
        for place in places {
            let mut slot_mat = Vec::with_capacity(totcol);
            for k in 0..totcol.max(place.mats.len()) {
                let a = place.mats.get(k).copied().flatten().or_else(|| mesh_mats.get(k).copied().filter(|&a| a != 0));
                let ix = a.map_or(0, |a| {
                    *mat_index.entry(a).or_insert_with(|| {
                        out.materials.push(material(&b, a, dir));
                        out.materials.len() as u32 - 1
                    })
                });
                slot_mat.push(ix);
            }
            // Z-up -> Y-up: (x, y, z) -> (x, z, -y).
            let p: Vec<V3> =
                verts.iter().map(|&v| transform(&place.m, g.pos[v as usize])).map(|p| [p[0], p[2], -p[1]]).collect();
            let mut tris = Vec::new();
            for (poly, slot) in &polys {
                let m = slot_mat.get(*slot as usize).copied().unwrap_or(0);
                for k in 1..poly.len() - 1 {
                    tris.push(([poly[0], poly[k], poly[k + 1]], m));
                }
            }
            out.push(p, Vec::new(), if has_uv { vuv.clone() } else { Vec::new() }, tris);
        }
    }
    if out.meshes == 0 {
        return Err(err("no mesh data (or an unsupported mesh layout)"));
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Writes a minimal little-endian 64-bit .blend with the classic mesh
    /// layout: one quad (`MVert`/`MPoly`/`MLoop`) and an object moving it.
    pub fn quad_blend() -> Vec<u8> {
        let names = ["*mvert", "*mpoly", "*mloop", "totvert", "totpoly", "totloop", "co[3]", "loopstart", "mat_nr", "v", "e", "*data", "obmat[4][4]"];
        let types = ["char", "short", "int", "float", "Mesh", "MVert", "MPoly", "MLoop", "Object"];
        let tlen: [u16; 9] = [1, 2, 4, 4, 36, 12, 10, 8, 72];
        let structs: [(u16, &[(u16, u16)]); 5] = [
            (4, &[(5, 0), (6, 1), (7, 2), (2, 3), (2, 4), (2, 5)]),
            (5, &[(3, 6)]),
            (6, &[(2, 7), (2, 5), (1, 8)]),
            (7, &[(2, 9), (2, 10)]),
            (8, &[(0, 11), (3, 12)]),
        ];
        let mut dna = b"SDNANAME".to_vec();
        dna.extend((names.len() as u32).to_le_bytes());
        for n in names {
            dna.extend(n.as_bytes());
            dna.push(0);
        }
        while dna.len() % 4 != 0 {
            dna.push(0);
        }
        dna.extend(b"TYPE");
        dna.extend((types.len() as u32).to_le_bytes());
        for t in types {
            dna.extend(t.as_bytes());
            dna.push(0);
        }
        while dna.len() % 4 != 0 {
            dna.push(0);
        }
        dna.extend(b"TLEN");
        for l in tlen {
            dna.extend(l.to_le_bytes());
        }
        while dna.len() % 4 != 0 {
            dna.push(0);
        }
        dna.extend(b"STRC");
        dna.extend((structs.len() as u32).to_le_bytes());
        for (ty, fields) in structs {
            dna.extend(ty.to_le_bytes());
            dna.extend((fields.len() as u16).to_le_bytes());
            for (t, n) in fields {
                dna.extend(t.to_le_bytes());
                dna.extend(n.to_le_bytes());
            }
        }
        let mut f = b"BLENDER-v279".to_vec();
        let block = |f: &mut Vec<u8>, code: &[u8; 4], addr: u64, sdna: u32, count: u32, data: &[u8]| {
            f.extend(code);
            f.extend((data.len() as u32).to_le_bytes());
            f.extend(addr.to_le_bytes());
            f.extend(sdna.to_le_bytes());
            f.extend(count.to_le_bytes());
            f.extend(data);
        };
        let mut me = Vec::new();
        for p in [0x100u64, 0x200, 0x300] {
            me.extend(p.to_le_bytes());
        }
        for n in [4i32, 1, 4] {
            me.extend(n.to_le_bytes());
        }
        let verts: Vec<u8> = [[0f32, 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]]
            .iter()
            .flat_map(|v| v.iter().flat_map(|c| c.to_le_bytes()))
            .collect();
        let mut poly = Vec::new();
        poly.extend(0i32.to_le_bytes());
        poly.extend(4i32.to_le_bytes());
        poly.extend(0i16.to_le_bytes());
        let loops: Vec<u8> = (0..4i32).flat_map(|v| [v.to_le_bytes(), 0i32.to_le_bytes()].concat()).collect();
        let mut ob = 0x10u64.to_le_bytes().to_vec();
        let mut m = [[0f32; 4]; 4];
        for i in 0..4 {
            m[i][i] = 1.;
        }
        m[3][2] = 5.; // z += 5 (becomes y in Y-up)
        ob.extend(m.iter().flat_map(|c| c.iter().flat_map(|v| v.to_le_bytes())));
        block(&mut f, b"OB\0\0", 0x20, 4, 1, &ob);
        block(&mut f, b"ME\0\0", 0x10, 0, 1, &me);
        block(&mut f, b"DATA", 0x100, 1, 4, &verts);
        block(&mut f, b"DATA", 0x200, 2, 1, &poly);
        block(&mut f, b"DATA", 0x300, 3, 4, &loops);
        block(&mut f, b"DNA1", 0x400, 0, 1, &dna);
        block(&mut f, b"ENDB", 0, 0, 0, &[]);
        f
    }

    #[test]
    fn classic_quad_with_object_matrix() {
        let m = from_bytes(quad_blend()).unwrap();
        assert_eq!(m.meshes, 1);
        assert_eq!(m.file_vertices, 4);
        assert_eq!(m.triangles.len(), 2);
        // Object z offset 5 -> Y-up y = 5; vertex y 1 -> z -1.
        assert_eq!(m.positions[2], [1., 5., -1.]);
    }

    fn fixtures() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
    }

    fn color_px(t: &TexSrc) -> [u8; 4] {
        match t {
            TexSrc::File(p) => image::open(p).unwrap().to_rgba8().get_pixel(0, 0).0,
            TexSrc::Image(i) => i.to_rgba8().get_pixel(0, 0).0,
        }
    }

    /// Blender 4.5 file saved with "Compress" (Zstandard): 2-quad strip with
    /// a UV map and two materials (Base Color texture; normal map).
    #[test]
    fn zstd_blender45_uvs_and_textures() {
        let m = load(&fixtures().join("uv_tex_zstd.blend")).unwrap();
        assert_eq!(m.file_vertices, 6);
        assert_eq!(m.triangles.len(), 4);
        // Default + ColorMat + NormalMat.
        assert_eq!(m.materials.len(), 3);
        let uvs = m.uvs.as_ref().expect("uvs");
        // u = x / 2, v = 1 - y (image space); Y-up turns Blender y into -z.
        for (p, uv) in m.positions.iter().zip(uvs) {
            assert!((uv[0] - p[0] / 2.).abs() < 1e-5, "{p:?} {uv:?}");
            assert!((uv[1] - (1. + p[2])).abs() < 1e-5, "{p:?} {uv:?}");
        }
        let mats: std::collections::HashSet<u32> = m.tri_mat.iter().copied().collect();
        assert_eq!(mats, [1, 2].into());
        let c = m.materials[1].color.as_ref().expect("colour map");
        assert!(matches!(c, TexSrc::File(p) if p.ends_with("checker.png")));
        // Top-left texel: Blender rows start at the bottom, so it is blue.
        assert_eq!(color_px(c), [0, 0, 255, 255]);
        assert_eq!(m.materials[1].base[..3], [1., 1., 1.]);
        assert!(m.materials[2].normal.is_some());
        assert!(m.materials[2].color.is_none());
        // Unlinked Principled Base Color (0.2, 0.4, 0.6).
        assert!((m.materials[2].base[1] - 0.4).abs() < 1e-5);
    }

    /// The same file decompressed: the uncompressed path gives the same mesh.
    #[test]
    fn uncompressed_matches_zstd() {
        let raw = decompress(std::fs::read(fixtures().join("uv_tex_zstd.blend")).unwrap()).unwrap();
        assert!(raw.starts_with(b"BLENDER"));
        let a = from_bytes_in(raw, Some(&fixtures())).unwrap();
        let b = load(&fixtures().join("uv_tex_zstd.blend")).unwrap();
        assert_eq!(a.positions, b.positions);
        assert_eq!(a.uvs, b.uvs);
        assert_eq!(a.tri_mat, b.tri_mat);
    }

    /// Texture packed into a zstd .blend whose image path does not exist.
    #[test]
    fn packed_texture() {
        let m = load(&fixtures().join("packed.blend")).unwrap();
        assert_eq!(m.file_vertices, 8);
        assert_eq!(m.triangles.len(), 12);
        assert!(m.uvs.is_some());
        let c = m.materials[1].color.as_ref().expect("packed colour map");
        assert!(matches!(c, TexSrc::Image(_)));
        // Top-left texel: Blender rows start at the bottom, so it is blue.
        assert_eq!(color_px(c), [0, 0, 255, 255]);
    }

    #[test]
    fn rejects_non_blend() {
        assert!(from_bytes(b"BLENDIX".to_vec()).is_err());
        assert!(from_bytes(b"BLENDER-v279".to_vec()).is_err());
    }
}
