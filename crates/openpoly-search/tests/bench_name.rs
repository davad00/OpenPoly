//! Name-search latency on a synthetic 50k-asset library.
//! Run: `build.cmd test -p openpoly-search --release --test bench_name -- --ignored --nocapture`
use openpoly_search::NameIndex;
use std::time::Instant;

const WORDS: &[&str] = &[
    "wood", "planks", "brick", "concrete", "marble", "rock", "ground", "grass", "metal", "rust", "fabric", "leather",
    "tiles", "plaster", "asphalt", "sand", "snow", "bark", "moss", "paint", "gravel", "terrazzo", "ceramic", "carpet",
    "chair", "table", "lamp", "sofa", "studio", "sunset", "forest", "city", "street", "old", "worn", "dirty", "painted",
];

fn code(i: usize) -> String {
    let mut x = (i as u64).wrapping_mul(0x2545f4914f6cdd1d) >> 40;
    (0..6).map(|_| { let c = (b'a' + (x % 26) as u8) as char; x /= 26; c }).collect()
}

fn library(n: usize) -> Vec<(i64, String, String)> {
    let mut seed = 0x9e3779b97f4a7c15u64;
    let mut next = |m: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % m as u64) as usize
    };
    (0..n)
        .map(|i| {
            // A unique code per asset keeps the vocabulary at ~50k tokens.
            let name = format!("{}{}_{}_{}_{:03}_4K", WORDS[next(WORDS.len())], WORDS[next(WORDS.len())], WORDS[next(WORDS.len())], code(i), i % 997);
            let dir = format!("H:/Library/{}/{}", WORDS[next(WORDS.len())], WORDS[next(WORDS.len())]);
            (i as i64, name, dir)
        })
        .collect()
}

#[test]
#[ignore]
fn name_search_50k() {
    let rows = library(50_000);
    let t = Instant::now();
    let idx = NameIndex::with_folders(rows.iter().map(|(i, n, d)| (*i, n.as_str(), d.as_str())));
    println!("build 50k: {:.1} ms", t.elapsed().as_secs_f64() * 1e3);
    // The app always passes a scope (the visible libraries).
    let scope: std::collections::HashSet<i64> = (0..50_000).collect();
    let mut worst = 0f64;
    for q in ["wood", "wood planks", "concrte", "terrazzo floor", "rock 4k", "xyzzy", "m", "painted brick wall"] {
        let runs = 20;
        let t = Instant::now();
        let mut n = 0;
        for _ in 0..runs {
            n = idx.name_scores(q, Some(&scope), 500).len();
        }
        let ms = t.elapsed().as_secs_f64() * 1e3 / runs as f64;
        worst = worst.max(ms);
        let t = Instant::now();
        for _ in 0..runs {
            idx.name_scores(q, None, 500);
        }
        let unscoped = t.elapsed().as_secs_f64() * 1e3 / runs as f64;
        println!("{q:>20}: {ms:7.2} ms  ({n} hits), without scope {unscoped:7.2} ms");
    }
    println!("worst: {worst:.2} ms");
    assert!(worst < 50.0, "name search too slow: {worst:.2} ms");
}
