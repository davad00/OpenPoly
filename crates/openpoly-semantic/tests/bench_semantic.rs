//! Semantic search benchmark on a real image folder. Ignored by default:
//! set OPENPOLY_SEMANTIC_MODEL_DIR, OPENPOLY_BENCH_IMAGES (folder of
//! .jpg/.png, scanned recursively) and optionally OPENPOLY_SEMANTIC_DEVICE
//! (cpu/directml/auto), OPENPOLY_BENCH_LIMIT, then run
//! `cargo test -p openpoly-semantic --release --test bench_semantic -- --ignored --nocapture`.
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use openpoly_search::{SemanticProvider, SemanticStatus};
use openpoly_semantic::OnnxSemantic;

fn collect(dir: &Path, out: &mut Vec<PathBuf>, limit: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        if out.len() >= limit {
            return;
        }
        let p = e.path();
        if p.is_dir() {
            collect(&p, out, limit);
        } else if p.extension().and_then(|x| x.to_str()).is_some_and(|x| matches!(x.to_ascii_lowercase().as_str(), "jpg" | "jpeg" | "png")) {
            out.push(p);
        }
    }
}

#[test]
#[ignore = "needs the real model and OPENPOLY_BENCH_IMAGES"]
fn bench_semantic() {
    let src = PathBuf::from(std::env::var("OPENPOLY_BENCH_IMAGES").expect("set OPENPOLY_BENCH_IMAGES"));
    let limit = std::env::var("OPENPOLY_BENCH_LIMIT").ok().and_then(|v| v.parse().ok()).unwrap_or(usize::MAX);
    let mut files = Vec::new();
    collect(&src, &mut files, limit);
    let items: Vec<(i64, String)> = files.iter().enumerate().map(|(i, p)| (i as i64, p.to_string_lossy().into_owned())).collect();
    let data = tempfile::tempdir().unwrap();

    let t0 = Instant::now();
    let s = OnnxSemantic::new(data.path());
    while s.status() == SemanticStatus::Loading {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(s.status(), SemanticStatus::Ready, "{:?}", s.detail());
    let load = t0.elapsed();

    let t1 = Instant::now();
    s.sync(items.clone());
    let probe = s.text_vector("a photo").unwrap();
    let mut last = (0, Instant::now());
    loop {
        let n = s.search(&probe, usize::MAX).len();
        if n != last.0 {
            last = (n, Instant::now());
        }
        // Done when everything decodable is embedded (stalls 180 s on undecodable files).
        if n == items.len() || last.1.elapsed() > Duration::from_secs(180) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let embedded = last.0;
    let index = last.1 - t1;

    let queries = ["wood", "a brick wall", "metal surface", "grass", "a person", "text on paper", "sky", "a car"];
    let mut q_times = Vec::new();
    for q in queries {
        let t = Instant::now();
        let v = s.text_vector(q).unwrap();
        let _ = s.search(&v, 50);
        q_times.push(t.elapsed());
    }
    q_times.sort();
    let it = Instant::now();
    let png = std::fs::read(&files[0]).unwrap();
    let _ = s.image_vector(&png).unwrap();
    let img_q = it.elapsed();
    println!(
        "BENCH device={:?} images={} embedded={} load={:.2}s index={:.2}s per_image={:.1}ms query_median={:.0}ms query_max={:.0}ms image_query={:.0}ms",
        s.device(),
        items.len(),
        embedded,
        load.as_secs_f64(),
        index.as_secs_f64(),
        index.as_secs_f64() * 1000.0 / embedded.max(1) as f64,
        q_times[q_times.len() / 2].as_secs_f64() * 1000.0,
        q_times.last().unwrap().as_secs_f64() * 1000.0,
        img_q.as_secs_f64() * 1000.0
    );
    assert!(embedded > 0);
}
