//! FBX reader (binary 6.1–7.7 and ASCII), written from the public format
//! descriptions (Blender's `io_scene_fbx` notes and the community "FBX binary
//! file format specification"). It extracts mesh geometry, file normals,
//! UVs, per-polygon materials, material colours, texture file names and
//! node transforms. Animation, skinning and NURBS are ignored.
use crate::Preview3dError;
use crate::model::{IDENTITY, MatDesc, ModelData, TexSrc, V3, mul4, transform, transform_dir};
use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

#[derive(Debug, Clone)]
pub enum Prop {
    I(i64),
    F(f64),
    S(String),
    IArr(Vec<i64>),
    FArr(Vec<f64>),
    Raw(Vec<u8>),
}

#[derive(Debug, Clone, Default)]
pub struct Node {
    pub name: String,
    pub props: Vec<Prop>,
    pub children: Vec<Node>,
}

impl Node {
    fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }
    fn str_prop(&self, i: usize) -> Option<&str> {
        match self.props.get(i)? {
            Prop::S(s) => Some(s),
            _ => None,
        }
    }
    fn f64s(&self) -> Vec<f64> {
        let mut out = Vec::new();
        for p in &self.props {
            match p {
                Prop::F(f) => out.push(*f),
                Prop::I(i) => out.push(*i as f64),
                Prop::FArr(a) => out.extend(a),
                Prop::IArr(a) => out.extend(a.iter().map(|&i| i as f64)),
                _ => {}
            }
        }
        out
    }
    fn i64s(&self) -> Vec<i64> {
        let mut out = Vec::new();
        for p in &self.props {
            match p {
                Prop::I(i) => out.push(*i),
                Prop::F(f) => out.push(*f as i64),
                Prop::IArr(a) => out.extend(a),
                Prop::FArr(a) => out.extend(a.iter().map(|&f| f as i64)),
                _ => {}
            }
        }
        out
    }
    fn child_str(&self, name: &str) -> Option<&str> {
        self.child(name).and_then(|c| c.str_prop(0))
    }
    /// Object id as a string (int ids in 7.x, names in 6.x).
    fn id(&self) -> Option<String> {
        Some(match self.props.first()? {
            Prop::I(i) => i.to_string(),
            Prop::S(s) => s.clone(),
            _ => return None,
        })
    }
    /// `Properties70`/`Properties60` entry values after the name/type strings.
    fn p70(&self, key: &str) -> Option<Vec<f64>> {
        let props = self.child("Properties70").or_else(|| self.child("Properties60"))?;
        props.children.iter().find(|p| p.str_prop(0) == Some(key)).map(|p| {
            p.props
                .iter()
                .skip(1)
                .filter_map(|v| match v {
                    Prop::F(f) => Some(*f),
                    Prop::I(i) => Some(*i as f64),
                    _ => None,
                })
                .collect()
        })
    }
}

// ------------------------------------------------------------ binary

const BIN_MAGIC: &[u8] = b"Kaydara FBX Binary  \0";

struct Bin<'a> {
    d: &'a [u8],
    wide: bool,
}

fn err(s: &str) -> Preview3dError {
    Preview3dError::Load(format!("FBX: {s}"))
}

