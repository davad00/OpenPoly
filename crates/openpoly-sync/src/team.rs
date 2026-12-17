//! Team sharing on top of any [`Backend`].
//!
//! Layout under the team prefix:
//! - `team.json`: name, members (id, name, role), collection ids;
//! - `collections/<id>.json`: name, owner, assets (each a list of files);
//! - `blobs/<blake3>`: content-addressed file bodies, shared by collections.
//!
//! Roles: `owner` manages members, `editor` shares assets, `viewer` only
//! downloads. Roles are advisory on folder/WebDAV/S3 backends: anyone with
//! write access to the storage can change the files, so access control must
//! also be set on the storage itself.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Backend, Result, SyncError};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Owner,
    Editor,
    Viewer,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Member {
    pub id: String,
    pub name: String,
    pub role: Role,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Team {
    pub name: String,
    pub members: Vec<Member>,
    pub collections: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SharedFile {
    pub rel: String,
    pub hash: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SharedAsset {
    pub name: String,
    pub shared_by: String,
    pub shared_at: String,
    pub files: Vec<SharedFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Collection {
    pub id: String,
    pub name: String,
    pub owner: String,
    pub assets: Vec<SharedAsset>,
}

pub struct TeamSpace<'a> {
    pub backend: &'a dyn Backend,
    pub prefix: String,
}

impl<'a> TeamSpace<'a> {
    pub fn new(backend: &'a dyn Backend, prefix: &str) -> Self {
        Self { backend, prefix: prefix.trim_matches('/').to_string() }
    }
    fn key(&self, k: &str) -> String {
        if self.prefix.is_empty() { k.to_string() } else { format!("{}/{k}", self.prefix) }
    }
    fn read<T: for<'de> Deserialize<'de>>(&self, k: &str) -> Result<Option<T>> {
        Ok(match self.backend.get(&self.key(k))? {
            Some(d) => Some(serde_json::from_slice(&d)?),
            None => None,
        })
    }
    fn write<T: Serialize>(&self, k: &str, v: &T) -> Result<()> {
        self.backend.put(&self.key(k), &serde_json::to_vec_pretty(v)?)
    }

    pub fn team(&self) -> Result<Option<Team>> {
        self.read("team.json")
    }

    fn require(&self, member: &str, allowed: &[Role]) -> Result<Team> {
        let t = self.team()?.ok_or_else(|| SyncError::NotFound("team.json".into()))?;
        match t.members.iter().find(|m| m.id == member) {
            Some(m) if allowed.contains(&m.role) => Ok(t),
            _ => Err(SyncError::Denied(format!("{member} may not do this"))),
        }
    }

    /// Creates the team with `owner` as its first member.
    pub fn create(&self, name: &str, owner_id: &str, owner_name: &str) -> Result<Team> {
        if self.team()?.is_some() {
            return Err(SyncError::Denied("a team already exists at this location".into()));
        }
        let t = Team {
            name: name.into(),
            members: vec![Member { id: owner_id.into(), name: owner_name.into(), role: Role::Owner }],
            collections: vec![],
        };
        self.write("team.json", &t)?;
        Ok(t)
    }

    pub fn set_member(&self, by: &str, member: Member) -> Result<Team> {
        let mut t = self.require(by, &[Role::Owner])?;
        t.members.retain(|m| m.id != member.id);
        t.members.push(member);
        self.write("team.json", &t)?;
        Ok(t)
    }

    pub fn remove_member(&self, by: &str, id: &str) -> Result<Team> {
        let mut t = self.require(by, &[Role::Owner])?;
        if t.members.iter().filter(|m| m.role == Role::Owner && m.id != id).count() == 0 {
            return Err(SyncError::Denied("the team needs at least one owner".into()));
        }
        t.members.retain(|m| m.id != id);
        self.write("team.json", &t)?;
        Ok(t)
    }

    pub fn create_collection(&self, by: &str, name: &str) -> Result<Collection> {
        let mut t = self.require(by, &[Role::Owner, Role::Editor])?;
        let c = Collection { id: uuid::Uuid::new_v4().simple().to_string(), name: name.into(), owner: by.into(), assets: vec![] };
        self.write(&format!("collections/{}.json", c.id), &c)?;
        t.collections.push(c.id.clone());
        self.write("team.json", &t)?;
        Ok(c)
    }

    pub fn collections(&self) -> Result<Vec<Collection>> {
        let Some(t) = self.team()? else { return Ok(vec![]) };
        let mut out = vec![];
        for id in &t.collections {
            if let Some(c) = self.read(&format!("collections/{id}.json"))? {
                out.push(c);
            }
        }
        Ok(out)
    }

    fn collection(&self, id: &str) -> Result<Collection> {
        self.read(&format!("collections/{id}.json"))?.ok_or_else(|| SyncError::NotFound(id.into()))
    }

    /// Shares an asset: a single file, or a folder (all files under it).
    pub fn share(&self, by: &str, collection: &str, path: &Path) -> Result<SharedAsset> {
        self.require(by, &[Role::Owner, Role::Editor])?;
        let mut c = self.collection(collection)?;
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let mut files = vec![];
        // Paths are stored relative to the parent so the asset keeps its folder name.
        let base = path.parent().unwrap_or(path).to_path_buf();
        for e in walkdir::WalkDir::new(path) {
            let e = e.map_err(|e| std::io::Error::other(e.to_string()))?;
            if !e.file_type().is_file() {
                continue;
            }
            let data = std::fs::read(e.path())?;
            let hash = blake3::hash(&data).to_hex().to_string();
            let blob = format!("blobs/{hash}");
            if self.backend.get(&self.key(&blob))?.is_none() {
                self.backend.put(&self.key(&blob), &data)?;
            }
            let rel = e.path().strip_prefix(&base).unwrap();
            let rel = rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
            files.push(SharedFile { rel, hash, size: data.len() as u64 });
        }
        let asset = SharedAsset { name: name.clone(), shared_by: by.into(), shared_at: chrono::Utc::now().to_rfc3339(), files };
        c.assets.retain(|a| a.name != name);
        c.assets.push(asset.clone());
        self.write(&format!("collections/{}.json", c.id), &c)?;
        Ok(asset)
    }

    pub fn unshare(&self, by: &str, collection: &str, asset: &str) -> Result<()> {
        self.require(by, &[Role::Owner, Role::Editor])?;
        let mut c = self.collection(collection)?;
        c.assets.retain(|a| a.name != asset);
        self.write(&format!("collections/{}.json", c.id), &c)
    }

    /// Downloads every asset of a collection into `dest/<collection name>/`
    /// and returns the written files. Files whose hash already matches are skipped.
    pub fn fetch(&self, by: &str, collection: &str, dest: &Path) -> Result<Vec<PathBuf>> {
        self.require(by, &[Role::Owner, Role::Editor, Role::Viewer])?;
        let c = self.collection(collection)?;
        let root = dest.join(sanitize(&c.name));
        let mut out = vec![];
        for a in &c.assets {
            for f in &a.files {
                crate::check_key(&f.rel)?;
                let p = f.rel.split('/').fold(root.clone(), |p, s| p.join(s));
                if std::fs::read(&p).map(|d| blake3::hash(&d).to_hex().to_string() == f.hash).unwrap_or(false) {
                    continue;
                }
                let data = self
                    .backend
                    .get(&self.key(&format!("blobs/{}", f.hash)))?
                    .ok_or_else(|| SyncError::NotFound(f.hash.clone()))?;
                if let Some(parent) = p.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&p, data)?;
                out.push(p);
            }
        }
        Ok(out)
    }
}

fn sanitize(s: &str) -> String {
    let t: String = s.chars().map(|c| if r#"<>:"/\|?*"#.contains(c) || c.is_control() { '_' } else { c }).collect();
    let t = t.trim().trim_matches('.').to_string();
    if t.is_empty() { "collection".into() } else { t }
}
