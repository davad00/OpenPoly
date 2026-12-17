//! Local name search, reconstructed from the native `get_name_scores` in
//! `polydex.cp311-win_amd64.pyd`.
//!
//! Each asset's name is matched against the query; its parent and
//! grandparent folder names are matched too, weighted 0.5 and 0.2, under the
//! "folder" tier. The best of the three wins.

use arc_swap::ArcSwap;
use std::collections::{HashMap, HashSet};
use rayon::prelude::*;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
pub struct NameHit {
    pub id: i64,
    pub score: f64,
    pub tier: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tier {
    Exact,
    Prefix,
    Token,
    Typo,
    Folder,
}

impl Tier {
    fn name(self) -> &'static str {
        match self {
            Tier::Exact => "exact",
            Tier::Prefix => "prefix",
            Tier::Token => "token",
            Tier::Typo => "typo",
            Tier::Folder => "folder",
        }
    }
}

/// Native tokenizer: ASCII non-alphanumerics separate tokens; a token also
/// breaks between a digit and a non-digit (except a digit followed by a
/// single trailing letter, e.g. "4k"), at a lowerâ†’upper change, and before
/// the last capital of an acronym ("HDRMap" â†’ "hdr", "map"). ASCII letters
/// are lower-cased; non-ASCII bytes are kept as they are.
pub fn tokenize(s: &str) -> Vec<String> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut cur: Vec<u8> = Vec::new();
    for i in 0..b.len() {
        let c = b[i];
        if c < 0x80 && !c.is_ascii_alphanumeric() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if !cur.is_empty() {
            let prev = b[i - 1];
            let next = b.get(i + 1).copied().unwrap_or(0);
            let unit_suffix = prev.is_ascii_digit() && c.is_ascii_alphabetic() && !next.is_ascii_alphabetic();
            if !unit_suffix {
                let split = prev.is_ascii_digit() != c.is_ascii_digit()
                    || (prev.is_ascii_lowercase() && c.is_ascii_uppercase())
                    || (prev.is_ascii_uppercase() && c.is_ascii_uppercase() && next.is_ascii_lowercase());
                if split {
                    out.push(std::mem::take(&mut cur));
                }
            }
        }
        cur.push(if c < 0x80 { c.to_ascii_lowercase() } else { c });
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out.into_iter().map(|t| String::from_utf8_lossy(&t).into_owned()).collect()
}

/// Levenshtein distance, or `None` when it exceeds `max`.
fn bounded_levenshtein(a: &[u8], b: &[u8], max: usize) -> Option<usize> {
    if a.len().abs_diff(b.len()) > max {
        return None;
    }
    // Tokens are short; long ones fall back to the heap.
    let (mut pa, mut ra) = ([0usize; 64], [0usize; 64]);
    let (mut pv, mut rv);
    let (mut prev, mut row): (&mut [usize], &mut [usize]) = if b.len() < 64 {
        (&mut pa[..=b.len()], &mut ra[..=b.len()])
    } else {
        pv = vec![0; b.len() + 1];
        rv = vec![0; b.len() + 1];
        (&mut pv[..], &mut rv[..])
    };
    for (j, p) in prev.iter_mut().enumerate() {
        *p = j;
    }
    for (i, &ca) in a.iter().enumerate() {
        row[0] = i + 1;
        let mut best = row[0];
        for (j, &cb) in b.iter().enumerate() {
            row[j + 1] = (prev[j + 1] + 1).min(row[j] + 1).min(prev[j] + usize::from(ca != cb));
            best = best.min(row[j + 1]);
        }
        if best > max {
            return None;
        }
        std::mem::swap(&mut prev, &mut row);
    }
    (prev[b.len()] <= max).then_some(prev[b.len()])
}

/// Per-query table for one query token against every vocabulary token:
/// `sub` is 3 for equal, 2 for prefix, 1 for substring, 0 for none; `typo`
/// is the non-zero edit distance within the token's allowance, else 0.
struct TokenTable {
    sub: Vec<u8>,
    typo: Vec<u8>,
}

impl TokenTable {
    fn new(q: &str, vocab: &[Box<str>]) -> Self {
        let max = match q.len() {
            0..=4 => 0,
            5..=7 => 1,
            _ => 2,
        };
        let (sub, typo) = vocab
            .par_iter()
            .with_min_len(4096)
            .map(|t| {
                let t: &str = t;
                let sub = if t == q {
                    3
                } else if t.starts_with(q) {
                    2
                } else if t.contains(q) {
                    1
                } else {
                    0
                };
                let typo = if sub == 0 && max > 0 { bounded_levenshtein(q.as_bytes(), t.as_bytes(), max).unwrap_or(0) as u8 } else { 0 };
                (sub, typo)
            })
            .unzip();
        Self { sub, typo }
    }

