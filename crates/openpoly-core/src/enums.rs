//! Integer enums stored in the library database, in the order of the
//! assetEngine string tables.

macro_rules! int_enum {
    ($(#[$m:meta])* $name:ident { $($var:ident => $s:literal),* $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum $name { $($var),* }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$var),*];

            pub fn to_i64(self) -> i64 {
                self as i64
            }

            pub fn from_i64(value: i64) -> Option<Self> {
                Self::ALL.get(usize::try_from(value).ok()?).copied()
            }

            /// The original upper-case name.
            pub fn name(self) -> &'static str {
                match self { $($name::$var => $s),* }
            }

            /// Case-insensitive parse of the name.
            pub fn parse(s: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|v| v.name().eq_ignore_ascii_case(s))
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(self.name())
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let s = String::deserialize(d)?;
                Self::parse(&s).ok_or_else(|| serde::de::Error::custom(format!("unknown value {s}")))
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.name())
            }
        }
    };
}

int_enum!(
    /// `assets.type`. `Unknown` is shown to users and clients as `FILE`.
    AssetType {
        Unknown => "FILE",
        Model => "MODEL",
        Material => "MATERIAL",
        Image => "IMAGE",
        Hdri => "HDRI",
        Project => "PROJECT",
    }
);

impl AssetType {
    /// Parses client filter strings, accepting the aliases the original maps.
    pub fn parse_filter(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "unknown" | "file" => Some(Self::Unknown),
            "hdr" => Some(Self::Hdri),
            "pbr" | "texture" => Some(Self::Material),
            other => Self::parse(other),
        }
    }

    /// Display label used by the UI ("Model", "HDRI", ...).
    pub fn label(self) -> &'static str {
        match self {
            Self::Unknown => "File",
            Self::Model => "Model",
            Self::Material => "Material",
            Self::Image => "Image",
            Self::Hdri => "HDRI",
            Self::Project => "Project",
        }
    }
}

int_enum!(
    /// `data_files.extension`, in the order of assetEngine.dll's extension
    /// name table.
    FileExt {
        Other => "UNKNOWN", Jpg => "JPG", Png => "PNG", Webp => "WEBP", Tiff => "TIFF", Hdr => "HDR", Exr => "EXR",
        Blend => "BLEND", C4d => "C4D", Skp => "SKP", Max => "MAX", Obj => "OBJ", Fbx => "FBX",
        Gltf => "GLTF", Usd => "USD", Stl => "STL", Maya => "MAYA", Dae => "DAE", Sbs => "SBS",
        Sbsar => "SBSAR",
    }
);

impl FileExt {
    /// Maps a lower- or upper-case file extension (no dot).
    pub fn from_extension(ext: &str) -> Self {
        match ext.to_ascii_lowercase().as_str() {
            "jpg" | "jpeg" => Self::Jpg,
            "png" => Self::Png,
            "webp" => Self::Webp,
            "tif" | "tiff" => Self::Tiff,
            "hdr" => Self::Hdr,
            "exr" => Self::Exr,
            "blend" => Self::Blend,
            "c4d" => Self::C4d,
            "skp" => Self::Skp,
            "max" => Self::Max,
            "obj" => Self::Obj,
            "fbx" => Self::Fbx,
            "gltf" | "glb" => Self::Gltf,
            "usd" | "usda" | "usdc" | "usdz" => Self::Usd,
            "stl" => Self::Stl,
            "ma" | "mb" => Self::Maya,
            "dae" => Self::Dae,
            "sbs" => Self::Sbs,
            "sbsar" => Self::Sbsar,
            _ => Self::Other,
        }
    }

    pub fn is_image(self) -> bool {
        matches!(self, Self::Jpg | Self::Png | Self::Webp | Self::Tiff | Self::Hdr | Self::Exr)
    }

    pub fn is_hdr(self) -> bool {
        matches!(self, Self::Hdr | Self::Exr)
    }
}

int_enum!(
    /// `data_files.type`, in assetEngine.dll order (F-ENUM-TYPE).
    FileType {
        Unknown => "UNKNOWN", MapType => "MAPTYPE", Preview => "PREVIEW", NativeFile => "NATIVEFILE",
        GenericFile => "GENERICFILE", Hdri => "HDRI",
    }
);

int_enum!(
    /// `data_files.sub_type`, in assetEngine.dll order (F-ENUM-SUBTYPE): `None` is the
    /// native UNKNOWN (0). SPECULAR is outside the native name table; 25 is ours.
    SubType {
        None => "UNKNOWN", Alpha => "ALPHA", AlphaMasked => "ALPHAMASKED", Ao => "AO", Arm => "ARM", Bump => "BUMP",
        Col => "COL", Diff => "DIFF", Disp => "DISP", Emissive => "EMISSIVE", Env => "ENV",
        Fuzz => "FUZZ", Gloss => "GLOSS", IdMap => "IDMAP", Light => "LIGHT", Hdr => "HDR", Mask => "MASK",
        Metalness => "METALNESS", Normal => "NORMAL", Overlay => "OVERLAY", Reflection => "REFLECTION",
        Roughness => "ROUGHNESS", Sss => "SSS", Translucency => "TRANSLUCENCY",
        Transmission => "TRANSMISSION", Specular => "SPECULAR",
    }
);

int_enum!(
    /// `directories.state` (our own values; the original's are unknown).
    DirState { Pending => "PENDING", Scanning => "SCANNING", Ready => "READY", Error => "ERROR" }
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn int_and_string_forms_round_trip() {
        assert_eq!(AssetType::Hdri.to_i64(), 4);
        assert_eq!(AssetType::from_i64(5), Some(AssetType::Project));
        assert_eq!(AssetType::Unknown.name(), "FILE");
        assert_eq!(AssetType::parse_filter("file"), Some(AssetType::Unknown));
        assert_eq!(FileExt::Sbsar.to_i64(), 19);
        assert_eq!(FileExt::Other.to_i64(), 0);
        assert_eq!(FileType::Preview.to_i64(), 2);
        assert_eq!(SubType::Hdr.to_i64(), 15);
        assert_eq!(SubType::Transmission.to_i64(), 24);
        assert_eq!(SubType::Specular.to_i64(), 25);
        assert_eq!(FileExt::from_extension("GLB"), FileExt::Gltf);
        assert_eq!(serde_json::to_string(&SubType::Col).unwrap(), "\"COL\"");
    }
}