impl<'a> Bin<'a> {
    fn get(&self, at: usize, n: usize) -> Result<&'a [u8], Preview3dError> {
        self.d.get(at..at.checked_add(n).ok_or_else(|| err("bad offset"))?).ok_or_else(|| err("truncated file"))
    }
    fn u32(&self, at: usize) -> Result<u32, Preview3dError> {
        Ok(u32::from_le_bytes(self.get(at, 4)?.try_into().unwrap()))
    }
    fn uint(&self, at: usize) -> Result<(u64, usize), Preview3dError> {
        if self.wide {
            Ok((u64::from_le_bytes(self.get(at, 8)?.try_into().unwrap()), at + 8))
        } else {
            Ok((self.u32(at)? as u64, at + 4))
        }
    }

    /// Parses the node at `at`; returns None for the null terminator record.
    fn node(&self, at: usize, depth: usize) -> Result<(Option<Node>, usize), Preview3dError> {
        if depth > 64 {
            return Err(err("nesting too deep"));
        }
        let (end, p) = self.uint(at)?;
        let (nprops, p) = self.uint(p)?;
        let (plen, p) = self.uint(p)?;
        let nlen = *self.get(p, 1)?.first().unwrap() as usize;
        let header = p + 1 - at;
        if end == 0 && nprops == 0 && plen == 0 && nlen == 0 {
            return Ok((None, at + header));
        }
        let end = end as usize;
        if end <= at || end > self.d.len() {
            return Err(err("bad node end offset"));
        }
        let name = String::from_utf8_lossy(self.get(p + 1, nlen)?).into_owned();
        let mut q = p + 1 + nlen;
        let props_end = q + plen as usize;
        let mut props = Vec::with_capacity(nprops.min(1024) as usize);
        for _ in 0..nprops {
            let (prop, next) = self.prop(q)?;
            props.push(prop);
            q = next;
        }
        q = props_end;
        let mut children = Vec::new();
        while q < end {
            let (child, next) = self.node(q, depth + 1)?;
            q = next;
            match child {
                Some(c) => children.push(c),
                None => break,
            }
        }
        Ok((Some(Node { name, props, children }), end))
    }

    fn prop(&self, at: usize) -> Result<(Prop, usize), Preview3dError> {
        let t = self.get(at, 1)?[0];
        let p = at + 1;
        let le = |n: usize| self.get(p, n);
        Ok(match t {
            b'Y' => (Prop::I(i16::from_le_bytes(le(2)?.try_into().unwrap()) as i64), p + 2),
            b'C' => (Prop::I(le(1)?[0] as i64), p + 1),
            b'I' => (Prop::I(i32::from_le_bytes(le(4)?.try_into().unwrap()) as i64), p + 4),
            b'F' => (Prop::F(f32::from_le_bytes(le(4)?.try_into().unwrap()) as f64), p + 4),
            b'D' => (Prop::F(f64::from_le_bytes(le(8)?.try_into().unwrap())), p + 8),
            b'L' => (Prop::I(i64::from_le_bytes(le(8)?.try_into().unwrap())), p + 8),
            b'S' | b'R' => {
                let n = self.u32(p)? as usize;
                let data = self.get(p + 4, n)?;
                let prop = if t == b'S' {
                    Prop::S(String::from_utf8_lossy(data).into_owned())
                } else {
                    Prop::Raw(data.to_vec())
                };
                (prop, p + 4 + n)
            }
            b'f' | b'd' | b'l' | b'i' | b'b' => {
                let count = self.u32(p)? as usize;
                let enc = self.u32(p + 4)?;
                let clen = self.u32(p + 8)? as usize;
                let raw = self.get(p + 12, clen)?;
                let elem = match t {
                    b'f' | b'i' => 4,
                    b'd' | b'l' => 8,
                    _ => 1,
                };
                let want = count.checked_mul(elem).ok_or_else(|| err("array too large"))?;
                if want > 1 << 30 {
                    return Err(err("array too large"));
                }
                let data = match enc {
                    0 => raw.to_vec(),
                    1 => {
                        let mut out = Vec::with_capacity(want);
                        flate2::read::ZlibDecoder::new(raw)
                            .take(want as u64)
                            .read_to_end(&mut out)
                            .map_err(|e| err(&format!("array inflate: {e}")))?;
                        out
                    }
                    _ => return Err(err("unknown array encoding")),
                };
                if data.len() < want {
                    return Err(err("short array"));
                }
                let prop = match t {
                    b'f' => Prop::FArr(data.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap()) as f64).collect()),
                    b'd' => Prop::FArr(data.chunks_exact(8).map(|c| f64::from_le_bytes(c.try_into().unwrap())).collect()),
                    b'l' => Prop::IArr(data.chunks_exact(8).map(|c| i64::from_le_bytes(c.try_into().unwrap())).collect()),
                    b'i' => Prop::IArr(data.chunks_exact(4).map(|c| i32::from_le_bytes(c.try_into().unwrap()) as i64).collect()),
                    _ => Prop::IArr(data.iter().map(|&b| b as i64).collect()),
                };
                (prop, p + 12 + clen)
            }
            _ => return Err(err(&format!("unknown property type {t:#x}"))),
        })
    }
}

