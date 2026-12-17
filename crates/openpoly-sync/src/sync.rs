//! Three-way folder sync. The remote side keeps `<prefix>/.openpoly-sync/manifest.json`
//! (path -> blake3 hash and size); file bodies live at `<prefix>/<path>`. The
//! local side keeps the manifest of the last successful sync as the merge base.
//! Conflicts (both sides changed) keep both: the remote copy is saved next to
//! the local file as `name (conflict <date>).ext` and the local copy wins on
//! the remote.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Backend, Result};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Manifest {
    pub files: BTreeMap<String, FileEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileEntry {
    pub hash: String,
    pub size: u64,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct SyncReport {
    pub uploaded: Vec<String>,
    pub downloaded: Vec<String>,
    pub deleted_remote: Vec<String>,
    pub deleted_local: Vec<String>,
    pub conflicts: Vec<String>,
}

impl SyncReport {
    pub fn summary(&self) -> String {
        format!(
            "{} up, {} down, {} deleted remotely, {} deleted locally, {} conflicts",
            self.uploaded.len(),
            self.downloaded.len(),
            self.deleted_remote.len(),
            self.deleted_local.len(),
            self.conflicts.len()
        )
    }
}

const META_DIR: &str = ".openpoly-sync";

pub struct SyncEngine<'a> {
    pub backend: &'a dyn Backend,
    pub local: PathBuf,
    pub prefix: String,
    /// Where the merge base is stored (outside the synced folder).
    pub state_file: PathBuf,
}

fn join(prefix: &str, rel: &str) -> String {
    if prefix.is_empty() { rel.to_string() } else { format!("{}/{rel}", prefix.trim_matches('/')) }
}

pub fn scan_local(root: &Path) -> Result<Manifest> {
    let mut m = Manifest::default();
    for e in walkdir::WalkDir::new(root).into_iter().filter_entry(|e| e.file_name() != META_DIR) {
        let e = e.map_err(|e| std::io::Error::other(e.to_string()))?;
        if !e.file_type().is_file() {
            continue;
        }
        let rel = e.path().strip_prefix(root).unwrap();
        let rel = rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
        let data = std::fs::read(e.path())?;
        m.files.insert(rel, FileEntry { hash: blake3::hash(&data).to_hex().to_string(), size: data.len() as u64 });
    }
    Ok(m)
}

fn conflict_name(rel: &str) -> String {
    let stamp = chrono::Local::now().format("%Y-%m-%d %H%M%S");
    match rel.rsplit_once('.') {
        Some((stem, ext)) if !stem.ends_with('/') && !stem.is_empty() => format!("{stem} (conflict {stamp}).{ext}"),
        _ => format!("{rel} (conflict {stamp})"),
    }
}

impl SyncEngine<'_> {
    fn manifest_key(&self) -> String {
        join(&self.prefix, &format!("{META_DIR}/manifest.json"))
    }

    pub fn remote_manifest(&self) -> Result<Manifest> {
        Ok(match self.backend.get(&self.manifest_key())? {
            Some(d) => serde_json::from_slice(&d)?,
            None => Manifest::default(),
        })
    }

    fn local_path(&self, rel: &str) -> PathBuf {
        rel.split('/').fold(self.local.clone(), |p, s| p.join(s))
    }

    fn download(&self, rel: &str, to_rel: &str) -> Result<Option<FileEntry>> {
        let Some(data) = self.backend.get(&join(&self.prefix, rel))? else { return Ok(None) };
        let p = self.local_path(to_rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&p, &data)?;
        Ok(Some(FileEntry { hash: blake3::hash(&data).to_hex().to_string(), size: data.len() as u64 }))
    }

    pub fn run(&self) -> Result<SyncReport> {
        std::fs::create_dir_all(&self.local)?;
        let base: Manifest =
            std::fs::read(&self.state_file).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default();
        let local = scan_local(&self.local)?;
        let mut remote = self.remote_manifest()?;
        let mut rep = SyncReport::default();
        let mut merged = Manifest::default();

        let paths: BTreeSet<String> =
            base.files.keys().chain(local.files.keys()).chain(remote.files.keys()).cloned().collect();
        for rel in paths {
            let (b, l, r) = (base.files.get(&rel), local.files.get(&rel), remote.files.get(&rel));
            let l_changed = l != b;
            let r_changed = r != b;
            match (l, r) {
                _ if l == r => {
                    if let Some(e) = l {
                        merged.files.insert(rel.clone(), e.clone());
                    }
                }
                (Some(le), _) if l_changed && !r_changed => {
                    let data = std::fs::read(self.local_path(&rel))?;
                    self.backend.put(&join(&self.prefix, &rel), &data)?;
                    merged.files.insert(rel.clone(), le.clone());
                    rep.uploaded.push(rel);
                }
                (None, Some(_)) if l_changed && !r_changed => {
                    self.backend.delete(&join(&self.prefix, &rel))?;
                    rep.deleted_remote.push(rel);
                }
                (_, Some(_)) if r_changed && !l_changed => {
                    if let Some(e) = self.download(&rel, &rel)? {
                        merged.files.insert(rel.clone(), e);
                    }
                    rep.downloaded.push(rel);
                }
                (Some(_), None) if r_changed && !l_changed => {
                    std::fs::remove_file(self.local_path(&rel))?;
                    rep.deleted_local.push(rel);
                }
                // Both changed and differ.
                (Some(le), r) => {
                    if r.is_some() {
                        let side = conflict_name(&rel);
                        if let Some(e) = self.download(&rel, &side)? {
                            let data = std::fs::read(self.local_path(&side))?;
                            self.backend.put(&join(&self.prefix, &side), &data)?;
                            merged.files.insert(side, e);
                        }
                    }
                    let data = std::fs::read(self.local_path(&rel))?;
                    self.backend.put(&join(&self.prefix, &rel), &data)?;
                    merged.files.insert(rel.clone(), le.clone());
                    rep.conflicts.push(rel);
                }
                (None, Some(_)) => {
                    // Deleted locally but changed remotely: keep the remote change.
                    if let Some(e) = self.download(&rel, &rel)? {
                        merged.files.insert(rel.clone(), e);
                    }
                    rep.downloaded.push(rel);
                }
                (None, None) => {}
            }
        }
        remote.files = merged.files.clone();
        self.backend.put(&self.manifest_key(), &serde_json::to_vec_pretty(&remote)?)?;
        if let Some(p) = self.state_file.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::write(&self.state_file, serde_json::to_vec(&merged)?)?;
        Ok(rep)
    }
}
