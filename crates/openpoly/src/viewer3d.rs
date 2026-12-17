//! Interactive 3D preview state: loads a `openpoly_preview3d::Scene` for the
//! previewed asset off the UI thread and re-renders it while the user drags
//! (orbit), scrolls (zoom) or switches the material viewer.
use gpui::{AppContext, Context, RenderImage, Task};
use openpoly_core::{AssetType, DataFile, FileExt, FileType, SubType};
use openpoly_preview3d::{Environment, MaterialMaps, MaterialView, PreviewSource, Scene, View};
use std::path::PathBuf;
use std::sync::Arc;

use crate::workspace::Workspace;

pub const VIEW_SIZE: u32 = 512;

pub struct Viewer3d {
    pub asset_id: i64,
    pub scene: Option<Arc<Scene>>,
    pub view: View,
    pub image: Option<Arc<RenderImage>>,
    /// Loading/render failure, or why the asset cannot be shown in 3D.
    pub error: Option<String>,
    pub dragging: Option<(f32, f32)>,
    /// Indexed HDRIs offered as lighting for models and materials (name, panorama).
    pub envs: Vec<(String, PathBuf)>,
    /// Selected entry of `envs` (None = built-in studio).
    pub env_choice: Option<usize>,
    env: Option<Arc<Environment>>,
    pub env_loading: bool,
    rendering: bool,
    dirty: bool,
    _load: Option<Task<()>>,
}

fn ext(f: &DataFile) -> String {
    f.path().extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default()
}

/// Smallest file with one of the sub-types (lowest resolution loads fastest).
fn pick(files: &[DataFile], types: &[SubType]) -> Option<PathBuf> {
    files
        .iter()
        .filter(|f| types.contains(&f.sub_type) && f.file_type == FileType::MapType)
        .filter(|f| matches!(f.extension, FileExt::Jpg | FileExt::Png | FileExt::Tiff | FileExt::Webp | FileExt::Exr))
        .min_by_key(|f| f.byte_size)
        .map(|f| f.path())
}

fn asset_maps(files: &[DataFile]) -> MaterialMaps {
    MaterialMaps {
        color: pick(files, &[SubType::Col]).or_else(|| pick(files, &[SubType::Diff])),
        normal: pick(files, &[SubType::Normal]),
        roughness: pick(files, &[SubType::Roughness]),
        gloss: pick(files, &[SubType::Gloss]),
        ao: pick(files, &[SubType::Ao]),
        metalness: pick(files, &[SubType::Metalness]),
        arm: pick(files, &[SubType::Arm]),
    }
}
/// Type the viewer treats the asset as: a Project (e.g. a lone `.blend`)
/// that contains a previewable model file opens as a Model.
pub fn viewer_type(t: AssetType, files: &[DataFile]) -> AssetType {
    let has_model = || files.iter().any(|f| openpoly_preview3d::MODEL_EXTENSIONS.contains(&ext(f).as_str()));
    if matches!(t, AssetType::Project) && has_model() { AssetType::Model } else { t }
}

/// What to load for an asset, or why it has no 3D preview.
pub fn source_for(t: AssetType, files: &[DataFile]) -> Result<PreviewSource, String> {
    match t {
        AssetType::Model => openpoly_preview3d::MODEL_EXTENSIONS
            .iter()
            .find_map(|e| files.iter().find(|f| ext(f) == *e))
            .map(|f| PreviewSource::Model(f.path(), asset_maps(files)))
            .ok_or_else(|| "No glTF/GLB/OBJ/FBX/BLEND file in this asset; other model formats cannot be previewed.".to_string()),
        AssetType::Material => Ok(PreviewSource::Material(MaterialMaps {
            color: pick(files, &[SubType::Col]).or_else(|| pick(files, &[SubType::Diff])),
            normal: pick(files, &[SubType::Normal]),
            roughness: pick(files, &[SubType::Roughness]),
            gloss: pick(files, &[SubType::Gloss]),
            ao: pick(files, &[SubType::Ao]),
            metalness: pick(files, &[SubType::Metalness]),
            arm: pick(files, &[SubType::Arm]),
        })),
        AssetType::Hdri => {
            let hdr = files.iter().filter(|f| matches!(f.extension, FileExt::Hdr | FileExt::Exr)).min_by_key(|f| f.byte_size);
            let img = || {
                files
                    .iter()
                    .filter(|f| matches!(f.extension, FileExt::Jpg | FileExt::Png | FileExt::Tiff | FileExt::Webp))
                    .filter(|f| f.file_type != FileType::Preview)
                    .max_by_key(|f| f.byte_size)
            };
            hdr.or_else(img).map(|f| PreviewSource::Hdri(f.path())).ok_or_else(|| "No panorama file found.".to_string())
        }
        _ => Err("No 3D preview for this asset type.".to_string()),
    }
}