fn parse_binary(d: &[u8]) -> Result<Node, Preview3dError> {
    let version = u32::from_le_bytes(d.get(23..27).ok_or_else(|| err("truncated header"))?.try_into().unwrap());
    let bin = Bin { d, wide: version >= 7500 };
    let mut root = Node::default();
    let mut at = 27;
    // The footer follows the top-level null record.
    while at < d.len() {
        let (node, next) = bin.node(at, 0)?;
        match node {
            Some(n) => root.children.push(n),
            None => break,
        }
        at = next;
    }
    Ok(root)
}

// ------------------------------------------------------------ ASCII

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Key(String),
    Str(String),
    Num(f64, bool),
    Word(String),
    Star(usize),
    Comma,
    Open,
    Close,
}

fn tokenize(s: &str) -> Vec<Tok> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        match c {
            b';' => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b' ' | b'\t' | b'\r' | b'\n' => i += 1,
            b',' => {
                out.push(Tok::Comma);
                i += 1
            }
            b'{' => {
                out.push(Tok::Open);
                i += 1
            }
            b'}' => {
                out.push(Tok::Close);
                i += 1
            }
            b'"' => {
                let start = i + 1;
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += 1;
                }
                out.push(Tok::Str(s[start..i.min(b.len())].to_string()));
                i += 1;
            }
            b'*' => {
                let start = i + 1;
                i += 1;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
                out.push(Tok::Star(s[start..i].parse().unwrap_or(0)));
            }
            _ => {
                let start = i;
                while i < b.len() && !matches!(b[i], b' ' | b'\t' | b'\r' | b'\n' | b',' | b'{' | b'}' | b':' | b'"' | b';') {
                    i += 1;
                }
                if i == start {
                    i += 1; // stray ':'
                    continue;
                }
                let word = &s[start..i];
                if i < b.len() && b[i] == b':' {
                    out.push(Tok::Key(word.to_string()));
                    i += 1;
                } else if let Ok(v) = word.parse::<f64>() {
                    let int = !word.contains(['.', 'e', 'E']);
                    out.push(Tok::Num(v, int));
                } else {
                    out.push(Tok::Word(word.to_string()));
                }
            }
        }
    }
    out
}

fn parse_nodes(toks: &[Tok], i: &mut usize, depth: usize, out: &mut Vec<Node>) {
    while *i < toks.len() {
        match &toks[*i] {
            Tok::Close => {
                *i += 1;
                return;
            }
            Tok::Key(k) => {
                *i += 1;
                let mut node = Node { name: k.clone(), ..Default::default() };
                let mut expect_value = true;
                while *i < toks.len() {
                    match &toks[*i] {
                        Tok::Comma => expect_value = true,
                        Tok::Str(s) if expect_value => node.props.push(Prop::S(s.clone())),
                        Tok::Word(s) if expect_value => node.props.push(Prop::S(s.clone())),
                        Tok::Num(v, int) if expect_value => {
                            node.props.push(if *int { Prop::I(*v as i64) } else { Prop::F(*v) })
                        }
                        Tok::Star(_) => {}
                        _ => break,
                    }
                    if !matches!(toks[*i], Tok::Comma | Tok::Star(_)) {
                        expect_value = false;
                    }
                    *i += 1;
                }
                if *i < toks.len() && toks[*i] == Tok::Open {
                    *i += 1;
                    if depth < 64 {
                        parse_nodes(toks, i, depth + 1, &mut node.children);
                    }
                }
                // 7.x ASCII arrays: `Vertices: *N { a: ... }`.
                if node.props.is_empty() && node.children.len() == 1 && node.children[0].name == "a" {
                    node.props = std::mem::take(&mut node.children[0].props);
                    node.children.clear();
                }
                out.push(node);
            }
            _ => *i += 1,
        }
    }
}

fn parse_ascii(s: &str) -> Node {
    let toks = tokenize(s);
    let mut root = Node::default();
    let mut i = 0;
    parse_nodes(&toks, &mut i, 0, &mut root.children);
    root
}

