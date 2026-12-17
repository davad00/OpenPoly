//! Line-by-line port of `ranking.py`: fuses the local and online name and
//! vector searches by rank.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Local,
    Online,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Online => "online",
        }
    }
}

/// Local ids are integers and online ids strings.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CandidateId {
    Local(i64),
    Online(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub source: Source,
    pub id: CandidateId,
    pub score: f64,
    pub tier: String,
    /// The reciprocal-rank sum that ordered the unpinned part; 0 for pinned.
    pub fused: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FusionParams {
    pub name_weight: f64,
    pub vector_weight: f64,
    pub online_name_weight: f64,
    pub online_vector_weight: f64,
    pub rank_flattening: f64,
    pub pinned_name_score: f64,
}

impl Default for FusionParams {
    fn default() -> Self {
        Self {
            name_weight: 1.0,
            vector_weight: 1.0,
            online_name_weight: 1.0,
            online_vector_weight: 1.0,
            rank_flattening: 60.0,
            pinned_name_score: 0.8,
        }
    }
}

impl FusionParams {
    /// Parses the `[standalone] search_fusion` JSON, falling back to defaults.
    pub fn from_json_or_default(json: Option<&str>) -> Self {
        match json {
            None => Self::default(),
            Some(j) => serde_json::from_str(j).unwrap_or_else(|err| {
                tracing::warn!("Invalid search_fusion JSON, using defaults: {err}");
                Self::default()
            }),
        }
    }
}

type Key = (Source, CandidateId);

fn reciprocal_rank_sums(ranked: Vec<(f64, Vec<Key>)>, flattening: f64) -> Vec<(Key, f64)> {
    let mut fused: IndexMap<Key, f64> = IndexMap::new();
    for (weight, keys) in ranked {
        for (i, key) in keys.into_iter().enumerate() {
            let rank = (i + 1) as f64;
            *fused.entry(key).or_insert(0.0) += weight / (flattening + rank);
        }
    }
    let mut ordered: Vec<(Key, f64)> = fused.into_iter().collect();
    // Stable, so ties keep the lists' own order.
    ordered.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    ordered
}

/// Orders the local and online hits into one list. `names` are
/// (id, score, tier) best first; `vectors` (id, cosine) most similar first;
/// `online_names` ids in server order; `online_vectors` (id, cosine).
pub fn fuse(
    names: &[(i64, f64, String)],
    vectors: &[(i64, f64)],
    online_names: &[String],
    online_vectors: &[(String, f64)],
    params: &FusionParams,
) -> Vec<Candidate> {
    let pinned: Vec<&(i64, f64, String)> = names.iter().filter(|h| h.1 >= params.pinned_name_score).collect();
    let rest: Vec<&(i64, f64, String)> = names.iter().filter(|h| h.1 < params.pinned_name_score).collect();
    let by_name: HashMap<i64, (f64, &str)> = names.iter().map(|(id, s, t)| (*id, (*s, t.as_str()))).collect();
    let by_vector: HashMap<i64, f64> = vectors.iter().copied().collect();
    let online_name_ids: HashSet<&str> = online_names.iter().map(String::as_str).collect();
    let by_online_vector: HashMap<&str, f64> = online_vectors.iter().map(|(id, c)| (id.as_str(), *c)).collect();

    let local = |asset_id: i64, fused: f64| -> Candidate {
        if let Some((score, tier)) = by_name.get(&asset_id) {
            let mut tier = tier.to_string();
            if by_vector.contains_key(&asset_id) {
                tier += "+semantic";
            }
            return Candidate { source: Source::Local, id: CandidateId::Local(asset_id), score: *score, tier, fused };
        }
        let cosine = by_vector[&asset_id];
        Candidate { source: Source::Local, id: CandidateId::Local(asset_id), score: cosine, tier: "semantic".into(), fused }
    };
    let online = |asset_id: &str, fused: f64| -> Candidate {
        let id = CandidateId::Online(asset_id.to_string());
        let Some(cosine) = by_online_vector.get(asset_id) else {
            return Candidate { source: Source::Online, id, score: 0.0, tier: "online name".into(), fused };
        };
        let tier = if online_name_ids.contains(asset_id) { "online name+semantic" } else { "online semantic" };
        Candidate { source: Source::Online, id, score: *cosine, tier: tier.into(), fused }
    };

    let mut candidates = Vec::new();
    let leading_online = &online_names[..pinned.len().min(online_names.len())];
    for (i, name_hit) in pinned.iter().enumerate() {
        candidates.push(local(name_hit.0, 0.0));
        if let Some(online_id) = leading_online.get(i) {
            candidates.push(online(online_id, 0.0));
        }
    }
    let pinned_keys: HashSet<Key> = candidates.iter().map(|c| (c.source, c.id.clone())).collect();

    let ranked = vec![
        (params.name_weight, rest.iter().map(|h| (Source::Local, CandidateId::Local(h.0))).collect()),
        (params.vector_weight, vectors.iter().map(|h| (Source::Local, CandidateId::Local(h.0))).collect()),
        (
            params.online_name_weight,
            online_names[leading_online.len()..].iter().map(|id| (Source::Online, CandidateId::Online(id.clone()))).collect(),
        ),
        (
            params.online_vector_weight,
            online_vectors.iter().map(|h| (Source::Online, CandidateId::Online(h.0.clone()))).collect(),
        ),
    ];
    for (key, fused) in reciprocal_rank_sums(ranked, params.rank_flattening) {
        if pinned_keys.contains(&key) {
            continue;
        }
        match key.1 {
            CandidateId::Local(id) => candidates.push(local(id, fused)),
            CandidateId::Online(id) => candidates.push(online(&id, fused)),
        }
    }
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(id: i64, score: f64, tier: &str) -> (i64, f64, String) {
        (id, score, tier.to_string())
    }
    fn s(v: &str) -> String {
        v.to_string()
    }
    fn keys(c: &[Candidate]) -> Vec<String> {
        c.iter()
            .map(|c| match &c.id {
                CandidateId::Local(i) => format!("L{i}"),
                CandidateId::Online(o) => format!("O{o}"),
            })
            .collect()
    }

    #[test]
    fn pinned_names_interleave_with_online_head() {
        let names = vec![n(1, 1.0, "exact"), n(2, 0.9, "prefix"), n(3, 0.5, "like")];
        let online = vec![s("a"), s("b"), s("c")];
        let out = fuse(&names, &[], &online, &[], &FusionParams::default());
        // Pinned: L1 Oa L2 Ob; then L3 and Oc tie at 1/61 and keep list order.
        assert_eq!(keys(&out), ["L1", "Oa", "L2", "Ob", "L3", "Oc"]);
        assert_eq!(out[0].fused, 0.0);
        assert!((out[4].fused - 1.0 / 61.0).abs() < 1e-12);
        assert_eq!(out[1].tier, "online name");
    }

    #[test]
    fn rrf_ordering_with_ties() {
        // No pinned hits. L5 is in both local lists, so it leads.
        let names = vec![n(4, 0.6, "typo"), n(5, 0.4, "like")];
        let vectors = vec![(5, 0.9), (6, 0.8)];
        let out = fuse(&names, &vectors, &[], &[], &FusionParams::default());
        assert_eq!(keys(&out), ["L5", "L4", "L6"]);
        assert!((out[0].fused - (1.0 / 62.0 + 1.0 / 61.0)).abs() < 1e-12);
        // L4 (1/61 name rank 1) ties with nothing; L6 (1/62) follows.
        assert_eq!(out[0].tier, "like+semantic");
        assert_eq!(out[2].tier, "semantic");
        assert_eq!(out[2].score, 0.8);
        // Exact tie: name rank 1 and vector rank 1 for different ids.
        let out = fuse(&[n(7, 0.5, "token")], &[(8, 0.3)], &[], &[], &FusionParams::default());
        assert_eq!(keys(&out), ["L7", "L8"]);
    }

    #[test]
    fn tier_strings() {
        let names = vec![n(1, 0.5, "token")];
        let vectors = vec![(1, 0.7), (2, 0.6)];
        let online = vec![s("x"), s("y")];
        let online_vec = vec![(s("y"), 0.55), (s("z"), 0.5)];
        let out = fuse(&names, &vectors, &online, &online_vec, &FusionParams::default());
        let tier = |k: &str| out.iter().find(|c| keys(std::slice::from_ref(c))[0] == k).unwrap().tier.clone();
        assert_eq!(tier("L1"), "token+semantic");
        assert_eq!(tier("L2"), "semantic");
        assert_eq!(tier("Ox"), "online name");
        assert_eq!(tier("Oy"), "online name+semantic");
        assert_eq!(tier("Oz"), "online semantic");
        assert_eq!(out.len(), 5);
    }

    #[test]
    fn params_json() {
        let p = FusionParams::from_json_or_default(Some(r#"{"nameWeight":2,"pinnedNameScore":0.95}"#));
        assert_eq!(p.name_weight, 2.0);
        assert_eq!(p.rank_flattening, 60.0);
        assert_eq!(FusionParams::from_json_or_default(Some("nope")), FusionParams::default());
        assert!(serde_json::to_string(&FusionParams::default()).unwrap().contains("onlineVectorWeight"));
    }
}
