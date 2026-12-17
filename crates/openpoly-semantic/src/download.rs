//! In-app model download (Settings → Semantic search → Download model).
//! The SigLIP 2 ONNX files come from Hugging Face
//! (`onnx-community/siglip2-base-patch16-384-ONNX`); ONNX Runtime with the
//! DirectML execution provider and `DirectML.dll` come from their official
//! NuGet packages. Nothing is bundled with OpenPoly.
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub const HF_REPO: &str = "onnx-community/siglip2-base-patch16-384-ONNX";
/// Overrides `https://huggingface.co` (tests, mirrors).
pub const HF_BASE_ENV: &str = "OPENPOLY_HF_BASE";
/// Overrides `https://api.nuget.org/v3-flatcontainer` (tests, mirrors).
pub const NUGET_BASE_ENV: &str = "OPENPOLY_NUGET_BASE";
/// ONNX Runtime 1.22 matches the `ort 2.0.0-rc.10` API.
pub const ORT_PACKAGE: (&str, &str) = ("microsoft.ml.onnxruntime.directml", "1.22.1");
pub const DIRECTML_PACKAGE: (&str, &str) = ("microsoft.ai.directml", "1.15.4");

/// One file to fetch: the URL, the file name in the model folder, and for
/// NuGet packages the entry to extract from the `.nupkg` zip.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub url: String,
    pub file: &'static str,
    pub zip_entry: Option<&'static str>,
}

fn base(env: &str, default: &str) -> String {
    std::env::var(env).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| default.to_string()).trim_end_matches('/').to_string()
}

/// Everything the semantic provider needs, in download order (small first).
pub fn plan() -> Vec<Item> {
    let hf = base(HF_BASE_ENV, "https://huggingface.co");
    let nuget = base(NUGET_BASE_ENV, "https://api.nuget.org/v3-flatcontainer");
    let hf_file = |path: &str| format!("{hf}/{HF_REPO}/resolve/main/{path}");
    let pkg = |(id, v): (&str, &str)| format!("{nuget}/{id}/{v}/{id}.{v}.nupkg");
    let mut items = vec![Item { url: hf_file("tokenizer.model"), file: "tokenizer.model", zip_entry: None }];
    if cfg!(windows) {
        items.push(Item { url: pkg(ORT_PACKAGE), file: "onnxruntime.dll", zip_entry: Some("runtimes/win-x64/native/onnxruntime.dll") });
        items.push(Item {
            url: pkg(ORT_PACKAGE),
            file: "onnxruntime_providers_shared.dll",
            zip_entry: Some("runtimes/win-x64/native/onnxruntime_providers_shared.dll"),
        });
        items.push(Item { url: pkg(DIRECTML_PACKAGE), file: "DirectML.dll", zip_entry: Some("bin/x64-win/DirectML.dll") });
    }
    items.push(Item { url: hf_file("onnx/vision_model.onnx"), file: "vision_model.onnx", zip_entry: None });
    items.push(Item { url: hf_file("onnx/text_model.onnx"), file: "text_model.onnx", zip_entry: None });
    items
}

/// Progress callback: (file name, bytes done, bytes total or 0).
pub type Progress<'a> = &'a (dyn Fn(&str, u64, u64) + Sync);

/// Downloads every missing file of [`plan`] into `dir`. Each file is written
/// to `<name>.part` and renamed when complete, so a cancelled or failed run
/// never leaves a truncated model behind. Files already present are kept.
pub fn download_model(dir: &Path, progress: Progress, cancel: &AtomicBool) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let client = reqwest::blocking::Client::builder()
        .user_agent(concat!("OpenPoly/", env!("CARGO_PKG_VERSION")))
        .timeout(None)
        .build()
        .map_err(|e| e.to_string())?;
    // A NuGet package is fetched once even when several files come from it.
    let mut packages: Vec<(String, PathBuf)> = Vec::new();
    let items = plan();
    for item in &items {
        let dest = dir.join(item.file);
        if dest.is_file() {
            continue;
        }
        let part = dir.join(format!("{}.part", item.file));
        match item.zip_entry {
            None => fetch(&client, &item.url, &part, item.file, progress, cancel)?,
            Some(entry) => {
                let pkg = match packages.iter().find(|(u, _)| *u == item.url) {
                    Some((_, p)) => p.clone(),
                    None => {
                        let p = dir.join(format!("{}.nupkg.part", packages.len()));
                        fetch(&client, &item.url, &p, item.file, progress, cancel)?;
                        packages.push((item.url.clone(), p.clone()));
                        p
                    }
                };
                extract(&pkg, entry, &part)?;
            }
        }
        std::fs::rename(&part, &dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    }
    for (_, p) in packages {
        let _ = std::fs::remove_file(p);
    }
    Ok(())
}