pub fn parse(d: &[u8]) -> Result<Node, Preview3dError> {
    if d.starts_with(BIN_MAGIC) {
        parse_binary(d)
    } else {
        let s = String::from_utf8_lossy(d);
        let root = parse_ascii(&s);
        if root.children.is_empty() {
            return Err(err("not an FBX file"));
        }
        Ok(root)
    }
}

// ------------------------------------------------------------ scene

fn rot_xyz(deg: [f64; 3]) -> [[f32; 4]; 4] {
    // FBX default rotation order eXYZ: R = Rz * Ry * Rx (X applied first).
    let (x, y, z) = (deg[0].to_radians() as f32, deg[1].to_radians() as f32, deg[2].to_radians() as f32);
    let rx = [[1., 0., 0., 0.], [0., x.cos(), x.sin(), 0.], [0., -x.sin(), x.cos(), 0.], [0., 0., 0., 1.]];
    let ry = [[y.cos(), 0., -y.sin(), 0.], [0., 1., 0., 0.], [y.sin(), 0., y.cos(), 0.], [0., 0., 0., 1.]];
    let rz = [[z.cos(), z.sin(), 0., 0.], [-z.sin(), z.cos(), 0., 0.], [0., 0., 1., 0.], [0., 0., 0., 1.]];
    mul4(&rz, &mul4(&ry, &rx))
}

fn local_matrix(model: &Node) -> [[f32; 4]; 4] {
    let v3 = |k: &str, d: f64| {
        let v = model.p70(k).unwrap_or_default();
        [v.first().copied().unwrap_or(d), v.get(1).copied().unwrap_or(d), v.get(2).copied().unwrap_or(d)]
    };
    let t = v3("Lcl Translation", 0.);
    let r = v3("Lcl Rotation", 0.);
    let s = v3("Lcl Scaling", 1.);
    let pre = v3("PreRotation", 0.);
    let mut tm = IDENTITY;
    tm[3] = [t[0] as f32, t[1] as f32, t[2] as f32, 1.];
    let mut sm = IDENTITY;
    sm[0][0] = s[0] as f32;
    sm[1][1] = s[1] as f32;
    sm[2][2] = s[2] as f32;
    mul4(&tm, &mul4(&rot_xyz(pre), &mul4(&rot_xyz(r), &sm)))
}

/// Per-corner values of a layer element (normals: 3, UVs: 2 components).
fn layer_values(
    layer: &Node,
    data_key: &str,
    index_key: &str,
    comps: usize,
    poly_verts: &[usize],
) -> Option<Vec<Vec<f64>>> {
    let data = layer.child(data_key)?.f64s();
    let mapping = layer.child_str("MappingInformationType").unwrap_or("ByPolygonVertex");
    let reference = layer.child_str("ReferenceInformationType").unwrap_or("Direct");
    let index = layer.child(index_key).map(|n| n.i64s());
    let get = |i: usize| -> Option<Vec<f64>> {
        let i = match (&index, reference) {
            (Some(ix), r) if r != "Direct" => usize::try_from(*ix.get(i)?).ok()?,
            _ => i,
        };
        data.get(i * comps..i * comps + comps).map(|s| s.to_vec())
    };
    let n = poly_verts.len();
    let out: Option<Vec<Vec<f64>>> = match mapping {
        "ByPolygonVertex" => (0..n).map(get).collect(),
        "ByVertice" | "ByVertex" => poly_verts.iter().map(|&v| get(v)).collect(),
        "AllSame" => {
            let v = get(0)?;
            Some(vec![v; n])
        }
        _ => None,
    };
    out
}

fn resolve_texture(tex: &Node, dir: &Path) -> Option<TexSrc> {
    let names = ["RelativeFilename", "RelativeFileName", "FileName", "Filename"];
    let mut cands = Vec::new();
    for n in names {
        if let Some(s) = tex.child_str(n) {
            if !s.is_empty() {
                cands.push(s.replace('\\', "/"));
            }
        }
    }
    for c in &cands {
        let p = Path::new(c);
        let p = if p.is_absolute() { p.to_path_buf() } else { dir.join(p) };
        if p.is_file() {
            return Some(TexSrc::File(p));
        }
    }
    for c in &cands {
        if let Some(base) = Path::new(c).file_name() {
            for sub in ["", "textures", "Textures", "maps", "Maps"] {
                let p = dir.join(sub).join(base);
                if p.is_file() {
                    return Some(TexSrc::File(p));
                }
            }
        }
    }
    None
}