    /// Best match of the query token against a candidate's tokens:
    /// (score, via_typo). Equal 1.0, prefix 0.9, substring 0.6; otherwise the
    /// smallest non-zero edit distance d (â‰¤1 for 5â€“7 bytes, â‰¤2 for 8+) scores
    /// 1 âˆ’ 0.3Â·d.
    fn match_tokens(&self, cand: &[u32]) -> Option<(f64, bool)> {
        let mut best = 0u8;
        let mut d = u8::MAX;
        for &t in cand {
            let t = t as usize;
            best = best.max(self.sub[t]);
            if self.typo[t] > 0 {
                d = d.min(self.typo[t]);
            }
        }
        match best {
            3 => Some((1.0, false)),
            2 => Some((0.9, false)),
            1 => Some((0.6, false)),
            _ => (d != u8::MAX).then(|| (1.0 - f64::from(d) * 0.3, true)),
        }
    }
}

/// Match of the query against one candidate string (token ids + the
/// concatenated tokens).
fn match_string(tables: &[TokenTable], q_joined: &str, cand: &[u32], joined: &str) -> Option<(f64, Tier)> {
    if cand.is_empty() {
        return None;
    }
    if joined == q_joined {
        return Some((1.0, Tier::Exact));
    }
    if joined.starts_with(q_joined) {
        return Some((0.9, Tier::Prefix));
    }
    let mut sum = 0.0;
    let mut typo = false;
    for t in tables {
        let (s, ty) = t.match_tokens(cand)?;
        sum += s;
        typo |= ty;
    }
    Some((sum / tables.len() as f64 * 0.8, if typo { Tier::Typo } else { Tier::Token }))
}

#[derive(Debug, Clone)]
struct Entry {
    id: i64,
    name: Box<[u32]>,
    joined: Box<str>,
    folder: u32,
    grand_folder: u32,
    name_len: usize,
}

#[derive(Debug, Clone)]
struct Folder {
    tokens: Box<[u32]>,
    joined: Box<str>,
}

/// Last and second-to-last components of a directory path.
fn folder_names(dir: &str) -> (&str, &str) {
    let mut parts = dir.split(['/', '\\']).filter(|p| !p.is_empty()).rev();
    let parent = parts.next().unwrap_or("");
    let grand = parts.next().unwrap_or("");
    (parent, grand)
}

/// In-memory index of asset names. Tokens are interned into a vocabulary
/// and folder names into a table, so a query scores each distinct token and
/// each distinct folder once (docs/search-benchmark.md).
#[derive(Debug, Clone, Default)]
pub struct NameIndex {
    entries: Vec<Entry>,
    vocab: Vec<Box<str>>,
    folders: Vec<Folder>,
}

pub type SharedNameIndex = Arc<ArcSwap<NameIndex>>;

#[derive(Default)]
struct Builder {
    vocab: Vec<Box<str>>,
    vocab_ids: HashMap<String, u32>,
    folders: Vec<Folder>,
    folder_ids: HashMap<String, u32>,
}

impl Builder {
    fn tokens(&mut self, s: &str) -> (Box<[u32]>, Box<str>) {
        let toks = tokenize(s);
        let joined = toks.concat().into_boxed_str();
        let ids = toks
            .into_iter()
            .map(|t| {
                if let Some(&i) = self.vocab_ids.get(&t) {
                    return i;
                }
                let i = self.vocab.len() as u32;
                self.vocab.push(t.clone().into_boxed_str());
                self.vocab_ids.insert(t, i);
                i
            })
            .collect();
        (ids, joined)
    }

    fn folder(&mut self, name: &str) -> u32 {
        if let Some(&i) = self.folder_ids.get(name) {
            return i;
        }
        let (tokens, joined) = self.tokens(name);
        let i = self.folders.len() as u32;
        self.folders.push(Folder { tokens, joined });
        self.folder_ids.insert(name.to_string(), i);
        i
    }
}

impl NameIndex {
    /// Names only, without folder matching.
    pub fn new<I, S>(rows: I) -> Self
    where
        I: IntoIterator<Item = (i64, S)>,
        S: AsRef<str>,
    {
        Self::with_folders(rows.into_iter().map(|(id, n)| (id, n, "")))
    }

    /// Rows of (id, name, directory_path).
    pub fn with_folders<I, S, D>(rows: I) -> Self
    where
        I: IntoIterator<Item = (i64, S, D)>,
        S: AsRef<str>,
        D: AsRef<str>,
    {
        let mut b = Builder::default();
        let entries = rows
            .into_iter()
            .map(|(id, name, dir)| {
                let (parent, grand) = folder_names(dir.as_ref());
                let (name_toks, joined) = b.tokens(name.as_ref());
                Entry {
                    id,
                    name_len: name.as_ref().len(),
                    name: name_toks,
                    joined,
                    folder: b.folder(parent),
                    grand_folder: b.folder(grand),
                }
            })
            .collect();
        Self { entries, vocab: b.vocab, folders: b.folders }
    }

