//! Groups one directory's files into assets (design §Grouper, rules 1–6).

use crate::classify::FileClass;
use openpoly_core::{AssetType, FileType, SubType};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupedAsset {
    pub name: String,
    pub asset_type: AssetType,
    /// Indices into the input slice.
    pub members: Vec<usize>,
}

fn stem_of(f: &FileClass) -> String {
    std::path::Path::new(&f.file_name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Base keys that form a material: two or more maps, or a lone COL/DIFF map.
fn material_keys(files: &[FileClass]) -> std::collections::HashSet<String> {
    let mut maps: BTreeMap<&str, (usize, bool)> = BTreeMap::new();
    for f in files.iter().filter(|f| f.file_type == FileType::MapType) {
        let e = maps.entry(f.key.as_str()).or_default();
        e.0 += 1;
        e.1 |= matches!(f.sub_type, SubType::Col | SubType::Diff);
    }
    maps.into_iter().filter(|(_, (n, col))| *n >= 2 || *col).map(|(k, _)| k.to_string()).collect()
}

/// Smart preview detection inside one folder: a plain image (no map token,
/// not an HDR) named exactly like a model or a material in the same folder
/// is that asset's preview. ambientCG ships `Bricks059.png` next to
/// `Bricks059_1K-JPG_Color.jpg`; model packs ship `Chair.jpg` next to
/// `Chair.fbx`.
pub fn promote_previews(files: &mut [FileClass]) {
    let materials = material_keys(files);
    let natives: std::collections::HashSet<String> =
        files.iter().filter(|f| f.file_type == FileType::NativeFile).map(|f| f.key.clone()).collect();
    for f in files.iter_mut() {
        if f.file_type == FileType::GenericFile
            && f.ext.is_image()
            && !f.ext.is_hdr()
            && (materials.contains(&f.key) || natives.contains(&f.key))
        {
            f.file_type = FileType::Preview;
            f.is_preview = true;
        }
    }
}

/// Groups the files of one directory (non-recursive). Output is sorted by name.
pub fn group(files: &[FileClass]) -> Vec<GroupedAsset> {
    let mut used = vec![false; files.len()];
    let mut assets: Vec<GroupedAsset> = Vec::new();

    // 0. Material downloads (ambientCG, Poly Haven): `.mtlx`/`.usdc`/`.blend`
    //    files named like a material's maps belong to that material, unless a
    //    real model format with the same name is present.
    // Two or more maps: a lone colour map next to a .blend stays a project.
    let material_keys: std::collections::HashSet<String> = material_keys(files)
        .into_iter()
        .filter(|k| files.iter().filter(|f| f.file_type == FileType::MapType && &f.key == k).count() >= 2)
        .collect();
    let mut wrappers: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, f) in files.iter().enumerate() {
        if f.is_material_wrapper() && material_keys.contains(&f.key) {
            let model_twin =
                files.iter().any(|o| o.key == f.key && o.file_type == FileType::NativeFile && !o.is_material_wrapper());
            if !model_twin {
                used[i] = true;
                wrappers.entry(f.key.clone()).or_default().push(i);
            }
        }
    }

    // 1. Native files: one MODEL (or PROJECT, without a model format) per base key.
    let mut native: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, f) in files.iter().enumerate() {
        if f.file_type == FileType::NativeFile && !used[i] {
            native.entry(f.key.clone()).or_default().push(i);
        }
    }
    let single_model = native.len() == 1;
    for (key, members) in &native {
        let asset_type =
            if members.iter().any(|&i| files[i].is_model()) { AssetType::Model } else { AssetType::Project };
        let mut members = members.clone();
        for &i in &members {
            used[i] = true;
        }
        for (i, f) in files.iter().enumerate() {
            if !used[i] && f.file_type == FileType::MapType && (single_model || &f.key == key) {
                used[i] = true;
                members.push(i);
            }
        }
        assets.push(GroupedAsset { name: files[members[0]].base.clone(), asset_type, members });
    }

    // 2. Remaining maps by base key: ≥2 maps, or a lone COL/DIFF, is a MATERIAL.
    let mut maps: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, f) in files.iter().enumerate() {
        if !used[i] && f.file_type == FileType::MapType {
            maps.entry(f.key.clone()).or_default().push(i);
        }
    }
    for (key, members) in &maps {
        let colour = members.iter().any(|&i| matches!(files[i].sub_type, SubType::Col | SubType::Diff));
        if members.len() >= 2 || colour {
            for &i in members {
                used[i] = true;
            }
            let mut members = members.clone();
            members.extend(wrappers.remove(key).unwrap_or_default());
            assets.push(GroupedAsset { name: files[members[0]].base.clone(), asset_type: AssetType::Material, members });
        }
    }
    // Wrappers whose maps were taken by a model (single-model rule) go back
    // to being files of their own.
    for members in wrappers.into_values() {
        for i in members {
            used[i] = false;
        }
    }

    // 3. Unconsumed .hdr/.exr: one HDRI per base key (resolutions collapse).
    let mut hdris: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, f) in files.iter().enumerate() {
        if !used[i] && f.ext.is_hdr() && f.file_type != FileType::Preview {
            hdris.entry(f.key.clone()).or_default().push(i);
        }
    }
    for members in hdris.values() {
        for &i in members {
            used[i] = true;
        }
        assets.push(GroupedAsset {
            name: files[members[0]].base.clone(),
            asset_type: AssetType::Hdri,
            members: members.clone(),
        });
    }

    // 4. Other images that are not previews: IMAGE, one each.
    for (i, f) in files.iter().enumerate() {
        if !used[i] && f.ext.is_image() && f.file_type != FileType::Preview {
            used[i] = true;
            assets.push(GroupedAsset { name: stem_of(f), asset_type: AssetType::Image, members: vec![i] });
        }
    }

    // 5. Previews join the asset with the same base key, or the only asset.
    let asset_count = assets.len();
    for (i, f) in files.iter().enumerate() {
        if used[i] || f.file_type != FileType::Preview {
            continue;
        }
        let target = assets
            .iter()
            .position(|a| a.members.iter().any(|&m| files[m].key == f.key))
            .or(if asset_count == 1 { Some(0) } else { None });
        used[i] = true;
        match target {
            Some(t) => assets[t].members.push(i),
            None => assets.push(GroupedAsset { name: stem_of(f), asset_type: AssetType::Image, members: vec![i] }),
        }
    }

    // 6. Everything else: a file asset each.
    for (i, f) in files.iter().enumerate() {
        if !used[i] {
            assets.push(GroupedAsset { name: stem_of(f), asset_type: AssetType::Unknown, members: vec![i] });
        }
    }

    assets.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.asset_type.cmp(&b.asset_type)));
    assets
}

