//! Plugin package installation (`DccManager.install_plugin`, `replace_dir`):
//! extract to a temp dir with a zip-slip guard, then hand the folder to the
//! detector's copy rule.
use crate::discovery::Detector;
use std::io;
use std::path::{Component, Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum InstallError {
    #[error("The package contains an unsafe path: {0}")]
    UnsafeArchive(String),
    #[error("{0}")]
    Layout(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Unsupported(String),
    #[error("Run as administrator required to write {0}")]
    NeedsAdmin(String),
    #[error("Could not read the package: {0}")]
    Zip(String),
    #[error("{0}")]
    Io(#[from] io::Error),
}

/// A zip entry name is safe when it is relative and never leaves the root.
pub fn safe_entry_path(name: &str) -> Option<PathBuf> {
    let n = name.replace('\\', "/");
    if n.starts_with('/') || n.as_bytes().get(1) == Some(&b':') {
        return None;
    }
    let mut out = PathBuf::new();
    for c in Path::new(&n).components() {
        match c {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(out)
}

/// Extracts `archive` into `dest`; any unsafe entry fails the whole archive
/// before anything is written.
pub fn extract_zip(archive: &Path, dest: &Path) -> Result<(), InstallError> {
    let file = std::fs::File::open(archive)?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| InstallError::Zip(e.to_string()))?;
    let mut entries = Vec::with_capacity(zip.len());
    for i in 0..zip.len() {
        let f = zip.by_index(i).map_err(|e| InstallError::Zip(e.to_string()))?;
        let name = f.name().to_string();
        let rel = safe_entry_path(&name).ok_or_else(|| InstallError::UnsafeArchive(name.clone()))?;
        entries.push((i, rel, f.is_dir()));
    }
    for (i, rel, is_dir) in entries {
        let target = dest.join(&rel);
        if is_dir {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(p) = target.parent() {
            std::fs::create_dir_all(p)?;
        }
        let mut f = zip.by_index(i).map_err(|e| InstallError::Zip(e.to_string()))?;
        let mut out = std::fs::File::create(&target)?;
        io::copy(&mut f, &mut out)?;
    }
    Ok(())
}

fn copy_tree(src: &Path, dest: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dest)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let to = dest.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_tree(&e.path(), &to)?;
        } else {
            std::fs::copy(e.path(), &to)?;
        }
    }
    Ok(())
}

/// Replaces `dest` with a copy of `source`. Permission errors become
/// `NeedsAdmin` (3ds Max's ProgramData folder).
pub fn replace_dir(source: &Path, dest: &Path) -> Result<(), InstallError> {
    let map = |e: io::Error| {
        if e.kind() == io::ErrorKind::PermissionDenied {
            InstallError::NeedsAdmin(dest.display().to_string())
        } else {
            InstallError::Io(e)
        }
    };
    if let Some(p) = dest.parent() {
        std::fs::create_dir_all(p).map_err(map)?;
    }
    if dest.exists() {
        std::fs::remove_dir_all(dest).map_err(map)?;
    }
    copy_tree(source, dest).map_err(map)?;
    tracing::info!("plugin installed to {}", dest.display());
    Ok(())
}

/// Extracts the package and runs the detector's copy rule. A bare `.mzp`
/// (3ds Max) is used as the extracted package's only file.
pub fn install_package(det: &dyn Detector, version: &str, package: &Path) -> Result<Vec<PathBuf>, InstallError> {
    if !package.is_file() {
        return Err(InstallError::NotFound(format!("{} does not exist", package.display())));
    }
    let tmp = tempfile::tempdir()?;
    let is_mzp = package.extension().is_some_and(|x| x.eq_ignore_ascii_case("mzp"));
    if is_mzp {
        // Validate it like any archive, then pass it through unchanged.
        extract_zip(package, &tempfile::tempdir()?.path().join("check"))?;
        std::fs::copy(package, tmp.path().join(package.file_name().unwrap_or_default()))?;
    } else {
        extract_zip(package, tmp.path())?;
    }
    det.install(tmp.path(), version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::DccManager;
    use crate::{DccKind, Env};
    use std::io::Write;

    fn make_zip(path: &Path, entries: &[(&str, &str)]) {
        let f = std::fs::File::create(path).unwrap();
        let mut z = zip::ZipWriter::new(f);
        for (name, body) in entries {
            z.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(body.as_bytes()).unwrap();
        }
        z.finish().unwrap();
    }

    #[test]
    fn entry_paths() {
        assert!(safe_entry_path("a/b.txt").is_some());
        assert!(safe_entry_path("./a").is_some());
        assert!(safe_entry_path("../evil").is_none());
        assert!(safe_entry_path("a/../../evil").is_none());
        assert!(safe_entry_path("/abs").is_none());
        assert!(safe_entry_path("C:/x").is_none());
        assert!(safe_entry_path("..\\x").is_none());
    }

    #[test]
    fn rejects_zip_slip() {
        let dir = tempfile::tempdir().unwrap();
        let z = dir.path().join("evil.zip");
        make_zip(&z, &[("ok.txt", "1"), ("../evil.txt", "2")]);
        let out = dir.path().join("out");
        assert!(matches!(extract_zip(&z, &out), Err(InstallError::UnsafeArchive(_))));
        assert!(!out.join("ok.txt").exists());
        assert!(!dir.path().join("evil.txt").exists());
    }

    #[test]
    fn installs_per_dcc_rules() {
        let root = tempfile::tempdir().unwrap();
        let env = Env::under(root.path());
        std::fs::create_dir_all(env.appdata.join("Blender Foundation").join("Blender").join("4.2")).unwrap();
        std::fs::create_dir_all(env.appdata.join("Maxon").join("Maxon Cinema 4D 2024_AB")).unwrap();
        std::fs::create_dir_all(env.appdata.join("Maxon").join("Maxon Cinema 4D 2024_AB_p")).unwrap();
        let m = DccManager::new(env.clone(), &root.path().join("connections"));

        let bz = root.path().join("b.zip");
        make_zip(&bz, &[("polydex_extension_blender/blender_manifest.toml", "version = \"1.0.0\"\n")]);
        let d = m.install(DccKind::Blender, "4.2.1", &bz).unwrap();
        assert!(d[0].join("blender_manifest.toml").is_file());
        assert_eq!(m.detector(DccKind::Blender).plugin_version("4.2").as_deref(), Some("1.0.0"));
        assert!(matches!(m.install(DccKind::Blender, "4.1", &bz), Err(InstallError::Unsupported(_))));

        let cz = root.path().join("c.zip");
        make_zip(&cz, &[("polydex-plugin-c4d/p4c_plugin_ids.py", "PLUGIN_VERSION_MAJOR = 1\nPLUGIN_VERSION_MINOR = 0\nPLUGIN_VERSION_PATCH = 5\n")]);
        assert_eq!(m.install(DccKind::Cinema4d, "2024", &cz).unwrap().len(), 2);
        assert_eq!(m.detector(DccKind::Cinema4d).plugin_version("2024").as_deref(), Some("1.0.5"));

        let mzp = root.path().join("polydex.mzp");
        make_zip(&mzp, &[("PackageContents.xml", r#"<ApplicationPackage AppVersion="3.2.1"/>"#), ("mzp.run", "x"), ("install.ms", "x")]);
        let d = m.install(DccKind::Max, "2025", &mzp).unwrap();
        assert!(!d[0].join("mzp.run").exists());
        assert_eq!(m.detector(DccKind::Max).plugin_version("2025").as_deref(), Some("3.2.1"));
    }
}
