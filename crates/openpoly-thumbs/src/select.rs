use openpoly_core::naming::{name_key, resolution_rank, stem_info};
use openpoly_core::{DataFile, FileType, SubType};
use std::path::{Path, PathBuf};

fn stem(file: &DataFile) -> &str {
    Path::new(&file.file_name).file_stem().and_then(|s| s.to_str()).unwrap_or(&file.file_name)
}

/// Picks the image that represents an asset: a preview with the asset's base
/// name, then any preview, then the lowest-resolution COL/DIFF map, then the
/// first image (HDR/EXR included; they are tone-mapped). None means the UI
/// shows the type fallback icon.
pub fn pick_thumbnail(asset_name: &str, files: &[DataFile]) -> Option<PathBuf> {
    let key = name_key(asset_name);
    let previews: Vec<&DataFile> =
        files.iter().filter(|f| f.file_type == FileType::Preview && f.extension.is_image()).collect();
    if let Some(f) = previews.iter().find(|f| stem_info(stem(f)).key == key) {
        return Some(f.path());
    }
    if let Some(f) = previews.first() {
        return Some(f.path());
    }
    let colour = files
        .iter()
        .filter(|f| f.extension.is_image() && matches!(f.sub_type, SubType::Col | SubType::Diff))
        .min_by_key(|f| resolution_rank(Some(f.resolution.as_str()).filter(|r| !r.is_empty())));
    if let Some(f) = colour {
        return Some(f.path());
    }
    files.iter().find(|f| f.extension.is_image()).map(DataFile::path)
}

/// True for model files `make_thumbnail` renders as a 3D thumbnail; the
/// scanner uses one as a model's thumbnail when it has no preview image.
pub fn is_renderable_model(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    openpoly_preview3d::MODEL_EXTENSIONS.contains(&ext.as_str())
}

/// Folder names that hold preview renders for the assets beside them.
pub const PREVIEW_FOLDERS: &[&str] =
    &["preview", "previews", "render", "renders", "thumb", "thumbs", "thumbnail", "thumbnails", ".previews"];

const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "webp", "tif", "tiff", "bmp", "tga", "exr", "hdr"];

/// Images inside the preview folders (`PREVIEW_FOLDERS`) directly below `dir`.
pub fn preview_folder_images(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return out };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_lowercase();
        if !PREVIEW_FOLDERS.contains(&name.as_str()) || !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let Ok(inner) = std::fs::read_dir(e.path()) else { continue };
        for f in inner.flatten() {
            let p = f.path();
            let ext = p.extension().and_then(|x| x.to_str()).map(str::to_lowercase).unwrap_or_default();
            if IMAGE_EXTS.contains(&ext.as_str()) && f.file_type().is_ok_and(|t| t.is_file()) {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

/// Smart preview detection for assets without an image of their own: an
/// image from a preview folder (`preview_folder_images`) whose name matches
/// the asset (same base name, or the asset name followed by a suffix such as
/// `_render` or `_01`). `only_asset` also accepts a lone image when the
/// folder holds a single asset.
pub fn pick_preview_in(asset_name: &str, candidates: &[PathBuf], only_asset: bool) -> Option<PathBuf> {
    let key = name_key(asset_name);
    let stem_key = |p: &PathBuf| {
        let s = p.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
        (stem_info(s).key, name_key(s))
    };
    if let Some(p) = candidates.iter().find(|p| stem_key(p).0 == key) {
        return Some(p.clone());
    }
    if !key.is_empty()
        && let Some(p) = candidates.iter().find(|p| stem_key(p).1.starts_with(&key))
    {
        return Some(p.clone());
    }
    (only_asset && candidates.len() == 1).then(|| candidates[0].clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use openpoly_core::FileExt;

    fn file(name: &str, ext: FileExt, ft: FileType, st: SubType, res: &str) -> DataFile {
        DataFile {
            id: 0,
            file_name: name.into(),
            toplevel_dir_id: 1,
            directory_id: 1,
            absolute_directory: "C:\\lib".into(),
            sub_file_path: name.into(),
            extension: ext,
            file_type: ft,
            sub_type: st,
            created_time_in_ms: 0,
            last_modified_time_in_ms: 0,
            import_group: String::new(),
            resolution: res.into(),
            has_asset_reference: false,
            byte_size: 0,
        }
    }

    #[test]
    fn selection_order() {
        use FileType::*;
        let model = file("chair.fbx", FileExt::Fbx, NativeFile, SubType::None, "");
        let own = file("chair_preview.png", FileExt::Png, Preview, SubType::None, "");
        let other = file("table_render.jpg", FileExt::Jpg, Preview, SubType::None, "");
        let col4 = file("chair_COL_4K.jpg", FileExt::Jpg, MapType, SubType::Col, "4K");
        let col1 = file("chair_COL_1K.jpg", FileExt::Jpg, MapType, SubType::Col, "1K");
        let nrm = file("chair_NRM_1K.jpg", FileExt::Jpg, MapType, SubType::Normal, "1K");

        let all = vec![model.clone(), other.clone(), own.clone(), col4.clone(), col1.clone(), nrm.clone()];
        assert_eq!(pick_thumbnail("chair", &all), Some(own.path()));
        let no_own = vec![model.clone(), other.clone(), col1.clone()];
        assert_eq!(pick_thumbnail("chair", &no_own), Some(other.path()));
        let maps = vec![nrm.clone(), col4.clone(), col1.clone()];
        assert_eq!(pick_thumbnail("chair", &maps), Some(col1.path()));
        assert_eq!(pick_thumbnail("chair", &[model.clone(), nrm.clone()]), Some(nrm.path()));
        assert_eq!(pick_thumbnail("chair", &[model]), None);
    }

    #[test]
    fn preview_folder_detection() {
        let dir = tempfile::tempdir().unwrap();
        let renders = dir.path().join("Renders");
        std::fs::create_dir_all(&renders).unwrap();
        std::fs::create_dir_all(dir.path().join("textures")).unwrap();
        for f in ["Chair_preview.jpg", "Table_render_01.png", "notes.txt"] {
            std::fs::write(renders.join(f), "x").unwrap();
        }
        std::fs::write(dir.path().join("textures").join("Sofa.png"), "x").unwrap();
        let found = preview_folder_images(dir.path());
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(pick_preview_in("Chair", &found, false), Some(renders.join("Chair_preview.jpg")));
        assert_eq!(pick_preview_in("Table", &found, false), Some(renders.join("Table_render_01.png")));
        assert_eq!(pick_preview_in("Sofa", &found, false), None);
        let one = vec![renders.join("Chair_preview.jpg")];
        assert_eq!(pick_preview_in("Lamp", &one, true), Some(one[0].clone()));
    }
}
