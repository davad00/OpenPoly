//! Blob-store backends. Keys are `/`-separated relative paths.

use std::path::PathBuf;
use std::time::Duration;

use hmac::{Hmac, Mac};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::blocking::Client;
use sha2::{Digest, Sha256};

use crate::{Result, SyncError, check_key};

pub trait Backend: Send + Sync {
    /// Returns `Ok(None)` when the key does not exist.
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>>;
    fn put(&self, key: &str, data: &[u8]) -> Result<()>;
    /// Deleting a missing key is not an error.
    fn delete(&self, key: &str) -> Result<()>;
    fn describe(&self) -> String;
}

/// A shared folder (local disk, NAS share, Dropbox/OneDrive folder...).
pub struct FolderBackend {
    root: PathBuf,
}

impl FolderBackend {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
    fn path(&self, key: &str) -> Result<PathBuf> {
        check_key(key)?;
        Ok(key.split('/').fold(self.root.clone(), |p, s| p.join(s)))
    }
}

impl Backend for FolderBackend {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        match std::fs::read(self.path(key)?) {
            Ok(d) => Ok(Some(d)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    fn put(&self, key: &str, data: &[u8]) -> Result<()> {
        let p = self.path(key)?;
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Write to a temp file and rename so readers never see half a file.
        let tmp = p.with_extension(format!("part-{}", uuid::Uuid::new_v4().simple()));
        std::fs::write(&tmp, data)?;
        std::fs::rename(&tmp, &p).inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })?;
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<()> {
        match std::fs::remove_file(self.path(key)?) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
    fn describe(&self) -> String {
        format!("Folder {}", self.root.display())
    }
}

const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');

fn encode_key(key: &str) -> String {
    key.split('/').map(|s| utf8_percent_encode(s, SEGMENT).to_string()).collect::<Vec<_>>().join("/")
}

fn client() -> Result<Client> {
    Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| SyncError::Http(e.to_string()))
}

fn http_err(e: reqwest::Error) -> SyncError {
    SyncError::Http(e.to_string())
}

/// WebDAV server (Nextcloud, ownCloud, Apache mod_dav, rclone serve webdav...).
pub struct WebDavBackend {
    base: String,
    user: Option<(String, String)>,
    http: Client,
}

impl WebDavBackend {
    pub fn new(base: &str, user: Option<(String, String)>) -> Result<Self> {
        Ok(Self { base: base.trim_end_matches('/').to_string(), user, http: client()? })
    }
    fn url(&self, key: &str) -> String {
        format!("{}/{}", self.base, encode_key(key))
    }
    fn req(&self, m: reqwest::Method, url: &str) -> reqwest::blocking::RequestBuilder {
        let r = self.http.request(m, url);
        match &self.user {
            Some((u, p)) => r.basic_auth(u, Some(p)),
            None => r,
        }
    }
    fn mkcols(&self, key: &str) -> Result<()> {
        let parts: Vec<&str> = key.split('/').collect();
        let mut acc = String::new();
        for p in &parts[..parts.len() - 1] {
            if !acc.is_empty() {
                acc.push('/');
            }
            acc.push_str(p);
            let url = format!("{}/", self.url(&acc));
            let m = reqwest::Method::from_bytes(b"MKCOL").unwrap();
            // 405 means the collection already exists.
            let r = self.req(m, &url).send().map_err(http_err)?;
            let s = r.status().as_u16();
            if !(r.status().is_success() || s == 405 || s == 301) {
                return Err(SyncError::Http(format!("MKCOL {url}: {s}")));
            }
        }
        Ok(())
    }
}

impl Backend for WebDavBackend {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        check_key(key)?;
        let r = self.req(reqwest::Method::GET, &self.url(key)).send().map_err(http_err)?;
        if r.status().as_u16() == 404 {
            return Ok(None);
        }
        if !r.status().is_success() {
            return Err(SyncError::Http(format!("GET {key}: {}", r.status())));
        }
        Ok(Some(r.bytes().map_err(http_err)?.to_vec()))
    }
    fn put(&self, key: &str, data: &[u8]) -> Result<()> {
        check_key(key)?;
        self.mkcols(key)?;
        let r = self.req(reqwest::Method::PUT, &self.url(key)).body(data.to_vec()).send().map_err(http_err)?;
        if !r.status().is_success() {
            return Err(SyncError::Http(format!("PUT {key}: {}", r.status())));
        }
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<()> {
        check_key(key)?;
        let r = self.req(reqwest::Method::DELETE, &self.url(key)).send().map_err(http_err)?;
        if !(r.status().is_success() || r.status().as_u16() == 404) {
            return Err(SyncError::Http(format!("DELETE {key}: {}", r.status())));
        }
        Ok(())
    }
    fn describe(&self) -> String {
        format!("WebDAV {}", self.base)
    }
}

/// S3-compatible object store (AWS S3, MinIO, Cloudflare R2, Backblaze B2...)
/// using path-style URLs and AWS Signature Version 4.
pub struct S3Backend {
    endpoint: String,
    bucket: String,
    region: String,
    access_key: String,
    secret_key: String,
    http: Client,
}

impl S3Backend {
    pub fn new(endpoint: &str, bucket: &str, region: &str, access_key: &str, secret_key: &str) -> Result<Self> {
        Ok(Self {
            endpoint: endpoint.trim_end_matches('/').to_string(),
            bucket: bucket.to_string(),
            region: region.to_string(),
            access_key: access_key.to_string(),
            secret_key: secret_key.to_string(),
            http: client()?,
        })
    }