static AMBIENTCG_FILE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"^[A-Za-z]+[0-9]{2,3}[A-Z]?_[0-9]+K-(?:JPG|PNG|EXR|HDR|TIF)(?:[_.]|$)").unwrap()
});
static POLYHAVEN_FILE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(
        r"^[a-z0-9]+(?:_[a-z0-9]+)*_(?:diff|nor_gl|nor_dx|rough|arm|disp|ao|spec|metal|bump|mask|translucent|alpha|emission)_[0-9]+k\.[a-z]+$|^[a-z]+(?:_[a-z0-9]+)+_[0-9]+k\.(?:hdr|exr)$",
    )
    .unwrap()
});
static POLIIGON_FILE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(
        r"^(?i:poliigon)_|^[A-Za-z]+[0-9]*_(?:COL|NRM|NRM16|ROUGH|GLOSS|REFL|DISP|DISP16|AO|METALNESS|BUMP|BUMP16|SSS|TRANSMISSION|ALPHAMASKED|ALPHA|OVERLAY|MASK|FUZZ|SHEEN)(?:_VAR[0-9]+)?_[0-9]+K(?:_METALNESS|_SPECULAR)?\.\w+$|^.+_[0-9]+[Kk]_(?:HDR|TONEMAPPED)\.\w+$",
    )
    .unwrap()
});

