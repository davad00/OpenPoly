//! Minimal SentencePiece reader and BPE encoder for the SigLIP 2 (Gemma)
//! `tokenizer.model`. Only what text queries need: the piece table from the
//! `ModelProto` protobuf, `▁` for spaces, score-ordered BPE merges and
//! `<0xXX>` byte fallback.
use std::collections::HashMap;

const NORMAL: u64 = 1;
const UNKNOWN: u64 = 2;
const CONTROL: u64 = 3;
const USER_DEFINED: u64 = 4;
const BYTE: u64 = 6;

#[derive(Debug)]
pub struct Tokenizer {
    ids: HashMap<String, (u32, f32, u64)>,
    bytes: [Option<u32>; 256],
    pub unk: u32,
    pub pad: u32,
    pub eos: Option<u32>,
}

fn varint(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let b = *buf.get(*pos)?;
        *pos += 1;
        v |= u64::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Some(v);
        }
    }
    None
}

/// Iterates (field, wire type, payload) of one protobuf message.
fn fields(buf: &[u8]) -> Option<Vec<(u64, u64, &[u8], u64)>> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < buf.len() {
        let key = varint(buf, &mut pos)?;
        let (field, wire) = (key >> 3, key & 7);
        match wire {
            0 => {
                let v = varint(buf, &mut pos)?;
                out.push((field, wire, &buf[0..0], v));
            }
            1 => {
                let s = buf.get(pos..pos + 8)?;
                pos += 8;
                out.push((field, wire, s, 0));
            }
            2 => {
                let len = varint(buf, &mut pos)? as usize;
                let s = buf.get(pos..pos.checked_add(len)?)?;
                pos += len;
                out.push((field, wire, s, 0));
            }
            5 => {
                let s = buf.get(pos..pos + 4)?;
                pos += 4;
                out.push((field, wire, s, 0));
            }
            _ => return None,
        }
    }
    Some(out)
}

impl Tokenizer {
    pub fn from_bytes(buf: &[u8]) -> Result<Self, String> {
        let bad = || "tokenizer.model is not a SentencePiece model".to_string();
        let mut ids = HashMap::new();
        let mut bytes = [None; 256];
        let (mut unk, mut pad, mut eos) = (0, None, None);
        let mut id = 0u32;
        for (field, wire, payload, _) in fields(buf).ok_or_else(bad)? {
            if field != 1 || wire != 2 {
                continue;
            }
            let (mut piece, mut score, mut kind) = (String::new(), 0f32, NORMAL);
            for (f, w, p, v) in fields(payload).ok_or_else(bad)? {
                match (f, w) {
                    (1, 2) => piece = String::from_utf8_lossy(p).into_owned(),
                    (2, 5) => score = f32::from_le_bytes(p.try_into().map_err(|_| bad())?),
                    (3, 0) => kind = v,
                    _ => {}
                }
            }
            match kind {
                UNKNOWN => unk = id,
                BYTE => {
                    if let Some(hex) = piece.strip_prefix("<0x").and_then(|s| s.strip_suffix('>')) {
                        if let Ok(b) = u8::from_str_radix(hex, 16) {
                            bytes[b as usize] = Some(id);
                        }
                    }
                }
                CONTROL => match piece.as_str() {
                    "<pad>" => pad = Some(id),
                    "<eos>" | "</s>" => eos = Some(id),
                    _ => {}
                },
                _ => {}
            }
            ids.insert(piece, (id, score, kind));
            id += 1;
        }
        if ids.is_empty() {
            return Err(bad());
        }
        Ok(Self { ids, bytes, unk, pad: pad.unwrap_or(0), eos })
    }

    fn mergeable(&self, piece: &str) -> Option<f32> {
        match self.ids.get(piece) {
            Some(&(_, score, kind)) if kind == NORMAL || kind == USER_DEFINED => Some(score),
            _ => None,
        }
    }

    /// Token ids of `text` (no special tokens).
    pub fn encode(&self, text: &str) -> Vec<u32> {
        let normalized = text.replace(' ', "\u{2581}");
        let mut syms: Vec<String> = normalized.chars().map(String::from).collect();
        loop {
            let mut best: Option<(usize, f32)> = None;
            for i in 0..syms.len().saturating_sub(1) {
                let merged = format!("{}{}", syms[i], syms[i + 1]);
                if let Some(score) = self.mergeable(&merged) {
                    if best.is_none_or(|(_, s)| score > s) {
                        best = Some((i, score));
                    }
                }
            }
            let Some((i, _)) = best else { break };
            let next = syms.remove(i + 1);
            syms[i].push_str(&next);
        }
        let mut out = Vec::new();
        for s in &syms {
            match self.ids.get(s.as_str()) {
                Some(&(id, _, _)) => out.push(id),
                None => {
                    for b in s.bytes() {
                        out.push(self.bytes[b as usize].unwrap_or(self.unk));
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn piece(p: &str, score: f32, kind: u64) -> Vec<u8> {
        let mut m = vec![0x0a, p.len() as u8];
        m.extend_from_slice(p.as_bytes());
        m.push(0x15);
        m.extend_from_slice(&score.to_le_bytes());
        m.extend_from_slice(&[0x18, kind as u8]);
        let mut out = vec![0x0a, m.len() as u8];
        out.extend(m);
        out
    }

    #[test]
    fn bpe_merges_by_score_and_falls_back_to_bytes() {
        let mut model = Vec::new();
        for (p, s, k) in [
            ("<pad>", 0.0, CONTROL),
            ("<eos>", 0.0, CONTROL),
            ("<unk>", 0.0, UNKNOWN),
            ("<0x21>", 0.0, BYTE),
            ("r", -5.0, NORMAL),
            ("o", -5.0, NORMAL),
            ("c", -5.0, NORMAL),
            ("k", -5.0, NORMAL),
            ("ro", -1.0, NORMAL),
            ("ck", -2.0, NORMAL),
            ("rock", -0.5, NORMAL),
            ("\u{2581}", -3.0, NORMAL),
        ] {
            model.extend(piece(p, s, k));
        }
        let t = Tokenizer::from_bytes(&model).unwrap();
        assert_eq!((t.pad, t.eos, t.unk), (0, Some(1), 2));
        assert_eq!(t.encode("rock"), vec![10]);
        assert_eq!(t.encode("rock !"), vec![10, 11, 3]);
        assert_eq!(t.encode("z"), vec![2]);
    }
}