    fn host(&self) -> String {
        self.endpoint.split("://").nth(1).unwrap_or(&self.endpoint).split('/').next().unwrap_or("").to_string()
    }

    /// Builds the SigV4 `Authorization` header. Public for tests.
    pub fn sign(&self, method: &str, path: &str, payload_hash: &str, amz_date: &str) -> String {
        let date = &amz_date[..8];
        let host = self.host();
        let canonical = format!(
            "{method}\n{path}\n\nhost:{host}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\n\nhost;x-amz-content-sha256;x-amz-date\n{payload_hash}"
        );
        let scope = format!("{date}/{}/s3/aws4_request", self.region);
        let to_sign = format!("AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}", hex::encode(Sha256::digest(canonical)));
        let mut k = hmac(format!("AWS4{}", self.secret_key).as_bytes(), date.as_bytes());
        for part in [self.region.as_str(), "s3", "aws4_request"] {
            k = hmac(&k, part.as_bytes());
        }
        let sig = hex::encode(hmac(&k, to_sign.as_bytes()));
        format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature={sig}",
            self.access_key
        )
    }

    fn send(&self, method: reqwest::Method, key: &str, body: Option<&[u8]>) -> Result<reqwest::blocking::Response> {
        check_key(key)?;
        let path = format!("/{}/{}", encode_key(&self.bucket), encode_key(key));
        let payload_hash = hex::encode(Sha256::digest(body.unwrap_or(&[])));
        let amz_date = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
        let auth = self.sign(method.as_str(), &path, &payload_hash, &amz_date);
        let mut r = self
            .http
            .request(method, format!("{}{}", self.endpoint, path))
            .header("x-amz-date", &amz_date)
            .header("x-amz-content-sha256", &payload_hash)
            .header("authorization", auth);
        if let Some(b) = body {
            r = r.body(b.to_vec());
        }
        r.send().map_err(http_err)
    }
}

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut m = Hmac::<Sha256>::new_from_slice(key).expect("hmac accepts any key length");
    m.update(data);
    m.finalize().into_bytes().to_vec()
}

impl Backend for S3Backend {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        let r = self.send(reqwest::Method::GET, key, None)?;
        if r.status().as_u16() == 404 {
            return Ok(None);
        }
        if !r.status().is_success() {
            return Err(SyncError::Http(format!("S3 GET {key}: {}", r.status())));
        }
        Ok(Some(r.bytes().map_err(http_err)?.to_vec()))
    }
    fn put(&self, key: &str, data: &[u8]) -> Result<()> {
        let r = self.send(reqwest::Method::PUT, key, Some(data))?;
        if !r.status().is_success() {
            return Err(SyncError::Http(format!("S3 PUT {key}: {}", r.status())));
        }
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<()> {
        let r = self.send(reqwest::Method::DELETE, key, None)?;
        if !(r.status().is_success() || r.status().as_u16() == 404) {
            return Err(SyncError::Http(format!("S3 DELETE {key}: {}", r.status())));
        }
        Ok(())
    }
    fn describe(&self) -> String {
        format!("S3 {}/{}", self.endpoint, self.bucket)
    }
}