    pub fn shared(self) -> SharedNameIndex {
        Arc::new(ArcSwap::from_pointee(self))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Matches best first; ties go to the shorter name, then the lower id
    /// (tie order is ours; the native order is not established).
    pub fn name_scores(&self, query: &str, scope: Option<&HashSet<i64>>, limit: usize) -> Vec<NameHit> {
        let q_tokens = tokenize(query);
        if q_tokens.is_empty() || limit == 0 {
            return Vec::new();
        }
        let q_joined = q_tokens.concat();
        let tables: Vec<TokenTable> = q_tokens.iter().map(|q| TokenTable::new(q, &self.vocab)).collect();
        let folder_scores: Vec<Option<f64>> =
            self.folders.par_iter().map(|f| match_string(&tables, &q_joined, &f.tokens, &f.joined).map(|(s, _)| s)).collect();
        let mut hits: Vec<(NameHit, usize)> = self
            .entries
            .par_iter()
            .with_min_len(4096)
            .filter(|e| scope.is_none_or(|s| s.contains(&e.id)))
            .filter_map(|e| {
                let mut best = match_string(&tables, &q_joined, &e.name, &e.joined);
                for (f, weight) in [(e.folder, 0.5), (e.grand_folder, 0.2)] {
                    if let Some(s) = folder_scores[f as usize] {
                        let s = s * weight;
                        if best.is_none_or(|(b, _)| b < s) {
                            best = Some((s, Tier::Folder));
                        }
                    }
                }
                best.map(|(score, t)| (NameHit { id: e.id, score, tier: t.name() }, e.name_len))
            })
            .collect();
        let order = |(a, al): &(NameHit, usize), (b, bl): &(NameHit, usize)| {
            b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then(al.cmp(bl)).then(a.id.cmp(&b.id))
        };
        if hits.len() > limit {
            hits.select_nth_unstable_by(limit - 1, order);
            hits.truncate(limit);
        }
        hits.sort_by(order);
        hits.into_iter().map(|(h, _)| h).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizer_matches_native_rules() {
        assert_eq!(tokenize("Wood_Planks_COL_4K"), ["wood", "planks", "col", "4k"]);
        assert_eq!(tokenize("woodPlanks2"), ["wood", "planks", "2"]);
        assert_eq!(tokenize("HDRMap"), ["hdr", "map"]);
        assert_eq!(tokenize("v2rock"), ["v", "2", "rock"]);
        assert!(tokenize(" -_ ").is_empty());
    }

    #[test]
    fn tiers_and_scores() {
        let idx = NameIndex::new([(4, "Woood"), (3, "Old Wood"), (2, "Wood Planks"), (1, "Wood"), (5, "Brick")]);
        let hits = idx.name_scores("wood", None, 10);
        let order: Vec<(i64, &str)> = hits.iter().map(|h| (h.id, h.tier)).collect();
        // "woood" vs "wood": 4-byte query allows no typo, but "woood" does not contain "wood".
        assert_eq!(order, vec![(1, "exact"), (2, "prefix"), (3, "token")]);
        assert_eq!(hits[0].score, 1.0);
        assert_eq!(hits[1].score, 0.9);
        assert!((hits[2].score - 0.8).abs() < 1e-9);
    }

    #[test]
    fn typo_substring_and_folder() {
        let idx = NameIndex::with_folders([
            (1, "Driftwood", "C:/lib"),
            (2, "Concrte", "C:/lib"),
            (3, "Asset 7", "C:/lib/Concrete/Set A"),
            (4, "Asset 8", "C:/lib/Concrete"),
        ]);
        let wood = idx.name_scores("wood", None, 10);
        assert_eq!((wood[0].id, wood[0].tier), (1, "token"));
        assert!((wood[0].score - 0.48).abs() < 1e-9);
        let conc = idx.name_scores("concrete", None, 10);
        let by_id = |id| conc.iter().find(|h| h.id == id).unwrap();
        assert_eq!(by_id(2).tier, "typo");
        assert!((by_id(2).score - 0.56).abs() < 1e-9);
        assert_eq!(by_id(4).tier, "folder");
        assert!((by_id(4).score - 0.5).abs() < 1e-9);
        assert!((by_id(3).score - 0.2).abs() < 1e-9);
        let scope: HashSet<i64> = [1].into();
        assert_eq!(idx.name_scores("wood", Some(&scope), 10).len(), 1);
        assert!(idx.name_scores("  ", None, 10).is_empty());
    }
}