fn fetch(client: &reqwest::blocking::Client, url: &str, to: &Path, label: &str, progress: Progress, cancel: &AtomicBool) -> Result<(), String> {
    let mut resp = client.get(url).send().and_then(|r| r.error_for_status()).map_err(|e| format!("{url}: {e}"))?;
    let total = resp.content_length().unwrap_or(0);
    let mut out = std::io::BufWriter::new(std::fs::File::create(to).map_err(|e| format!("{}: {e}", to.display()))?);
    let mut buf = vec![0u8; 1 << 16];
    let mut done = 0u64;
    progress(label, 0, total);
    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(out);
            let _ = std::fs::remove_file(to);
            return Err("download cancelled".into());
        }
        let n = resp.read(&mut buf).map_err(|e| format!("{url}: {e}"))?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).map_err(|e| format!("{}: {e}", to.display()))?;
        done += n as u64;
        progress(label, done, total);
    }
    out.flush().map_err(|e| e.to_string())?;
    if total > 0 && done != total {
        return Err(format!("{url}: got {done} of {total} bytes"));
    }
    Ok(())
}

fn extract(pkg: &Path, entry: &str, to: &Path) -> Result<(), String> {
    let f = std::fs::File::open(pkg).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(f).map_err(|e| format!("{}: {e}", pkg.display()))?;
    let mut src = zip.by_name(entry).map_err(|e| format!("{entry}: {e}"))?;
    let mut out = std::fs::File::create(to).map_err(|e| format!("{}: {e}", to.display()))?;
    std::io::copy(&mut src, &mut out).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;
    use std::net::TcpListener;

    fn nupkg(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, data) in entries {
            w.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    /// Serves `GET <path>` from a fixed table, counting requests.
    fn serve(files: Vec<(String, Vec<u8>)>) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = format!("http://{}", l.local_addr().unwrap());
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let h = hits.clone();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let mut r = std::io::BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                let path = line.split(' ').nth(1).unwrap_or("").to_string();
                loop {
                    let mut l = String::new();
                    if r.read_line(&mut l).unwrap_or(0) == 0 || l == "\r\n" {
                        break;
                    }
                }
                h.fetch_add(1, Ordering::SeqCst);
                let mut s = s;
                match files.iter().find(|(p, _)| *p == path) {
                    Some((_, body)) => {
                        let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                        let _ = s.write_all(body);
                    }
                    None => {
                        let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    }
                }
            }
        });
        (addr, hits)
    }

    #[test]
    fn downloads_extracts_and_skips_existing() {
        let (o, d) = (ORT_PACKAGE, DIRECTML_PACKAGE);
        let hf = format!("/{HF_REPO}/resolve/main");
        let files = vec![
            (format!("{hf}/tokenizer.model"), b"tok".to_vec()),
            (format!("{hf}/onnx/vision_model.onnx"), b"vision".to_vec()),
            (format!("{hf}/onnx/text_model.onnx"), b"text".to_vec()),
            (
                format!("/nuget/{}/{}/{}.{}.nupkg", o.0, o.1, o.0, o.1),
                nupkg(&[("runtimes/win-x64/native/onnxruntime.dll", b"ort"), ("runtimes/win-x64/native/onnxruntime_providers_shared.dll", b"shared")]),
            ),
            (format!("/nuget/{}/{}/{}.{}.nupkg", d.0, d.1, d.0, d.1), nupkg(&[("bin/x64-win/DirectML.dll", b"dml")])),
        ];
        let (addr, hits) = serve(files);
        // SAFETY: only this test reads these variables.
        unsafe {
            std::env::set_var(HF_BASE_ENV, &addr);
            std::env::set_var(NUGET_BASE_ENV, format!("{addr}/nuget"));
        }
        let dir = tempfile::tempdir().unwrap();
        let seen = std::sync::Mutex::new(Vec::new());
        let progress = |f: &str, done: u64, total: u64| seen.lock().unwrap().push((f.to_string(), done, total));
        download_model(dir.path(), &progress, &AtomicBool::new(false)).unwrap();
        let read = |n: &str| std::fs::read(dir.path().join(n)).unwrap();
        assert_eq!(read("tokenizer.model"), b"tok");
        assert_eq!(read("text_model.onnx"), b"text");
        assert_eq!(read("vision_model.onnx"), b"vision");
        if cfg!(windows) {
            assert_eq!(read("onnxruntime.dll"), b"ort");
            assert_eq!(read("onnxruntime_providers_shared.dll"), b"shared");
            assert_eq!(read("DirectML.dll"), b"dml");
        }
        let leftovers: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".part")).collect();
        assert!(leftovers.is_empty());
        assert!(seen.lock().unwrap().iter().any(|(f, d, t)| f == "text_model.onnx" && d == t && *t == 4));
        let before = hits.load(Ordering::SeqCst);
        assert_eq!(before, if cfg!(windows) { 5 } else { 3 });
        download_model(dir.path(), &progress, &AtomicBool::new(false)).unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), before, "complete folder is not downloaded again");
        // Cancelling leaves no partial file.
        std::fs::remove_file(dir.path().join("tokenizer.model")).unwrap();
        assert!(download_model(dir.path(), &progress, &AtomicBool::new(true)).is_err());
        assert!(!dir.path().join("tokenizer.model").exists() && !dir.path().join("tokenizer.model.part").exists());
    }
}
