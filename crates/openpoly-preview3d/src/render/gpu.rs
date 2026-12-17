//! GPU path for the model viewer: rasterises the mesh offscreen with wgpu
//! (the same graphics library GPUI uses), shades it with the CPU renderer's
//! model shading (`shade`, `surface`, `display` ported to WGSL) and copies
//! the frame back so the viewer can show it as a GPUI image. Materials and
//! HDRIs stay on the CPU ray-caster.
//!
//! Measured on a GTX 1060 with the 160k-triangle `fps` scene (render call
//! plus readback): see docs/viewer3d.md. Set `OPENPOLY_CPU_RENDER=1` to
//! force the CPU path.
use super::{Camera, FOV_DEG, Material, Mesh, Texture, V3, View, background, light_dir};
use crate::env::Environment;
use std::sync::{Mutex, OnceLock};
use wgpu::util::DeviceExt;

const SHADER: &str = r#"
struct Frame {
    eye: vec4<f32>,      // w: tan_half
    right: vec4<f32>,    // w: aspect
    up: vec4<f32>,       // w: near
    fwd: vec4<f32>,      // w: far
    l0: vec4<f32>,       // light direction, w: intensity
    l1: vec4<f32>,
    env: vec4<f32>,      // x: exposure
    sh: array<vec4<f32>, 9>,
};
struct Mat {
    base: vec4<f32>,     // w: roughness factor
    p: vec4<f32>,        // x: metalness factor, y: flags, z: file normals, w: has uvs
};
@group(0) @binding(0) var<uniform> f: Frame;
@group(0) @binding(1) var env_sharp: texture_2d<f32>;
@group(0) @binding(2) var env_mid: texture_2d<f32>;
@group(0) @binding(3) var env_rough: texture_2d<f32>;
@group(0) @binding(4) var env_s: sampler;
@group(1) @binding(0) var<uniform> m: Mat;
@group(1) @binding(1) var t_color: texture_2d<f32>;
@group(1) @binding(2) var t_normal: texture_2d<f32>;
@group(1) @binding(3) var t_rough: texture_2d<f32>;
@group(1) @binding(4) var t_gloss: texture_2d<f32>;
@group(1) @binding(5) var t_ao: texture_2d<f32>;
@group(1) @binding(6) var t_metal: texture_2d<f32>;
@group(1) @binding(7) var t_arm: texture_2d<f32>;
@group(1) @binding(8) var t_s: sampler;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) wpos: vec3<f32>,
    @location(1) n: vec3<f32>,
    @location(2) uv: vec2<f32>,
};
@vertex fn vs(@location(0) p: vec3<f32>, @location(1) n: vec3<f32>, @location(2) uv: vec2<f32>) -> VOut {
    let d = p - f.eye.xyz;
    let x = dot(d, f.right.xyz);
    let y = dot(d, f.up.xyz);
    let z = dot(d, f.fwd.xyz);
    let near = f.up.w;
    let far = f.fwd.w;
    var o: VOut;
    o.pos = vec4<f32>(x / (f.eye.w * f.right.w), y / f.eye.w, far * (z - near) / (far - near), z);
    o.wpos = p;
    o.n = n;
    o.uv = uv;
    return o;
}
fn has(bit: u32) -> bool { return (u32(m.p.y) & bit) != 0u; }
fn uv_of(d: vec3<f32>) -> vec2<f32> {
    return vec2<f32>(0.5 + atan2(d.x, -d.z) / 6.2831853, 0.5 - asin(clamp(d.y, -1.0, 1.0)) / 3.14159265);
}
fn env_sample(t: texture_2d<f32>, d: vec3<f32>) -> vec3<f32> {
    return textureSampleLevel(t, env_s, uv_of(d), 0.0).rgb;
}
fn env_diffuse(n: vec3<f32>) -> vec3<f32> {
    let b = array<f32, 9>(0.282095, 0.488603 * n.y, 0.488603 * n.z, 0.488603 * n.x, 1.092548 * n.x * n.y,
        1.092548 * n.y * n.z, 0.315392 * (3.0 * n.z * n.z - 1.0), 1.092548 * n.x * n.z, 0.546274 * (n.x * n.x - n.y * n.y));
    let a = array<f32, 9>(3.141593, 2.094395, 2.094395, 2.094395, 0.785398, 0.785398, 0.785398, 0.785398, 0.785398);
    var e = vec3<f32>(0.0);
    for (var i = 0; i < 9; i++) { e += a[i] * f.sh[i].xyz * b[i]; }
    return max(e, vec3<f32>(0.0)) * (f.env.x / 3.14159265);
}
fn env_specular(r: vec3<f32>, roughness: f32) -> vec3<f32> {
    let t = clamp(roughness, 0.0, 1.0);
    var c: vec3<f32>;
    if (t < 0.35) {
        c = mix(env_sample(env_sharp, r), env_sample(env_mid, r), t / 0.35);
    } else {
        c = mix(env_sample(env_mid, r), env_sample(env_rough, r), min((t - 0.35) / 0.65, 1.0));
    }
    return c * f.env.x;
}
fn hable(x: f32) -> f32 {
    let a = 0.15; let b = 0.5; let c = 0.1; let d = 0.2; let e = 0.02; let ff = 0.3;
    return ((x * (a * x + c * b) + d * e) / (x * (a * x + b) + d * ff)) - e / ff;
}
fn to_srgb(c: f32) -> f32 {
    let x = clamp(c, 0.0, 1.0);
    if (x <= 0.0031308) { return x * 12.92; }
    return 1.055 * pow(x, 1.0 / 2.4) - 0.055;
}
fn display(c: vec3<f32>) -> vec3<f32> {
    let white = 1.0 / hable(11.2);
    return vec3<f32>(to_srgb(hable(c.x * 2.0) * white), to_srgb(hable(c.y * 2.0) * white), to_srgb(hable(c.z * 2.0) * white));
}
fn light(l: vec4<f32>, n: vec3<f32>, vd: vec3<f32>, nv: f32, f0: vec3<f32>, diffuse: vec3<f32>, a2: f32, k: f32) -> vec3<f32> {
    let ld = -l.xyz;
    let nl = dot(n, ld);
    if (nl <= 0.0) { return vec3<f32>(0.0); }
    let hv = normalize(ld + vd);
    let nh = max(dot(n, hv), 0.0);
    let vh = max(dot(vd, hv), 0.0);
    let q = nh * nh * (a2 - 1.0) + 1.0;
    let d = a2 / (3.14159265 * q * q);
    let g = (nv / (nv * (1.0 - k) + k)) * (nl / (nl * (1.0 - k) + k));
    let fw = pow(1.0 - vh, 5.0);
    let fr = f0 * (1.0 - fw) + vec3<f32>(fw);
    let spec = fr * (d * g / max(4.0 * nv * nl, 1e-4));
    let kd = (vec3<f32>(1.0) - fr) / 3.14159265;
    return (kd * diffuse + spec) * (nl * l.w * 3.14159265);
}
@fragment fn fs(i: VOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let view_dir = normalize(i.wpos - f.eye.xyz);
    // Winding normal of the triangle: screen-derivative normal turned toward
    // the camera for front faces, away for back faces.
    var fc = normalize(cross(dpdx(i.wpos), dpdy(i.wpos)));
    if (dot(fc, view_dir) > 0.0) { fc = -fc; }
    let face = select(-fc, fc, front);
    var n = i.n;
    if (dot(n, n) < 1e-20 || (m.p.z < 0.5 && dot(n, face) <= 0.0)) { n = face; }
    n = normalize(n);
    if (!front) { n = -n; }
    var tangent: vec3<f32>;
    if (m.p.w > 0.5) {
        let e1 = dpdx(i.wpos); let e2 = dpdy(i.wpos);
        let d1 = dpdx(i.uv); let d2 = dpdy(i.uv);
        let r = d1.x * d2.y - d2.x * d1.y;
        var tg = vec3<f32>(1.0, 0.0, 0.0);
        if (abs(r) > 1e-12) { tg = (e1 * d2.y - e2 * d1.y) / r; }
        tangent = normalize(tg - n * dot(n, tg));
    } else {
        tangent = normalize(cross(vec3<f32>(0.0, 1.0, 0.0), n));
    }
    let uv = i.uv;
    var albedo = m.base.rgb;
    if (has(1u)) { albedo = textureSample(t_color, t_s, uv).rgb * m.base.rgb; }
    var roughness = m.base.w;
    var metalness = m.p.x;
    var ao = 1.0;
    if (has(64u)) { let a = textureSample(t_arm, t_s, uv); ao = a.r; roughness = a.g; metalness = a.b; }
    if (has(4u)) { roughness = textureSample(t_rough, t_s, uv).r; }
    else if (has(8u)) { roughness = 1.0 - textureSample(t_gloss, t_s, uv).r; }
    if (has(32u)) { metalness = textureSample(t_metal, t_s, uv).r; }
    if (has(16u)) { ao = textureSample(t_ao, t_s, uv).r; }
    var sn = n;
    if (has(2u)) {
        let s = textureSample(t_normal, t_s, uv).rgb * 2.0 - vec3<f32>(1.0);
        let b = cross(n, tangent);
        sn = normalize(tangent * s.x + b * s.y + n * max(s.z, 0.05));
    }
    roughness = clamp(roughness, 0.04, 1.0);
    metalness = clamp(metalness, 0.0, 1.0);
    // shade(): GGX direct light plus image-based light.
    let vd = -view_dir;
    let nv = max(dot(sn, vd), 1e-4);
    let f0 = mix(vec3<f32>(0.04), albedo, metalness);
    let diffuse = albedo * (1.0 - metalness);
    let a = roughness * roughness;
    let a2 = a * a;
    let k = (roughness + 1.0) * (roughness + 1.0) / 8.0;
    var c = light(f.l0, sn, vd, nv, f0, diffuse, a2, k) + light(f.l1, sn, vd, nv, f0, diffuse, a2, k);
    let r = sn * (2.0 * dot(sn, vd)) - vd;
    let rr = roughness * vec4<f32>(-1.0, -0.0275, -0.572, 0.022) + vec4<f32>(1.0, 0.0425, 1.04, -0.04);
    let a004 = min(rr.x * rr.x, exp2(-9.28 * nv)) * rr.x + rr.y;
    let sa = a004 * -1.04 + rr.z;
    let sb = a004 * 1.04 + rr.w;
    let spec_ibl = env_specular(r, roughness) * (f0 * sa + vec3<f32>(sb));
    let ibl = diffuse * env_diffuse(sn) + spec_ibl;
    c += ibl * ao;
    return vec4<f32>(display(c), 1.0);
}
"#;