fn to_render_image(img: image::RgbaImage) -> Arc<RenderImage> {
    let mut img = img;
    for p in img.pixels_mut() {
        p.0.swap(0, 2); // RGBA -> BGRA
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(img)]))
}

impl Workspace {
    /// Starts loading the scene for `asset_id` unless already loaded.
    pub fn ensure_viewer(&mut self, asset_id: i64, t: AssetType, files: &[DataFile], cx: &mut Context<Self>) {
        if self.viewer.as_ref().is_some_and(|v| v.asset_id == asset_id) {
            return;
        }
        let mut viewer = Viewer3d {
            asset_id,
            scene: None,
            view: if t == AssetType::Model { View::model_home() } else { View::default() },
            image: None,
            error: None,
            dragging: None,
            envs: Vec::new(),
            env_choice: None,
            env: None,
            env_loading: false,
            rendering: true,
            dirty: false,
            _load: None,
        };
        let src = match source_for(t, files) {
            Ok(s) => s,
            Err(e) => {
                viewer.error = Some(e);
                viewer.rendering = false;
                self.viewer = Some(viewer);
                return;
            }
        };
        let view = viewer.view;
        let task = cx.background_spawn(async move {
            let scene = Arc::new(Scene::load(&src)?);
            let img = scene.render(&view, VIEW_SIZE, VIEW_SIZE, 2);
            Ok::<_, openpoly_preview3d::Preview3dError>((scene, img))
        });
        viewer._load = Some(cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(v) = this.viewer.as_mut().filter(|v| v.asset_id == asset_id) else { return };
                v.rendering = false;
                match r {
                    Ok((scene, img)) => {
                        v.scene = Some(scene);
                        v.image = Some(to_render_image(img));
                    }
                    Err(e) => v.error = Some(e.to_string()),
                }
                let loaded = v.scene.is_some();
                if loaded && t != AssetType::Hdri {
                    this.start_idle_spin(asset_id, cx);
                }
                let Some(v) = this.viewer.as_mut() else { return };
                if v.dirty {
                    this.rerender_viewer(cx);
                }
                cx.notify();
            });
        }));
        self.viewer = Some(viewer);
        if t != AssetType::Hdri {
            self.load_env_choices(asset_id, cx);
        }
    }

    /// Applies `f` to the view and re-renders (coalescing while a render runs).
    pub fn update_view(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut View)) {
        let Some(v) = self.viewer.as_mut() else { return };
        f(&mut v.view);
        v.dirty = true;
        self.rerender_viewer(cx);
    }

    fn rerender_viewer(&mut self, cx: &mut Context<Self>) {
        let Some(v) = self.viewer.as_mut() else { return };
        let Some(scene) = v.scene.clone() else { return };
        if v.rendering || !v.dirty {
            return;
        }
        v.rendering = true;
        v.dirty = false;
        let (view, id, env) = (v.view, v.asset_id, v.env.clone());
        // Dragging: half resolution, plain sampling (the image element scales
        // it up). Idle spin: full resolution, plain sampling. Still Map view:
        // 2x2 supersampling.
        let (size, ss) = if v.dragging.is_some() {
            (VIEW_SIZE / 2, 1)
        } else if v.view.material != MaterialView::Map {
            (VIEW_SIZE, 1)
        } else {
            (VIEW_SIZE, 2)
        };
        let task = cx.background_spawn(async move {
            scene.render_viewer(env.as_deref(), &view, size, size, ss)
        });
        cx.spawn(async move |this, cx| {
            let img = task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(v) = this.viewer.as_mut().filter(|v| v.asset_id == id) else { return };
                v.rendering = false;
                v.image = Some(to_render_image(img));
                this.rerender_viewer(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// The original's idle motion: models and the sphere turn at -2π/40 rad/s
    /// while the viewer is open; a held drag pauses it.
    fn start_idle_spin(&mut self, asset_id: i64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let mut last = std::time::Instant::now();
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(16)).await;
                let now = std::time::Instant::now();
                let dt = (now - last).as_secs_f32();
                last = now;
                let alive = this
                    .update(cx, |this, cx| {
                        let Some(v) = this.viewer.as_mut().filter(|v| v.asset_id == asset_id) else { return false };
                        if v.dragging.is_none() && v.view.material != MaterialView::Map {
                            this.update_view(cx, |view| view.yaw += openpoly_preview3d::IDLE_SPIN_DEG_PER_SEC * dt);
                        }
                        true
                    })
                    .unwrap_or(false);
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }
    pub fn set_material_view(&mut self, m: MaterialView, cx: &mut Context<Self>) {
        self.update_view(cx, |v| {
            *v = View { material: m, ..View::default() };
        });
    }

    /// Lists the indexed HDRIs (one panorama per asset, at most `MAX_ENVS`)
    /// for the lighting picker.
    fn load_env_choices(&mut self, asset_id: i64, cx: &mut Context<Self>) {
        let backend = self.backend.clone();
        let task = cx.background_spawn(async move {
            let req = openpoly_server::AssetsRequest {
                assets_per_page: MAX_ENVS,
                sort_option: Some("name".into()),
                applied_filters: openpoly_server::AppliedFilters { asset_types: vec!["HDRI".into()], ..Default::default() },
                ..Default::default()
            };
            let page = backend.asset_page(&req).map_err(|e| e.to_string())?;
            Ok::<_, String>(
                page.assets
                    .iter()
                    .filter_map(|a| {
                        let files = backend.asset_files(a).ok()?;
                        match source_for(AssetType::Hdri, &files).ok()? {
                            PreviewSource::Hdri(p) => Some((a.name.clone(), p)),
                            _ => None,
                        }
                    })
                    .collect::<Vec<_>>(),
            )
        });
        cx.spawn(async move |this, cx| {
            let envs = task.await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                if let Some(v) = this.viewer.as_mut().filter(|v| v.asset_id == asset_id) {
                    v.envs = envs;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Lights the model/material with HDRI `choice` (None = studio) and re-renders.
    pub fn set_viewer_env(&mut self, choice: Option<usize>, cx: &mut Context<Self>) {
        let Some(v) = self.viewer.as_mut() else { return };
        v.env_choice = choice;
        let id = v.asset_id;
        let Some(path) = choice.and_then(|i| v.envs.get(i)).map(|e| e.1.clone()) else {
            v.env = None;
            v.env_loading = false;
            self.update_view(cx, |_| {});
            return;
        };
        v.env_loading = true;
        cx.notify();
        // Same probe exposure as the studio (the original's `probeExposure: 0.3`).
        let task = cx.background_spawn(async move { Environment::from_file(&path, 0.3) });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(v) = this.viewer.as_mut().filter(|v| v.asset_id == id && v.env_choice == choice) else { return };
                v.env_loading = false;
                match r {
                    Ok(e) => v.env = Some(Arc::new(e)),
                    Err(e) => {
                        v.env_choice = None;
                        v.env = None;
                        this.banner = Some(format!("Could not load HDRI: {e}"));
                    }
                }
                this.update_view(cx, |_| {});
                cx.notify();
            });
        })
        .detach();
    }
}

/// Most HDRIs listed in the viewer's lighting picker.
pub const MAX_ENVS: u32 = 24;
