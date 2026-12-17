# 3D viewer, model formats and model thumbnails

Crate: `crates/openpoly-preview3d`. UI: `crates/openpoly/src/viewer3d.rs` and `preview_overlay.rs`.

## Renderer
GPUI gives an element no way to run custom GPU shaders, so the viewer stays a CPU renderer. It is parallelised with rayon:
- Models: triangles are binned into 16-row bands, each band is rasterised in parallel into a G-buffer, and shading then runs per row.
- Sphere, wall, map and HDRI views are ray-cast per row in parallel.

Each frame is uploaded to GPUI as a `RenderImage`. While a drag is held the viewer renders without supersampling, and it renders a 2×2 supersampled frame when the drag is released.

Lighting matches the original's scene parameters: 23.5° lens, Filmic tonemapper, probe exposure 0.3, direct lights, and image-based lighting from an environment (`env.rs`). The environment is lit diffusely by 9 spherical-harmonics coefficients, and specular reflections come from three pre-blurred panorama levels with the split-sum approximation. The original's studio HDRI is a proprietary resource, so the default environment is a procedural studio. `Scene::set_environment(Environment::from_file(..))` accepts any HDR or EXR file.

Model framing follows `RenderModel.qml`: the camera sits at (0.7, 0.5, 0.7) × radius / tan(fov/2) × 1.1 (`View::model_home`). The idle spin is -2π/40 rad/s, as in `InteractiveModelViewer.qml`, and it is off for the tiled map, as in the original.

## Formats (all pure Rust)
| Format | Reader | Geometry | File normals | UVs / textures |
|---|---|---|---|---|
| glTF/GLB | `gltf` crate | yes, node transforms | yes | base colour + normal textures (embedded or external) |
| OBJ | `tobj` | yes | yes (`vn`) | MTL `map_Kd`, `norm`/`map_Bump`, `Kd` |
| FBX binary 6.1–7.7, ASCII | `fbx.rs` | yes, Lcl T/R/S + PreRotation, UpAxis | yes (all mapping modes) | UV layer, per-polygon materials, DiffuseColor, linked texture files |
| BLEND | `blend.rs` (SDNA reader) | yes: MVert/MPoly/MLoop, MFace, and the 3.5+/4.x attribute layout; object matrices; gzip and Zstandard (`ruzstd`) | no (smooth normals are computed) | first UV map; mesh/object material slots; Principled BSDF Base Color/Roughness/Metallic values; Base Color and Normal image textures, packed or on disk (`//relative`, `textures/`) |

When the model file has UVs but no texture of its own, the asset's maps (COL/NRM/ROUGH/AO/METAL/ARM) are linked onto it, as the original does through `linkedMaterials`.

The BLEND reader does not handle the Blender 5 large file header (it returns an error), ignores roughness/metallic image maps and does not evaluate procedural nodes. A lone `.blend` is indexed as a Project asset; the preview overlay opens it in the interactive model viewer when the file is readable (`viewer3d::viewer_type`). Screenshot: `screenshots/p3-viewer-blend-textured.png` (Zstandard `.blend` with packed Bricks059 colour and normal maps).

## GPU renderer and HDRI lighting (phase 3)

Models now render on the GPU by default: `render/gpu.rs` uses wgpu 31 (the version GPUI uses) offscreen and reads the frame back each time. The WGSL shaders port the CPU model shading (GGX direct lights, SH diffuse plus prefiltered specular IBL, PBR maps, Filmic tonemapper). `Scene::render_viewer` falls back to the CPU renderer when there is no hardware adapter, when the readback fails, or with `OPENPOLY_CPU_RENDER=1`. Materials, HDRI panoramas, thumbnails and `Scene::render` stay on the CPU. Test `gpu_matches_cpu` compares both renderers (mean channel difference below 4).

The overlay has a **Lighting** row for models and materials: "Studio" (procedural) or one of up to 24 indexed HDRIs, loaded off the UI thread with `Environment::from_file` (exposure 0.3). A failed load falls back to Studio with a banner. Screenshots: `screenshots/p3-viewer-hdri-picker-*.png`.

Same 160k-triangle sphere, 30 frames, render call plus readback, GTX 1060:

| Mode | CPU | GPU |
|---|---|---|
| Dragging (256², 1×) | 62.7 fps | 963.3 fps |
| Idle spin (512², 1×) | 23.3 fps | 245.5 fps |
| Still (512², 2×2) | 8.7 fps | 57.4 fps |

GPUI image upload and present are not included. The GPU path has no MSAA; the still frame renders at 1024² and is downsampled on the CPU.

## Thumbnails
`openpoly_thumbs::cache::make_thumbnail` renders model files (`MODEL_EXTENSIONS`) with `render_model_thumbnail`, using the 3/4 framing and studio lighting. Textures next to the model are found by file-name tokens (`MaterialMaps::guess_near`). Results go into the normal PNG thumbnail cache.

## Measured performance
`build.cmd test --release -p openpoly-preview3d fps -- --ignored --nocapture`, on the development machine with 512×512 output and an OBJ UV sphere of 160,000 triangles with file normals:
- 1× sampling (used while dragging): **10.4 fps**
- 2×2 supersampling (used at rest): **5.2 fps**

## Adaptive resolution

While dragging, the viewer renders at 256x256 with 1x sampling and scales the image up. The idle spin renders at 512x512 with 1x sampling. A still Map view uses 2x2 supersampling. On a 160k-triangle OBJ this gives 48.9 fps while dragging (was 24.8) and 24.8 fps while spinning (was 8.6).

