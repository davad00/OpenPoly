//! File classification (native `polydex.classify_file` in the original).

use openpoly_core::naming::stem_info;
use openpoly_core::{FileExt, FileType, SubType};
use std::path::Path;

/// Model and project extensions that make a file a `NativeFile`.
pub const MODEL_EXTENSIONS: &[&str] =
    &["fbx", "obj", "gltf", "glb", "usd", "usda", "usdc", "usdz", "stl", "dae", "3ds", "ma", "mb"];
pub const PROJECT_EXTENSIONS: &[&str] = &["blend", "max", "c4d", "skp", "sbs", "sbsar"];
/// Formats that texture downloads ship next to their maps as a ready-made
/// material (ambientCG: `.mtlx`, `.usda`, `.usdc`, `.blend`; Poly Haven:
/// `.blend`). When they share the maps' base name they belong to the
/// material instead of forming a model of their own.
pub const MATERIAL_WRAPPER_EXTENSIONS: &[&str] = &["mtlx", "usd", "usda", "usdc", "blend"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileClass {
    pub file_name: String,
    /// Lower-case extension without the dot.
    pub ext_str: String,
    pub ext: FileExt,
    pub file_type: FileType,
    pub sub_type: SubType,
    pub resolution: Option<String>,
    pub is_preview: bool,
    pub import_group: String,
    /// Display base name ("Wood Planks") and its lower-case key.
    pub base: String,
    pub key: String,
}

impl FileClass {
    pub fn is_model(&self) -> bool {
        MODEL_EXTENSIONS.contains(&self.ext_str.as_str())
    }
    pub fn is_project(&self) -> bool {
        PROJECT_EXTENSIONS.contains(&self.ext_str.as_str())
    }
    pub fn is_material_wrapper(&self) -> bool {
        MATERIAL_WRAPPER_EXTENSIONS.contains(&self.ext_str.as_str())
    }
}

pub fn classify(path: &Path) -> FileClass {
    let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    classify_name(&file_name)
}

pub fn classify_name(file_name: &str) -> FileClass {
    let p = Path::new(file_name);
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| file_name.to_string());
    let ext_str = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let ext = FileExt::from_extension(&ext_str);
    let info = stem_info(&stem);
    let native = MODEL_EXTENSIONS.contains(&ext_str.as_str()) || PROJECT_EXTENSIONS.contains(&ext_str.as_str());
    let (file_type, sub_type) = if ext.is_image() && info.is_preview {
        (FileType::Preview, SubType::None)
    } else if ext.is_image() && info.sub_type.is_some() {
        (FileType::MapType, info.sub_type.unwrap())
    } else if native {
        (FileType::NativeFile, SubType::None)
    } else {
        (FileType::GenericFile, SubType::None)
    };
    let import_group = if file_type == FileType::MapType {
        sub_type.name().to_string()
    } else if ext != FileExt::Other {
        ext.name().to_string()
    } else if native {
        ext_str.to_uppercase()
    } else {
        "Other".to_string()
    };
    FileClass {
        file_name: file_name.to_string(),
        ext_str,
        ext,
        file_type,
        sub_type,
        resolution: info.resolution,
        is_preview: file_type == FileType::Preview,
        import_group,
        base: info.base,
        key: info.key,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifier_table() {
        let cases: &[(&str, FileType, SubType, Option<&str>, &str)] = &[
            ("Wood_COL_4K.jpg", FileType::MapType, SubType::Col, Some("4K"), "COL"),
            ("Wood_NRM_4K.jpg", FileType::MapType, SubType::Normal, Some("4K"), "NORMAL"),
            ("Wood_ROUGH_4K.jpg", FileType::MapType, SubType::Roughness, Some("4K"), "ROUGHNESS"),
            ("brick-albedo-2k.png", FileType::MapType, SubType::Col, Some("2K"), "COL"),
            ("metal_Metallic.tif", FileType::MapType, SubType::Metalness, None, "METALNESS"),
            ("rock diffuse.webp", FileType::MapType, SubType::Col, None, "COL"),
            ("chair_preview.png", FileType::Preview, SubType::None, None, "PNG"),
            ("sofa_thumb.jpg", FileType::Preview, SubType::None, None, "JPG"),
            ("chair.fbx", FileType::NativeFile, SubType::None, None, "FBX"),
            ("scene.blend", FileType::NativeFile, SubType::None, None, "BLEND"),
            ("tree.3ds", FileType::NativeFile, SubType::None, None, "3DS"),
            ("sky_8k.hdr", FileType::GenericFile, SubType::None, Some("8K"), "HDR"),
            ("photo.jpg", FileType::GenericFile, SubType::None, None, "JPG"),
            ("readme.zip", FileType::GenericFile, SubType::None, None, "Other"),
            ("ColorfulDay.jpg", FileType::GenericFile, SubType::None, None, "JPG"),
        ];
        for (name, ft, st, res, group) in cases {
            let c = classify_name(name);
            assert_eq!((c.file_type, c.sub_type, c.resolution.as_deref(), c.import_group.as_str()), (*ft, *st, *res, *group), "{name}");
        }
        assert_eq!(classify_name("Wood_Planks_COL_4K.jpg").base, "Wood Planks");
    }
}