pub fn load(path: &Path) -> Result<ModelData, Preview3dError> {
    let bytes = std::fs::read(path).map_err(|e| Preview3dError::Load(e.to_string()))?;
    let root = parse(&bytes)?;
    build(&root, path.parent().unwrap_or(Path::new(".")))
}

pub(crate) fn build(root: &Node, dir: &Path) -> Result<ModelData, Preview3dError> {
    let objects = root.child("Objects").ok_or_else(|| err("no Objects section"))?;
    let mut by_id: HashMap<String, &Node> = HashMap::new();
    for o in &objects.children {
        if let Some(id) = o.id() {
            by_id.insert(id, o);
        }
    }
    // child -> parents, and parent -> [(child, property)] in file order.
    let mut parents: HashMap<String, Vec<String>> = HashMap::new();
    let mut children: HashMap<String, Vec<(String, String)>> = HashMap::new();
    if let Some(conns) = root.child("Connections") {
        for c in conns.children.iter().filter(|c| c.name == "C" || c.name == "Connect") {
            let ids: Vec<String> = c
                .props
                .iter()
                .skip(1)
                .take(2)
                .filter_map(|p| match p {
                    Prop::I(i) => Some(i.to_string()),
                    Prop::S(s) => Some(s.clone()),
                    _ => None,
                })
                .collect();
            if ids.len() < 2 {
                continue;
            }
            let prop = c.str_prop(3).unwrap_or("").to_string();
            parents.entry(ids[0].clone()).or_default().push(ids[1].clone());
            children.entry(ids[1].clone()).or_default().push((ids[0].clone(), prop));
        }
    }
    let world = |mut id: String| {
        let mut m = IDENTITY;
        for _ in 0..64 {
            let Some(node) = by_id.get(&id) else { break };
            if node.name != "Model" {
                break;
            }
            m = mul4(&local_matrix(node), &m);
            match parents.get(&id).and_then(|p| p.iter().find(|p| by_id.get(*p).is_some_and(|n| n.name == "Model"))) {
                Some(p) => id = p.clone(),
                None => break,
            }
        }
        m
    };
    // Z-up files (3ds Max, Blender exports with that setting) are turned Y-up.
    let up = root.child("GlobalSettings").and_then(|g| g.p70("UpAxis")).and_then(|v| v.first().copied()).unwrap_or(1.);
    let up_sign = root.child("GlobalSettings").and_then(|g| g.p70("UpAxisSign")).and_then(|v| v.first().copied()).unwrap_or(1.);
    let mut axis = IDENTITY;
    if up == 2. {
        axis = [[1., 0., 0., 0.], [0., 0., -1., 0.], [0., 1., 0., 0.], [0., 0., 0., 1.]];
    }
    if up_sign < 0. {
        axis = mul4(&[[1., 0., 0., 0.], [0., -1., 0., 0.], [0., 0., -1., 0.], [0., 0., 0., 1.]], &axis);
    }

    let mut out = ModelData::default();
    let mut mat_index: HashMap<String, u32> = HashMap::new();
    let mut material = |id: &str, out: &mut ModelData| -> u32 {
        if let Some(&i) = mat_index.get(id) {
            return i;
        }
        let mut d = MatDesc::default();
        if let Some(m) = by_id.get(id) {
            let col = m.p70("DiffuseColor").or_else(|| m.p70("Diffuse"));
            if let Some(c) = col.filter(|c| c.len() >= 3) {
                d.base = [c[0] as f32, c[1] as f32, c[2] as f32, 1.];
            }
            for (tex_id, prop) in children.get(id).into_iter().flatten() {
                let Some(t) = by_id.get(tex_id).filter(|t| t.name == "Texture") else { continue };
                let p = prop.to_ascii_lowercase();
                if p.contains("diffuse") || p.contains("basecolor") || p.contains("base_color") {
                    if d.color.is_none() {
                        d.color = resolve_texture(t, dir);
                    }
                } else if (p.contains("normal") || p.contains("bump")) && d.normal.is_none() {
                    d.normal = resolve_texture(t, dir);
                }
            }
            if d.color.is_some() {
                d.base = [1., 1., 1., 1.];
            }
        }
        let i = out.materials.len() as u32;
        out.materials.push(d);
        mat_index.insert(id.to_string(), i);
        i
    };

    // (geometry node, owning model id). 7.x: Geometry objects connected to a
    // Model; 6.x: the Model node itself carries the mesh.
    let mut geoms: Vec<(&Node, Option<String>)> = Vec::new();
    for o in &objects.children {
        let is_mesh = o.child("Vertices").is_some() && o.child("PolygonVertexIndex").is_some();
        if !is_mesh {
            continue;
        }
        let id = o.id();
        if o.name == "Geometry" {
            let models: Vec<String> = id
                .as_ref()
                .and_then(|i| parents.get(i))
                .map(|p| p.iter().filter(|p| by_id.get(*p).is_some_and(|n| n.name == "Model")).cloned().collect())
                .unwrap_or_default();
            if models.is_empty() {
                geoms.push((o, None));
            }
            for m in models {
                geoms.push((o, Some(m)));
            }
        } else if o.name == "Model" {
            geoms.push((o, id));
        }
    }
    let default_mat = {
        let i = out.materials.len() as u32;
        out.materials.push(MatDesc::default());
        i
    };
    for (g, model) in geoms {
        let verts = g.child("Vertices").map(|n| n.f64s()).unwrap_or_default();
        let pvi = g.child("PolygonVertexIndex").map(|n| n.i64s()).unwrap_or_default();
        let m = mul4(&axis, &model.clone().map(&world).unwrap_or(IDENTITY));
        let model_mats: Vec<u32> = model
            .as_ref()
            .and_then(|id| children.get(id))
            .map(|c| {
                c.iter()
                    .filter(|(cid, _)| by_id.get(cid).is_some_and(|n| n.name == "Material"))
                    .map(|(cid, _)| cid.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
            .iter()
            .map(|id| material(id, &mut out))
            .collect();
        let nverts = verts.len() / 3;
        // Corners: vertex index per polygon-vertex; polygon boundaries.
        let mut corners = Vec::with_capacity(pvi.len());
        let mut polys: Vec<(usize, usize)> = Vec::new();
        let mut start = 0;
        for (k, &raw) in pvi.iter().enumerate() {
            let (v, end) = if raw < 0 { ((!raw) as usize, true) } else { (raw as usize, false) };
            corners.push(v.min(nverts.saturating_sub(1)));
            if end {
                polys.push((start, k + 1));
                start = k + 1;
            }
        }
        if corners.iter().any(|&v| v >= nverts) || nverts == 0 {
            continue;
        }
        let normals = g.child("LayerElementNormal").and_then(|l| layer_values(l, "Normals", "NormalsIndex", 3, &corners));
        let uvs = g.child("LayerElementUV").and_then(|l| layer_values(l, "UV", "UVIndex", 2, &corners));
        let poly_mat: Vec<u32> = match g.child("LayerElementMaterial") {
            Some(l) => {
                let ids = l.child("Materials").map(|n| n.i64s()).unwrap_or_default();
                let all_same = l.child_str("MappingInformationType") == Some("AllSame");
                (0..polys.len())
                    .map(|p| {
                        let i = if all_same { ids.first() } else { ids.get(p) }.copied().unwrap_or(0);
                        usize::try_from(i).ok().and_then(|i| model_mats.get(i)).copied().unwrap_or(default_mat)
                    })
                    .collect()
            }
            None => vec![model_mats.first().copied().unwrap_or(default_mat); polys.len()],
        };
        let pos: Vec<V3> = corners
            .iter()
            .map(|&v| transform(&m, [verts[v * 3] as f32, verts[v * 3 + 1] as f32, verts[v * 3 + 2] as f32]))
            .collect();
        let nrm: Vec<V3> = normals
            .map(|n| n.iter().map(|n| transform_dir(&m, [n[0] as f32, n[1] as f32, n[2] as f32])).collect())
            .unwrap_or_default();
        let uv: Vec<[f32; 2]> = uvs.map(|u| u.iter().map(|u| [u[0] as f32, 1. - u[1] as f32]).collect()).unwrap_or_default();
        let mut tris = Vec::new();
        for (p, &(s, e)) in polys.iter().enumerate() {
            for k in s + 1..e.saturating_sub(1) {
                tris.push(([s as u32, k as u32, k as u32 + 1], poly_mat[p]));
            }
        }
        out.file_vertices += nverts;
        out.push(pos, nrm, uv, tris);
    }
    if out.meshes == 0 {
        return Err(err("no mesh geometry"));
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub const ASCII_CUBE_FACE: &str = r#"; FBX 7.4.0 project file
FBXHeaderExtension:  {
	FBXHeaderVersion: 1003
}
GlobalSettings:  {
	Properties70:  {
		P: "UpAxis", "int", "Integer", "",1
	}
}
Objects:  {
	Geometry: 100, "Geometry::Quad", "Mesh" {
		Vertices: *12 {
			a: -1,-1,0,1,-1,0,1,1,0,-1,1,0
		}
		PolygonVertexIndex: *4 {
			a: 0,1,2,-4
		}
		LayerElementNormal: 0 {
			MappingInformationType: "ByPolygonVertex"
			ReferenceInformationType: "Direct"
			Normals: *12 {
				a: 0,0,1,0,0,1,0,0,1,0,0,1
			}
		}
		LayerElementUV: 0 {
			MappingInformationType: "ByPolygonVertex"
			ReferenceInformationType: "IndexToDirect"
			UV: *8 {
				a: 0,0,1,0,1,1,0,1
			}
			UVIndex: *4 {
				a: 0,1,2,3
			}
		}
	}
	Model: 200, "Model::Quad", "Mesh" {
		Properties70:  {
			P: "Lcl Translation", "Lcl Translation", "", "A",5,0,0
		}
	}
	Material: 300, "Material::Red", "" {
		Properties70:  {
			P: "DiffuseColor", "Color", "", "A",0.8,0.1,0.1
		}
	}
}
Connections:  {
	C: "OO",100,200
	C: "OO",200,0
	C: "OO",300,200
}
"#;

    #[test]
    fn ascii_quad() {
        let root = parse(ASCII_CUBE_FACE.as_bytes()).unwrap();
        let m = build(&root, Path::new(".")).unwrap();
        assert_eq!(m.meshes, 1);
        assert_eq!(m.file_vertices, 4);
        assert_eq!(m.triangles.len(), 2);
        assert_eq!(m.positions[0], [4., -1., 0.]);
        assert_eq!(m.normals.as_ref().unwrap()[2], [0., 0., 1.]);
        assert_eq!(m.uvs.as_ref().unwrap()[2], [1., 0.]);
        let red = &m.materials[m.tri_mat[0] as usize];
        assert!((red.base[0] - 0.8).abs() < 1e-6);
    }

    /// Minimal binary FBX writer for tests (version 7400, 32-bit offsets).
    pub struct W(pub Vec<u8>);
    pub enum P<'a> {
        I(i32),
        L(i64),
        S(&'a str),
        D(f64),
        DArr(&'a [f64], bool),
        IArr(&'a [i32]),
    }
    impl W {
        pub fn new() -> Self {
            let mut v = BIN_MAGIC.to_vec();
            v.extend_from_slice(&[0x1a, 0]);
            v.extend_from_slice(&7400u32.to_le_bytes());
            W(v)
        }
        pub fn node(&mut self, name: &str, props: &[P], kids: impl FnOnce(&mut W)) {
            let start = self.0.len();
            self.0.extend_from_slice(&[0; 12]);
            self.0.push(name.len() as u8);
            self.0.extend_from_slice(name.as_bytes());
            let ps = self.0.len();
            for p in props {
                match p {
                    P::I(i) => {
                        self.0.push(b'I');
                        self.0.extend_from_slice(&i.to_le_bytes())
                    }
                    P::L(i) => {
                        self.0.push(b'L');
                        self.0.extend_from_slice(&i.to_le_bytes())
                    }
                    P::D(f) => {
                        self.0.push(b'D');
                        self.0.extend_from_slice(&f.to_le_bytes())
                    }
                    P::S(s) => {
                        self.0.push(b'S');
                        self.0.extend_from_slice(&(s.len() as u32).to_le_bytes());
                        self.0.extend_from_slice(s.as_bytes())
                    }
                    P::DArr(a, zip) => {
                        self.0.push(b'd');
                        let raw: Vec<u8> = a.iter().flat_map(|f| f.to_le_bytes()).collect();
                        let data = if *zip {
                            use std::io::Write;
                            let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
                            e.write_all(&raw).unwrap();
                            e.finish().unwrap()
                        } else {
                            raw
                        };
                        self.0.extend_from_slice(&(a.len() as u32).to_le_bytes());
                        self.0.extend_from_slice(&(*zip as u32).to_le_bytes());
                        self.0.extend_from_slice(&(data.len() as u32).to_le_bytes());
                        self.0.extend_from_slice(&data)
                    }
                    P::IArr(a) => {
                        self.0.push(b'i');
                        self.0.extend_from_slice(&(a.len() as u32).to_le_bytes());
                        self.0.extend_from_slice(&0u32.to_le_bytes());
                        self.0.extend_from_slice(&((a.len() * 4) as u32).to_le_bytes());
                        for i in *a {
                            self.0.extend_from_slice(&i.to_le_bytes());
                        }
                    }
                }
            }
            let plen = (self.0.len() - ps) as u32;
            let before = self.0.len();
            kids(self);
            if self.0.len() != before {
                self.0.extend_from_slice(&[0; 13]);
            }
            let end = self.0.len() as u32;
            self.0[start..start + 4].copy_from_slice(&end.to_le_bytes());
            self.0[start + 4..start + 8].copy_from_slice(&(props.len() as u32).to_le_bytes());
            self.0[start + 8..start + 12].copy_from_slice(&plen.to_le_bytes());
        }
        pub fn finish(mut self) -> Vec<u8> {
            self.0.extend_from_slice(&[0; 13]);
            self.0
        }
    }

    /// Binary FBX with one triangle mesh (Z-up), compressed vertex array.
    pub fn binary_triangle() -> Vec<u8> {
        let mut w = W::new();
        w.node("GlobalSettings", &[], |w| {
            w.node("Properties70", &[], |w| w.node("P", &[P::S("UpAxis"), P::S("int"), P::S("Integer"), P::S(""), P::I(2)], |_| {}));
        });
        w.node("Objects", &[], |w| {
            w.node("Geometry", &[P::L(10), P::S("Tri\0\x01Geometry"), P::S("Mesh")], |w| {
                w.node("Vertices", &[P::DArr(&[0., 0., 0., 1., 0., 0., 0., 0., 2.], true)], |_| {});
                w.node("PolygonVertexIndex", &[P::IArr(&[0, 1, -3])], |_| {});
            });
            w.node("Model", &[P::L(20), P::S("Tri\0\x01Model"), P::S("Mesh")], |w| {
                w.node("Properties70", &[], |w| {
                    w.node("P", &[P::S("Lcl Scaling"), P::S("Lcl Scaling"), P::S(""), P::S("A"), P::D(1.), P::D(1.), P::D(1.)], |_| {})
                });
            });
        });
        w.node("Connections", &[], |w| {
            w.node("C", &[P::S("OO"), P::L(10), P::L(20)], |_| {});
            w.node("C", &[P::S("OO"), P::L(20), P::L(0)], |_| {});
        });
        w.finish()
    }

    #[test]
    fn binary_triangle_z_up() {
        let root = parse(&binary_triangle()).unwrap();
        let m = build(&root, Path::new(".")).unwrap();
        assert_eq!(m.triangles.len(), 1);
        assert!(m.normals.is_none());
        // Z-up (0,0,2) becomes Y-up (0,2,0).
        let top = m.positions[2];
        assert!((top[1] - 2.).abs() < 1e-6 && top[2].abs() < 1e-6, "{top:?}");
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(parse(b"Kaydara FBX Binary  \0\x1a\0\xe8\x1c\0\0\xff\xff").is_err());
        assert!(parse(b"").is_err());
    }
}
