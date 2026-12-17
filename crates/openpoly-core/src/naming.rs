//! File-name token rules shared by the classifier and thumbnail selection.

use crate::enums::SubType;
use regex::Regex;
use std::sync::LazyLock;

pub const PREVIEW_TOKENS: &[&str] = &["atlas", "cube", "preview", "render", "sphere", "thumb", "thumbnail"];

static RESOLUTION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)[_. -](256|512|\d{1,2}k|\d{1,5}dpi)[_. -]").unwrap());
static SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^0-9A-Za-z]+").unwrap());
static RES_TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(256|512|\d{1,2}k|\d{1,5}dpi)$").unwrap());
static LOD_TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^lod\d+$").unwrap());

/// Splits a stem on `[^0-9A-Za-z]+`, keeping the original case.
pub fn split_tokens(stem: &str) -> Vec<&str> {
    SPLIT.split(stem).filter(|t| !t.is_empty()).collect()
}

/// The resolution token of a stem, upper-cased (`4K`).
pub fn resolution(stem: &str) -> Option<String> {
    let padded = format!("_{stem}_");
    RESOLUTION.captures(&padded).map(|c| c[1].to_ascii_uppercase())
}

pub fn is_resolution_token(token: &str) -> bool {
    RES_TOKEN.is_match(token)
}

pub fn is_lod_token(token: &str) -> bool {
    LOD_TOKEN.is_match(token)
}

/// Image format tags that download packs append to the resolution
/// (ambientCG's `_1K-JPG`, `_2K-PNG`). Only stripped right after a
/// resolution token, so a name like "PNG Icons" keeps its first word.
pub const FORMAT_TOKENS: &[&str] = &["jpg", "jpeg", "png", "exr", "tif", "tiff", "webp", "hdr"];
pub fn is_format_token(token: &str) -> bool {
    FORMAT_TOKENS.iter().any(|f| f.eq_ignore_ascii_case(token))
}
pub fn is_preview_token(token: &str) -> bool {
    PREVIEW_TOKENS.iter().any(|p| p.eq_ignore_ascii_case(token))
}

/// The native keyword table of assetEngine.dll's sub-type map, in key order
/// The first set containing a token
/// wins, so "coatopacity" is ALPHA and "coatroughness" is IDMAP. DIFF, ENV,
/// LIGHT, HDR and SPECULAR have no keywords ("diffuse" is COL, "specular"
/// is REFLECTION).
const SUB_TYPE_KEYWORDS: &[(SubType, &[&str])] = &[
    (SubType::Alpha, &["alpha", "opac", "opacity", "coatopacity", "transparency"]),
    (SubType::AlphaMasked, &["alphamasked", "basecoloropacity"]),
    (SubType::Ao, &["ao", "ambientocclusion", "ambient", "occlusion", "cavity"]),
    (SubType::Arm, &["arm", "orm", "metallicroughness"]),
    (SubType::Bump, &["bump", "bump16", "bmp"]),
    (
        SubType::Col,
        &["col", "color", "base", "albedo", "alb", "diffuse", "diff", "dif", "dff", "basecolor", "scatteringcolor"],
    ),
    (SubType::Disp, &["displacement", "disp", "dsp", "disp16", "displ", "displace", "height", "heightmap"]),
    (SubType::Emissive, &["emissive", "emission", "emit", "emissioncolor"]),
    (SubType::Fuzz, &["fuzz", "sheen", "sheencolor"]),
    (SubType::Gloss, &["gloss", "glossy", "glossiness"]),
    (
        SubType::IdMap,
        &[
            "idmap",
            "id",
            "ior",
            "anisotropyangle",
            "anisotropylevel",
            "coatcolor",
            "coatnormal",
            "coatopacity",
            "coatroughness",
            "sheenopacity",
            "sheenroughness",
            "specularedgecolor",
            "specularlevel",
        ],
    ),
    (SubType::Mask, &["colormaskmap", "mask"]),
    (SubType::Metalness, &["metalness", "metal", "mtl", "metallic", "met"]),
    (
        SubType::Normal,
        &[
            "normal",
            "nrm",
            "nrm16",
            "normaldx",
            "normalgl",
            "normalopengl",
            "nor",
            "norm",
            "nrml",
            "normalbump",
            "normals",
            "nmp",
            "nmap",
            "nmr",
            "nomap",
            "normal1",
            "nrmap",
        ],
    ),
    (SubType::Overlay, &["overlay", "overlay16"]),
    (SubType::Reflection, &["refl", "reflection", "reflect", "specularity", "specular", "spec", "spc"]),
    (SubType::Roughness, &["roughness", "rough", "rgh", "coatroughness"]),
    (
        SubType::Sss,
        &[
            "sss",
            "subsurfacescattering",
            "scattering",
            "scatter",
            "scatteringweight",
            "ssspower",
            "scatteringdistance",
            "scatteringdistancescale",
        ],
    ),
    (SubType::Translucency, &["translucency", "translucencycolor"]),
    (SubType::Transmission, &["transmission"]),
];