const MAT_BINDINGS: u32 = 7;

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
    frame_layout: wgpu::BindGroupLayout,
    mat_layout: wgpu::BindGroupLayout,
    sampler_repeat: wgpu::Sampler,
    sampler_env: wgpu::Sampler,
    dummy: wgpu::TextureView,
    targets: Mutex<Option<Targets>>,
}

struct Targets {
    w: u32,
    h: u32,
    color: wgpu::Texture,
    depth: wgpu::TextureView,
    readback: wgpu::Buffer,
    row: u32,
}

/// A mesh and its materials uploaded to the GPU.
pub(super) struct GpuMesh {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    /// (material bind group, index range)
    draws: Vec<(wgpu::BindGroup, std::ops::Range<u32>)>,
}

/// An environment's panoramas uploaded to the GPU.
pub(crate) struct GpuEnv {
    group: wgpu::BindGroup,
    frame: wgpu::Buffer,
    sh: [[f32; 4]; 9],
    exposure: f32,
}

fn gpu() -> Option<&'static Gpu> {
    static GPU: OnceLock<Option<Gpu>> = OnceLock::new();
    GPU.get_or_init(|| {
        if std::env::var_os("OPENPOLY_CPU_RENDER").is_some_and(|v| v != "0") {
            return None;
        }
        Gpu::new()
    })
    .as_ref()
}

