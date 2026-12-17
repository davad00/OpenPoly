//! Tiling (seamless texture) detection.
//!
//! An image tiles when its wrap-around seams look like its interior: the
//! difference between the first and last column (and row) is compared with
//! the difference between neighbouring columns (the texture's own detail
//! level) and between columns half the image apart (unrelated content).
//! The image is analysed at up to `ANALYSIS_SIZE` pixels on its long side.

use crate::cache::{ThumbError, make_thumbnail};
use image::DynamicImage;
use std::path::Path;

pub const ANALYSIS_SIZE: u32 = 256;
/// Seam score at or below which an axis counts as tiling.
pub const TILING_THRESHOLD: f32 = 0.35;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TilingResult {
    /// 0 = seam as smooth as the interior, 1 = seam as different as unrelated content.
    pub score_x: f32,
    pub score_y: f32,
}

impl TilingResult {
    pub fn tiles_x(&self) -> bool {
        self.score_x <= TILING_THRESHOLD
    }
    pub fn tiles_y(&self) -> bool {
        self.score_y <= TILING_THRESHOLD
    }
    /// Tiles in both directions.
    pub fn is_tiling(&self) -> bool {
        self.tiles_x() && self.tiles_y()
    }
}

/// Decodes `src` (any format the thumbnailer reads, HDR/EXR tone-mapped) and
/// runs `detect_tiling` on it.
pub fn detect_tiling_file(src: &Path) -> Result<TilingResult, ThumbError> {
    Ok(detect_tiling(&make_thumbnail(src, ANALYSIS_SIZE)?))
}

pub fn detect_tiling(img: &DynamicImage) -> TilingResult {
    let g = img.to_luma32f();
    let (w, h) = (g.width() as usize, g.height() as usize);
    let px = |x: usize, y: usize| g.get_pixel(x as u32, y as u32).0[0];
    let score_x = axis_score(w, h, |i, t| px(i, t));
    let score_y = axis_score(h, w, |i, t| px(t, i));
    TilingResult { score_x, score_y }
}

/// Seam score along one axis of length `n` (with `lines` lines across it);
/// `px(i, line)` reads position `i` on a line.
fn axis_score(n: usize, lines: usize, px: impl Fn(usize, usize) -> f32) -> f32 {
    if n < 6 || lines == 0 {
        return 0.0;
    }
    let (mut seam, mut near, mut far) = (0.0f32, 0.0f32, 0.0f32);
    // Several offsets, so a pattern whose period divides one of them still
    // reads as unrelated content at the others.
    let offsets = [n / 3, n / 2, 2 * n / 3];
    for t in 0..lines {
        seam += (px(0, t) - px(n - 1, t)).abs();
        for &k in &offsets {
            far += (px(0, t) - px(k, t)).abs() + (px(n - 1, t) - px(n - 1 - k, t)).abs();
        }
        for i in 0..n - 1 {
            near += (px(i, t) - px(i + 1, t)).abs();
        }
    }
    let seam = seam / lines as f32;
    let near = near / (lines * (n - 1)) as f32;
    let far = far / (lines * 2 * offsets.len()) as f32;
    let span = far - near;
    if span < 0.005 {
        // Flat or pure noise: the seam is judged against the detail level.
        return if seam <= near * 2.0 + 0.01 { 0.0 } else { 1.0 };
    }
    ((seam - near) / span).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};
    use std::f32::consts::TAU;

    fn periodic(w: u32, h: u32) -> DynamicImage {
        DynamicImage::ImageRgb8(RgbImage::from_fn(w, h, |x, y| {
            let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
            let s = (TAU * 3.0 * u).sin() * 0.5 + (TAU * 2.0 * v).cos() * 0.3 + (TAU * (5.0 * u + 4.0 * v)).sin() * 0.2;
            let c = (128.0 + s * 100.0) as u8;
            Rgb([c, c / 2, 255 - c])
        }))
    }

    #[test]
    fn periodic_pattern_tiles() {
        let r = detect_tiling(&periodic(512, 384));
        assert!(r.is_tiling(), "{r:?}");
    }

    #[test]
    fn gradient_and_offset_pattern_do_not_tile() {
        let grad = DynamicImage::ImageRgb8(RgbImage::from_fn(256, 256, |x, y| Rgb([x as u8, y as u8, 0])));
        let r = detect_tiling(&grad);
        assert!(!r.tiles_x() && !r.tiles_y(), "{r:?}");
        // A periodic pattern cropped at a non-period width tiles vertically only.
        let crop = periodic(512, 256).crop_imm(0, 0, 300, 256);
        let r = detect_tiling(&crop);
        assert!(!r.tiles_x() && r.tiles_y(), "{r:?}");
        assert!(!r.is_tiling());
    }

    #[test]
    fn flat_colour_tiles() {
        let flat = DynamicImage::ImageRgb8(RgbImage::from_pixel(64, 64, Rgb([90, 90, 90])));
        assert!(detect_tiling(&flat).is_tiling());
    }

    #[test]
    fn detect_from_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("wood_COL.png");
        periodic(256, 256).save(&p).unwrap();
        assert!(detect_tiling_file(&p).unwrap().is_tiling());
    }
}