/// The sub type a whole token names, from the native keyword table.
pub fn sub_type_for_token(token: &str) -> Option<SubType> {
    let t = token.to_ascii_lowercase();
    SUB_TYPE_KEYWORDS.iter().find(|(_, words)| words.contains(&t.as_str())).map(|(st, _)| *st)
}

/// Result of reading a stem's tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StemInfo {
    /// Display base name: tokens before the sub-type token, minus resolution,
    /// LOD and preview tokens, joined with spaces, original case.
    pub base: String,
    /// Lower-case grouping key of `base`.
    pub key: String,
    pub sub_type: Option<SubType>,
    pub is_preview: bool,
    pub resolution: Option<String>,
}

pub fn stem_info(stem: &str) -> StemInfo {
    let tokens = split_tokens(stem);
    // The last sub-type token names the map ("Metal_Plate_ROUGH" is ROUGHNESS).
    let sub_idx = tokens.iter().rposition(|t| sub_type_for_token(t).is_some());
    let is_preview = tokens.iter().any(|t| is_preview_token(t));
    let head = match sub_idx {
        Some(i) if i > 0 => &tokens[..i],
        _ => &tokens[..],
    };
    let mut base_tokens: Vec<&str> = head
        .iter()
        .enumerate()
        .filter(|(i, t)| {
            !is_resolution_token(t)
                && !is_lod_token(t)
                && !is_preview_token(t)
                && !(is_format_token(t) && *i > 0 && is_resolution_token(head[i - 1]))
        })
        .map(|(_, t)| *t)
        .collect();
    if sub_idx == Some(0) || base_tokens.is_empty() {
        // Nothing left (e.g. "albedo.png"): keep the stem itself.
        base_tokens = tokens.clone();
    }
    let base = base_tokens.join(" ");
    StemInfo {
        key: base.to_lowercase(),
        base,
        sub_type: sub_idx.and_then(|i| sub_type_for_token(tokens[i])),
        is_preview,
        resolution: resolution(stem),
    }
}

/// Lower-case grouping key of a free-form name ("Wood Planks" → "wood planks").
pub fn name_key(name: &str) -> String {
    split_tokens(name).join(" ").to_lowercase()
}

/// Pixel count of a resolution label for ordering (`1K` < `4K`); None sorts last.
pub fn resolution_rank(res: Option<&str>) -> u64 {
    let Some(r) = res else { return u64::MAX };
    let r = r.to_ascii_lowercase();
    if let Some(k) = r.strip_suffix('k') {
        return k.parse::<u64>().map(|k| k * 1024).unwrap_or(u64::MAX);
    }
    if let Some(d) = r.strip_suffix("dpi") {
        return d.parse::<u64>().unwrap_or(u64::MAX);
    }
    r.parse().unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stem_rules() {
        let i = stem_info("Wood_COL_4K");
        assert_eq!((i.base.as_str(), i.sub_type, i.resolution.as_deref()), ("Wood", Some(SubType::Col), Some("4K")));
        let i = stem_info("chair_preview");
        assert!(i.is_preview);
        assert_eq!(i.key, "chair");
        assert_eq!(stem_info("Wood_Planks_NRM_2k").key, "wood planks");
        assert_eq!(resolution("tex_512_x").as_deref(), Some("512"));
        assert!(resolution_rank(Some("1K")) < resolution_rank(Some("4K")));
        // ambientCG: the format tag after the resolution is not part of the name.
        let i = stem_info("Bricks059_1K-JPG_Color");
        assert_eq!((i.base.as_str(), i.sub_type, i.resolution.as_deref()), ("Bricks059", Some(SubType::Col), Some("1K")));
        assert_eq!(stem_info("Bricks059_2K-PNG").base, "Bricks059");
        assert_eq!(stem_info("PNG_Icons").base, "PNG Icons");
        // Poly Haven: "nor_gl" names the normal map.
        let i = stem_info("brick_wall_001_nor_gl_1k");
        assert_eq!((i.base.as_str(), i.sub_type), ("brick wall 001", Some(SubType::Normal)));
    }
}
