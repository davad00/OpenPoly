use image::{DynamicImage, ImageFormat, ImageReader, Limits, RgbImage};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use thiserror::Error;

pub const MAX_SIDE: u32 = 16_384;
pub const MAX_DECODED_BYTES: u64 = 512 * 1024 * 1024;
pub const DEFAULT_SIZE: u32 = 256;

#[derive(Debug, Error)]
pub enum ThumbError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("image too large to decode")]
    TooLarge,
    #[error("decode error: {0}")]
    Decode(String),
}

/// Disk cache of PNG thumbnails at `<dir>/<2 hex>/<blake3>.png`.
pub struct ThumbCache {
    dir: PathBuf,
    warned: Mutex<HashSet<PathBuf>>,
}

impl ThumbCache {
    pub fn new(dir: &Path) -> Self {
        Self { dir: dir.to_path_buf(), warned: Mutex::new(HashSet::new()) }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The cache path for `src` in its current state (path, mtime, size).
    pub fn cache_path(&self, src: &Path, size: u32) -> Result<PathBuf, ThumbError> {
        let meta = std::fs::metadata(src)?;
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let key = blake3::hash(format!("{}|{}|{}|{}", src.display(), mtime, meta.len(), size).as_bytes()).to_hex();
        Ok(self.dir.join(&key[..2]).join(format!("{key}.png")))
    }

    /// Returns the cached thumbnail, decoding and writing it on a miss.
    pub fn get_or_create(&self, src: &Path, size: u32) -> Result<PathBuf, ThumbError> {
        let out = self.cache_path(src, size)?;
        if out.is_file() {
            return Ok(out);
        }
        match make_thumbnail(src, size) {
            Ok(img) => {
                if let Some(parent) = out.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let tmp = out.with_extension(format!("{}.tmp", std::process::id()));
                img.save_with_format(&tmp, ImageFormat::Png).map_err(|e| ThumbError::Decode(e.to_string()))?;
                std::fs::rename(&tmp, &out)?;
                Ok(out)
            }
            Err(ThumbError::TooLarge) => {
                tracing::debug!("thumbnail source too large: {}", src.display());
                Err(ThumbError::TooLarge)
            }
            Err(err) => {
                if self.warned.lock().unwrap().insert(src.to_path_buf()) {
                    tracing::warn!("thumbnail decode failed for {}: {err}", src.display());
                }
                Err(err)
            }
        }
    }
}

fn is_hdr_path(src: &Path) -> bool {
    src.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("hdr") || e.eq_ignore_ascii_case("exr"))
}

fn open_reader(src: &Path) -> Result<ImageReader<std::io::BufReader<std::fs::File>>, ThumbError> {
    ImageReader::open(src)?.with_guessed_format().map_err(ThumbError::Io)
}

/// Decodes `src` and scales it to fit `size`×`size`.
pub fn make_thumbnail(src: &Path, size: u32) -> Result<DynamicImage, ThumbError> {
    // Models without a preview image get a rendered 3D thumbnail (the
    // original's GenerateModelPreview: 3/4 framing, studio lighting).
    let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if openpoly_preview3d::MODEL_EXTENSIONS.contains(&ext.as_str()) {
        let maps = openpoly_preview3d::MaterialMaps::guess_near(src);
        let img = openpoly_preview3d::render_model_thumbnail(src, &maps, size).map_err(|e| ThumbError::Decode(e.to_string()))?;
        return Ok(DynamicImage::ImageRgba8(img));
    }
    let (w, h) = open_reader(src)?.into_dimensions().map_err(|e| ThumbError::Decode(e.to_string()))?;
    let bpp: u64 = if is_hdr_path(src) { 16 } else { 8 };
    if w > MAX_SIDE || h > MAX_SIDE || u64::from(w) * u64::from(h) * bpp > MAX_DECODED_BYTES {
        return Err(ThumbError::TooLarge);
    }
    let mut reader = open_reader(src)?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODED_BYTES);
    reader.limits(limits);
    let img = reader.decode().map_err(|e| match e {
        image::ImageError::Limits(_) => ThumbError::TooLarge,
        other => ThumbError::Decode(other.to_string()),
    })?;
    let float = matches!(img.color(), image::ColorType::Rgb32F | image::ColorType::Rgba32F);
    let img = if float || is_hdr_path(src) { tone_map(&img) } else { img };
    Ok(img.thumbnail(size, size))
}

/// Reinhard tone mapping followed by the sRGB transfer curve.
fn tone_map(img: &DynamicImage) -> DynamicImage {
    let f = img.to_rgb32f();
    let mut out = RgbImage::new(f.width(), f.height());
    for (dst, src) in out.pixels_mut().zip(f.pixels()) {
        for c in 0..3 {
            let x = src.0[c].max(0.0);
            let mapped = x / (1.0 + x);
            let srgb = if mapped <= 0.003_130_8 { mapped * 12.92 } else { 1.055 * mapped.powf(1.0 / 2.4) - 0.055 };
            dst.0[c] = (srgb.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        }
    }
    DynamicImage::ImageRgb8(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_and_hdr_decode_and_cache() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("a.png");
        RgbImage::from_pixel(4, 4, image::Rgb([200, 10, 10])).save(&png).unwrap();
        let hdr = dir.path().join("sky.hdr");
        let f = image::Rgb32FImage::from_pixel(4, 4, image::Rgb([2.0, 0.5, 0.1]));
        DynamicImage::ImageRgb32F(f).save_with_format(&hdr, ImageFormat::Hdr).unwrap();

        let cache = ThumbCache::new(&dir.path().join("thumbs"));
        let out = cache.get_or_create(&png, 256).unwrap();
        assert!(out.is_file());
        assert_eq!(out.extension().unwrap(), "png");
        assert_eq!(out.parent().unwrap().file_name().unwrap().len(), 2);
        assert_eq!(cache.get_or_create(&png, 256).unwrap(), out);
        let out = cache.get_or_create(&hdr, 256).unwrap();
        let decoded = image::open(&out).unwrap().to_rgb8();
        // 2.0 → Reinhard 0.667 → sRGB ≈ 213.
        assert!((decoded.get_pixel(0, 0).0[0] as i32 - 213).abs() <= 2);
    }

    #[test]
    fn model_renders_thumbnail() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("quad.obj");
        std::fs::write(&p, "v -1 -1 0\nv 1 -1 0\nv 1 1 0\nv -1 1 0\nf 1 2 3 4\n").unwrap();
        let out = ThumbCache::new(&dir.path().join("t")).get_or_create(&p, 64).unwrap();
        assert_eq!(image::open(out).unwrap().width(), 64);
    }
    #[test]
    fn corrupt_file_is_an_error_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("bad.png");
        std::fs::write(&bad, b"\x89PNG\r\n\x1a\nthis is not a png").unwrap();
        let cache = ThumbCache::new(&dir.path().join("thumbs"));
        assert!(cache.get_or_create(&bad, 256).is_err());
        assert!(cache.get_or_create(&dir.path().join("missing.jpg"), 256).is_err());
    }
}
