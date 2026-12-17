//! Semantic search hook. The ONNX SigLIP 2 provider lives in the
//! `openpoly-semantic` crate; `NullSemantic` is the fallback.

use serde::Serialize;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SemanticStatus {
    Unavailable,
    Loading,
    Ready,
}

#[derive(Debug, Error)]
pub enum SemanticError {
    #[error("semantic search is unavailable in OpenPoly")]
    Unavailable,
    #[error("semantic model is loading")]
    Loading,
    #[error("{0}")]
    Other(String),
}

pub trait SemanticProvider: Send + Sync {
    fn status(&self) -> SemanticStatus;
    fn text_vector(&self, text: &str) -> Result<Vec<f32>, SemanticError>;
    fn image_vector(&self, image: &[u8]) -> Result<Vec<f32>, SemanticError>;
    /// (asset id, cosine), most similar first.
    fn search(&self, vector: &[f32], limit: usize) -> Vec<(i64, f32)>;
    /// The library's (asset id, thumbnail path) list after a scan; the
    /// provider embeds thumbnails it has no vector for yet.
    fn sync(&self, _items: Vec<(i64, String)>) {}
    /// The stored vector of an asset's thumbnail (for Find similar).
    fn asset_vector(&self, _asset_id: i64) -> Option<Vec<f32>> {
        None
    }
    /// Assets most similar to sset_id (Pro Search Find similar), itself excluded.
    fn similar(&self, asset_id: i64, limit: usize) -> Vec<(i64, f32)> {
        self.asset_vector(asset_id).map_or_else(Vec::new, |v| self.search(&v, limit + 1).into_iter().filter(|(id, _)| *id != asset_id).take(limit).collect())
    }
    /// Why the provider is unavailable, for the UI.
    fn detail(&self) -> Option<String> {
        None
    }
}

/// Decodes the request's `image` field: base64 (optionally a `data:` URL),
/// as the original's `SearchRequest.image` (models.py).
pub fn decode_image_arg(s: &str) -> Option<Vec<u8>> {
    let s = s.split_once("base64,").map_or(s, |(_, b)| b);
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\r' | b'\n' | b' ' => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Always unavailable; search then runs with an empty local-vector list,
/// as the original does for non-Pro users.
#[derive(Debug, Default, Clone, Copy)]
pub struct NullSemantic;

impl SemanticProvider for NullSemantic {
    fn status(&self) -> SemanticStatus {
        SemanticStatus::Unavailable
    }
    fn text_vector(&self, _: &str) -> Result<Vec<f32>, SemanticError> {
        Err(SemanticError::Unavailable)
    }
    fn image_vector(&self, _: &[u8]) -> Result<Vec<f32>, SemanticError> {
        Err(SemanticError::Unavailable)
    }
    fn search(&self, _: &[f32], _: usize) -> Vec<(i64, f32)> {
        Vec::new()
    }
}
