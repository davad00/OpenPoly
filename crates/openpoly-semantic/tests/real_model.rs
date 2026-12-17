//! End-to-end check against the real SigLIP 2 model. Ignored by default:
//! set OPENPOLY_SEMANTIC_MODEL_DIR to a folder with vision_model.onnx,
//! text_model.onnx, tokenizer.model and onnxruntime.dll, then run
//! `cargo test -p openpoly-semantic --test real_model -- --ignored --nocapture`.
use std::time::{Duration, Instant};

use image::{Rgb, RgbImage};
use openpoly_search::{SemanticProvider, SemanticStatus};
use openpoly_semantic::OnnxSemantic;

fn samples() -> Vec<(&'static str, RgbImage)> {
    let solid = |c: [u8; 3]| RgbImage::from_pixel(256, 256, Rgb(c));
    let checker = RgbImage::from_fn(256, 256, |x, y| if (x / 32 + y / 32) % 2 == 0 { Rgb([0, 0, 0]) } else { Rgb([255, 255, 255]) });
    let stripes = RgbImage::from_fn(256, 256, |x, _| if (x / 16) % 2 == 0 { Rgb([20, 20, 20]) } else { Rgb([240, 240, 240]) });
    let sky = RgbImage::from_fn(256, 256, |_, y| Rgb([(90 + y / 3) as u8, (150 + y / 4) as u8, 255]));
    vec![
        ("red", solid([220, 20, 20])),
        ("green", solid([20, 180, 30])),
        ("blue", solid([20, 40, 220])),
        ("checker", checker),
        ("stripes", stripes),
        ("sky", sky),
    ]
}

#[test]
#[ignore = "needs OPENPOLY_SEMANTIC_MODEL_DIR with the real SigLIP 2 model"]
fn real_model_ranks_text_queries() {
    assert!(std::env::var_os(openpoly_semantic::MODEL_DIR_ENV).is_some(), "set {}", openpoly_semantic::MODEL_DIR_ENV);
    let data = tempfile::tempdir().unwrap();
    let mut items = Vec::new();
    for (i, (name, img)) in samples().into_iter().enumerate() {
        let p = data.path().join(format!("{name}.png"));
        img.save(&p).unwrap();
        items.push((i as i64, p.to_string_lossy().into_owned()));
    }
    let names: Vec<&str> = samples().iter().map(|s| s.0).collect();

    let t0 = Instant::now();
    let s = OnnxSemantic::new(data.path());
    while s.status() == SemanticStatus::Loading {
        assert!(t0.elapsed() < Duration::from_secs(300), "model load timed out");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(s.status(), SemanticStatus::Ready, "{:?}", s.detail());
    println!("model loaded in {:?}", t0.elapsed());

    let t1 = Instant::now();
    s.sync(items.clone());
    let probe = s.text_vector("a photo").unwrap();
    assert_eq!(probe.len(), 768);
    while s.search(&probe, 100).len() < items.len() {
        assert!(t1.elapsed() < Duration::from_secs(300), "embedding timed out");
        std::thread::sleep(Duration::from_millis(100));
    }
    println!("embedded {} images in {:?}", items.len(), t1.elapsed());

    let queries = [
        ("a solid red image", "red"),
        ("green", "green"),
        ("a blue square", "blue"),
        ("a black and white checkerboard pattern", "checker"),
        ("vertical stripes", "stripes"),
        ("a clear blue sky", "sky"),
    ];
    let mut correct = 0;
    for (q, want) in queries {
        let t = Instant::now();
        let v = s.text_vector(q).unwrap();
        let hits = s.search(&v, 3);
        let top: Vec<String> = hits.iter().map(|(id, sc)| format!("{} {sc:.3}", names[*id as usize])).collect();
        let ok = names[hits[0].0 as usize] == want;
        correct += usize::from(ok);
        println!("{q:?} ({:?}) -> {top:?} {}", t.elapsed(), if ok { "OK" } else { "MISS" });
    }
    // Image-to-image: a re-encoded red thumbnail must find itself first.
    let mut png = Vec::new();
    samples()[0].1.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    let iv = s.image_vector(&png).unwrap();
    let hit = s.search(&iv, 1)[0];
    println!("image query red.png -> {} {:.3}", names[hit.0 as usize], hit.1);
    assert_eq!(hit.0, 0);
    assert!(correct >= 4, "only {correct}/6 text queries ranked the expected image first");
}
