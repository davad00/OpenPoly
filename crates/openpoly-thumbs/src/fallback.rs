use openpoly_core::AssetType;
use std::path::{Path, PathBuf};

const FILE: &[u8] = include_bytes!("../../../assets/openpoly_asset_type_file.webp");
const HDRI: &[u8] = include_bytes!("../../../assets/openpoly_asset_type_hdri.webp");
const IMAGE: &[u8] = include_bytes!("../../../assets/openpoly_asset_type_image.webp");
const MATERIAL: &[u8] = include_bytes!("../../../assets/openpoly_asset_type_material.webp");
const MODEL: &[u8] = include_bytes!("../../../assets/openpoly_asset_type_model.webp");
const NOT_FOUND: &[u8] = include_bytes!("../../../assets/openpoly_preview_not_found.webp");

/// Per-type fallback icon (self-made line icons in `assets/`).
pub fn fallback_icon(asset_type: AssetType) -> &'static [u8] {
    match asset_type {
        AssetType::Model | AssetType::Project => MODEL,
        AssetType::Material => MATERIAL,
        AssetType::Hdri => HDRI,
        AssetType::Image => IMAGE,
        AssetType::Unknown => FILE,
    }
}

pub fn preview_not_found() -> &'static [u8] {
    NOT_FOUND
}

/// Writes the fallback icon under `dir` once and returns its path, for UIs
/// that load images by path.
pub fn fallback_icon_path(dir: &Path, asset_type: AssetType) -> std::io::Result<PathBuf> {
    let path = dir.join(format!("fallback_{}.webp", asset_type.name().to_lowercase()));
    if !path.is_file() {
        std::fs::create_dir_all(dir)?;
        std::fs::write(&path, fallback_icon(asset_type))?;
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_are_webp() {
        for t in AssetType::ALL {
            assert_eq!(&fallback_icon(*t)[8..12], b"WEBP");
        }
    }
}