/// Vendor detection for one asset: path tokens first (`provider_source`),
/// then the download naming schemes of the member files, checked in the
/// original's order (ambientCG, Poly Haven, Poliigon):
/// - ambientCG: `Bricks059_1K-JPG_Color.jpg` (asset id, resolution-format tag),
/// - Poly Haven: `brick_wall_001_diff_1k.jpg`, `kloppenheim_06_4k.hdr`,
/// - Poliigon: `WoodPlanks001_COL_VAR1_4K.jpg`, `Poliigon_...`, `Sky_8K_HDR.exr`.
pub fn provider_for(path: &str, file_names: &[&str]) -> &'static str {
    let by_path = provider_source(path);
    if by_path != "UNKNOWN" {
        return by_path;
    }
    for (re, name) in [(&AMBIENTCG_FILE, "AMBIENTCG"), (&POLYHAVEN_FILE, "POLYHAVEN"), (&POLIIGON_FILE, "POLIIGON")] {
        if file_names.iter().any(|f| re.is_match(f)) {
            return name;
        }
    }
    "UNKNOWN"
}

/// Vendor detection from path tokens; `UNKNOWN` otherwise.
pub fn provider_source(path: &str) -> &'static str {
    let p = path.to_lowercase();
    if p.contains("poliigon") {
        "POLIIGON"
    } else if p.contains("polyhaven") || p.contains("poly haven") || p.contains("poly_haven") {
        "POLYHAVEN"
    } else if p.contains("ambientcg") {
        "AMBIENTCG"
    } else if p.contains("megascans") || p.contains("quixel") {
        "MEGASCANS"
    } else if p.contains("cgaxis") {
        "CGAXIS"
    } else {
        "UNKNOWN"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classify::classify_name;

    fn run(names: &[&str]) -> (Vec<FileClass>, Vec<GroupedAsset>) {
        let files: Vec<FileClass> = names.iter().map(|n| classify_name(n)).collect();
        let groups = group(&files);
        (files, groups)
    }

    #[test]
    fn material_from_three_maps() {
        let (files, g) = run(&["Wood_COL_4K.jpg", "Wood_NRM_4K.jpg", "Wood_ROUGH_4K.jpg"]);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].name, "Wood");
        assert_eq!(g[0].asset_type, AssetType::Material);
        let mut subs: Vec<SubType> = g[0].members.iter().map(|&i| files[i].sub_type).collect();
        subs.sort();
        assert_eq!(subs, vec![SubType::Col, SubType::Normal, SubType::Roughness]);
        assert!(g[0].members.iter().all(|&i| files[i].resolution.as_deref() == Some("4K")));
    }

    fn run_promoted(names: &[&str]) -> (Vec<FileClass>, Vec<GroupedAsset>) {
        let mut files: Vec<FileClass> = names.iter().map(|n| classify_name(n)).collect();
        promote_previews(&mut files);
        let groups = group(&files);
        (files, groups)
    }

    #[test]
    fn ambientcg_download_is_one_material() {
        let names = [
            "Bricks059.png",
            "Bricks059_1K-JPG.blend",
            "Bricks059_1K-JPG.mtlx",
            "Bricks059_1K-JPG.usda",
            "Bricks059_1K-JPG.usdc",
            "Bricks059_1K-JPG_AmbientOcclusion.jpg",
            "Bricks059_1K-JPG_Color.jpg",
            "Bricks059_1K-JPG_Displacement.jpg",
            "Bricks059_1K-JPG_NormalDX.jpg",
            "Bricks059_1K-JPG_NormalGL.jpg",
            "Bricks059_1K-JPG_Roughness.jpg",
        ];
        let (files, g) = run_promoted(&names);
        assert_eq!(g.len(), 1, "{g:?}");
        assert_eq!((g[0].name.as_str(), g[0].asset_type), ("Bricks059", AssetType::Material));
        assert_eq!(g[0].members.len(), names.len());
        assert!(files[0].is_preview, "the plain PNG is the preview");
        let refs: Vec<&str> = names.to_vec();
        assert_eq!(provider_for("D:\\Downloads\\Bricks059_1K-JPG\\", &refs), "AMBIENTCG");
    }

    #[test]
    fn polyhaven_download_is_one_material() {
        let names = [
            "brick_wall_001_1k.blend",
            "brick_wall_001_arm_1k.jpg",
            "brick_wall_001_diff_1k.jpg",
            "brick_wall_001_disp_1k.png",
            "brick_wall_001_nor_gl_1k.exr",
            "brick_wall_001_rough_1k.jpg",
        ];
        let (_, g) = run_promoted(&names);
        assert_eq!(g.len(), 1, "{g:?}");
        assert_eq!((g[0].name.as_str(), g[0].asset_type), ("brick wall 001", AssetType::Material));
        assert_eq!(g[0].members.len(), names.len());
        assert_eq!(provider_for("D:\\dl\\", &names), "POLYHAVEN");
        assert_eq!(provider_for("D:\\dl\\", &["kloppenheim_06_4k.hdr"]), "POLYHAVEN");
        assert_eq!(provider_for("D:\\dl\\", &["sky_4k.hdr"]), "UNKNOWN");
    }

    #[test]
    fn poliigon_names_and_real_models() {
        assert_eq!(provider_for("D:\\dl\\", &["WoodPlanksOld001_COL_VAR1_4K.jpg"]), "POLIIGON");
        assert_eq!(provider_for("D:\\dl\\", &["Poliigon_BrickWall_7854_BaseColor.jpg"]), "POLIIGON");
        assert_eq!(provider_for("D:\\dl\\", &["photo.jpg"]), "UNKNOWN");
        // A real model format with the material's name keeps it a model.
        let (_, g) = run_promoted(&["Rock_COL.jpg", "Rock_NRM.jpg", "Rock.fbx", "Rock.blend", "Rock.jpg"]);
        assert_eq!(g.len(), 1, "{g:?}");
        assert_eq!(g[0].asset_type, AssetType::Model);
        assert_eq!(g[0].members.len(), 5);
    }

    #[test]
    fn model_with_preview() {
        let (files, g) = run(&["chair.fbx", "chair_preview.png"]);
        assert_eq!(g.len(), 1);
        assert_eq!((g[0].name.as_str(), g[0].asset_type), ("chair", AssetType::Model));
        assert_eq!(g[0].members.len(), 2);
        assert!(g[0].members.iter().any(|&i| files[i].file_name == "chair_preview.png"));
    }

    #[test]
    fn hdri_image_and_file() {
        let (_, g) = run(&["sky_4k.hdr", "sky_8k.hdr", "night.exr", "photo.png", "pack.zip"]);
        let kinds: Vec<(&str, AssetType)> = g.iter().map(|a| (a.name.as_str(), a.asset_type)).collect();
        assert_eq!(
            kinds,
            vec![
                ("night", AssetType::Hdri),
                ("pack", AssetType::Unknown),
                ("photo", AssetType::Image),
                ("sky", AssetType::Hdri)
            ]
        );
        assert_eq!(g.iter().find(|a| a.name == "sky").unwrap().members.len(), 2);
    }

    #[test]
    fn project_maps_and_orphans() {
        let (_, g) = run(&["scene.blend", "scene_COL.png", "lone_NRM.png", "a_render.jpg", "b_render.jpg", "x.fbx", "y.obj"]);
        // Two native keys besides scene → maps only join by key; lone normal map becomes IMAGE.
        let scene = g.iter().find(|a| a.name == "scene").unwrap();
        assert_eq!(scene.asset_type, AssetType::Project);
        assert_eq!(scene.members.len(), 2);
        assert!(g.iter().any(|a| a.name == "lone_NRM" && a.asset_type == AssetType::Image));
        assert!(g.iter().any(|a| a.name == "a_render" && a.asset_type == AssetType::Image));
        assert_eq!(provider_source("D:\\Assets\\Poliigon\\Wood"), "POLIIGON");
        assert_eq!(provider_source("D:\\Poly Haven\\sky"), "POLYHAVEN");
        assert_eq!(provider_source("D:\\misc"), "UNKNOWN");
    }
}