/// Whether model rendering runs on the GPU (an adapter was found and the
/// CPU path is not forced).
pub fn available() -> bool {
    gpu().is_some()
}

fn f16(x: f32) -> u16 {
    let b = x.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let exp = ((b >> 23) & 0xff) as i32;
    let man = b & 0x7f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | if man != 0 { 0x200 } else { 0 };
    }
    let e = exp - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = (man | 0x80_0000) >> (1 - e + 13);
        return sign | m as u16;
    }
    sign | ((e as u16) << 10) | (man >> 13) as u16
}

fn layout_entry(binding: u32, ty: wgpu::BindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::VERTEX_FRAGMENT, ty, count: None }
}
fn tex_ty() -> wgpu::BindingType {
    wgpu::BindingType::Texture {
        sample_type: wgpu::TextureSampleType::Float { filterable: true },
        view_dimension: wgpu::TextureViewDimension::D2,
        multisampled: false,
    }
}
fn uniform_ty() -> wgpu::BindingType {
    wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }
}

impl Gpu {
    fn new() -> Option<Self> {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .ok()?;
        // Software adapters are slower than the multi-core CPU renderer.
        if adapter.get_info().device_type == wgpu::DeviceType::Cpu {
            return None;
        }
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()?;
        let sampler = wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);
        let frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frame"),
            entries: &[
                layout_entry(0, uniform_ty()),
                layout_entry(1, tex_ty()),
                layout_entry(2, tex_ty()),
                layout_entry(3, tex_ty()),
                layout_entry(4, sampler),
            ],
        });
        let mut mat_entries = vec![layout_entry(0, uniform_ty())];
        mat_entries.extend((1..=MAT_BINDINGS).map(|b| layout_entry(b, tex_ty())));
        mat_entries.push(layout_entry(MAT_BINDINGS + 1, sampler));
        let mat_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("material"), entries: &mat_entries });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&frame_layout), Some(&mat_layout)],
            immediate_size: 0,
        });
        let module =
            device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("model"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 32,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::TextureFormat::Rgba8Unorm.into())],
            }),
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler_repeat = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let sampler_env = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let dummy = upload_texture(&device, &queue, 1, 1, &[[1.; 4]]);
        Some(Self {
            device,
            queue,
            pipeline,
            frame_layout,
            mat_layout,
            sampler_repeat,
            sampler_env,
            dummy,
            targets: Mutex::new(None),
        })
    }

    fn texture(&self, w: usize, h: usize, px: &[[f32; 4]]) -> wgpu::TextureView {
        upload_texture(&self.device, &self.queue, w, h, px)
    }

    fn upload_mesh(&self, mesh: &Mesh) -> GpuMesh {
        let mut verts: Vec<f32> = Vec::with_capacity(mesh.positions.len() * 8);
        for (i, p) in mesh.positions.iter().enumerate() {
            let n = mesh.normals[i];
            let uv = mesh.uvs.as_ref().map_or([0.; 2], |u| u[i]);
            verts.extend_from_slice(&[p[0], p[1], p[2], n[0], n[1], n[2], uv[0], uv[1]]);
        }
        // Group triangles by material so each material is one draw call.
        let nm = mesh.materials.len().max(1);
        let mut by_mat: Vec<Vec<u32>> = vec![Vec::new(); nm];
        for (ti, t) in mesh.triangles.iter().enumerate() {
            by_mat[(mesh.tri_mat[ti] as usize).min(nm - 1)].extend_from_slice(t);
        }
        let mut indices = Vec::with_capacity(mesh.triangles.len() * 3);
        let mut draws = Vec::new();
        for (mi, list) in by_mat.into_iter().enumerate() {
            if list.is_empty() {
                continue;
            }
            let start = indices.len() as u32;
            indices.extend(list);
            let default = Material::default();
            let mat = mesh.materials.get(mi).unwrap_or(&default);
            draws.push((self.material_group(mat, mesh), start..indices.len() as u32));
        }
        let vertices = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("vertices"),
            contents: bytemuck::cast_slice(&verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let indices = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("indices"),
            contents: bytemuck::cast_slice(&indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        GpuMesh { vertices, indices, draws }
    }

    fn material_group(&self, m: &Material, mesh: &Mesh) -> wgpu::BindGroup {
        let maps: [&Option<std::sync::Arc<Texture>>; MAT_BINDINGS as usize] =
            [&m.color, &m.normal, &m.roughness, &m.gloss, &m.ao, &m.metalness, &m.arm];
        let mut flags = 0u32;
        let views: Vec<wgpu::TextureView> = maps
            .iter()
            .enumerate()
            .map(|(i, t)| match t {
                Some(t) => {
                    flags |= 1 << i;
                    self.texture(t.w, t.h, &t.px)
                }
                None => self.dummy.clone(),
            })
            .collect();
        let u: [f32; 8] = [
            m.base[0],
            m.base[1],
            m.base[2],
            m.rough_f,
            m.metal_f,
            flags as f32,
            if mesh.file_normals { 1. } else { 0. },
            if mesh.uvs.is_some() { 1. } else { 0. },
        ];
        let buf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&u),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let mut entries = vec![wgpu::BindGroupEntry { binding: 0, resource: buf.as_entire_binding() }];
        for (i, v) in views.iter().enumerate() {
            entries.push(wgpu::BindGroupEntry { binding: i as u32 + 1, resource: wgpu::BindingResource::TextureView(v) });
        }
        entries.push(wgpu::BindGroupEntry {
            binding: MAT_BINDINGS + 1,
            resource: wgpu::BindingResource::Sampler(&self.sampler_repeat),
        });
        self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &self.mat_layout, entries: &entries })
    }

    fn upload_env(&self, env: &Environment) -> GpuEnv {
        let pano = |p: &crate::env::Pano| {
            let px: Vec<[f32; 4]> = p.px.iter().map(|c| [c[0], c[1], c[2], 1.]).collect();
            self.texture(p.w, p.h, &px)
        };
        let (sharp, mid, rough) = (pano(&env.sharp), pano(&env.mid), pano(&env.rough));
        // The frame uniform buffer is rewritten on every render.
        let (group, frame) = self.frame_group(&sharp, &mid, &rough);
        GpuEnv { group, frame, sh: env.sh.map(|c| [c[0], c[1], c[2], 0.]), exposure: env.exposure }
    }

    fn frame_buffer() -> u64 {
        (7 + 9) * 16
    }

    fn frame_group(&self, sharp: &wgpu::TextureView, mid: &wgpu::TextureView, rough: &wgpu::TextureView) -> (wgpu::BindGroup, wgpu::Buffer) {
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame"),
            size: Self::frame_buffer(),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.frame_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(sharp) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(mid) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(rough) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&self.sampler_env) },
            ],
        });
        (group, buf)
    }

    fn targets(&self, w: u32, h: u32) -> Targets {
        let tex = |format, usage| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
                texture_binding_view_dimension: Default::default(),
            })
        };
        let color = tex(wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
        let depth = tex(wgpu::TextureFormat::Depth32Float, wgpu::TextureUsages::RENDER_ATTACHMENT).create_view(&Default::default());
        let row = (w * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: (row * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Targets { w, h, color, depth, readback, row }
    }
}

/// Uploads linear RGBA as a half-float texture.
fn upload_texture(device: &wgpu::Device, queue: &wgpu::Queue, w: usize, h: usize, px: &[[f32; 4]]) -> wgpu::TextureView {
    let data: Vec<u16> = px.iter().flat_map(|p| p.map(f16)).collect();
    let tex = device.create_texture_with_data(
        queue,
        &wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: w as u32, height: h as u32, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: Default::default(),
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        bytemuck::cast_slice(&data),
    );
    tex.create_view(&Default::default())
}

/// Renders a model scene into `w`×`h` display-encoded RGB values (the same
/// buffer the CPU `render_model` returns). None if no GPU is available or
/// the frame could not be read back; the caller then renders on the CPU.
pub(super) fn render_model(
    mesh: &Mesh,
    cache: &OnceLock<Option<GpuMesh>>,
    env: &Environment,
    view: &View,
    w: u32,
    h: u32,
) -> Option<Vec<V3>> {
    let gpu = gpu()?;
    let gm = cache.get_or_init(|| Some(gpu.upload_mesh(mesh))).as_ref()?;
    let ge = env.gpu.get_or_init(|| gpu.upload_env(env));
    // Camera exactly as the CPU path frames it.
    let distance = mesh.radius / (FOV_DEG.to_radians() / 2.).tan() * 1.1 * view.zoom;
    let cam = Camera::orbit(mesh.center, distance, view.yaw, view.pitch, FOV_DEG);
    let near = (distance - mesh.radius * 2.).max(distance * 1e-3);
    let far = distance + mesh.radius * 2.;
    let lights = [(light_dir(-35., 30.), 1.5 * 1.6), (light_dir(-20., -120.), 0.5 * 1.6)];
    let mut u: Vec<[f32; 4]> = vec![
        [cam.eye[0], cam.eye[1], cam.eye[2], cam.tan_half],
        [cam.right[0], cam.right[1], cam.right[2], w as f32 / h as f32],
        [cam.up[0], cam.up[1], cam.up[2], near],
        [cam.fwd[0], cam.fwd[1], cam.fwd[2], far],
    ];
    for (d, i) in lights {
        u.push([d[0], d[1], d[2], i]);
    }
    u.push([ge.exposure, 0., 0., 0.]);
    u.extend_from_slice(&ge.sh);
    gpu.queue.write_buffer(&ge.frame, 0, bytemuck::cast_slice(&u));

    let mut slot = gpu.targets.lock().ok()?;
    if !slot.as_ref().is_some_and(|t| t.w == w && t.h == h) {
        *slot = Some(gpu.targets(w, h));
    }
    let t = slot.as_ref()?;
    let view_tex = t.color.create_view(&Default::default());
    let mut enc = gpu.device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("model"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view_tex,
                depth_slice: None,
                resolve_target: None,
                // Alpha 0 marks background pixels, filled in on the CPU.
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &t.depth,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.), store: wgpu::StoreOp::Store }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(&gpu.pipeline);
        pass.set_bind_group(0, &ge.group, &[]);
        pass.set_vertex_buffer(0, gm.vertices.slice(..));
        pass.set_index_buffer(gm.indices.slice(..), wgpu::IndexFormat::Uint32);
        for (group, range) in &gm.draws {
            pass.set_bind_group(1, group, &[]);
            pass.draw_indexed(range.clone(), 0, 0..1);
        }
    }
    enc.copy_texture_to_buffer(
        t.color.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &t.readback,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(t.row), rows_per_image: None },
        },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    gpu.queue.submit([enc.finish()]);
    let slice = t.readback.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r.is_ok());
    });
    gpu.device.poll(wgpu::PollType::wait_indefinitely()).ok()?;
    if !rx.recv().ok()? {
        return None;
    }
    let mut out = Vec::with_capacity((w * h) as usize);
    {
        let data = slice.get_mapped_range().ok()?;
        for y in 0..h {
            let row = &data[(y * t.row) as usize..];
            let bg = super::display(background(y, h));
            for x in 0..w as usize {
                let p = &row[x * 4..x * 4 + 4];
                out.push(if p[3] == 0 { bg } else { [p[0] as f32 / 255., p[1] as f32 / 255., p[2] as f32 / 255.] });
            }
        }
    }
    t.readback.unmap();
    Some(out)
}
