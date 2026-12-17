//! File operations from the context menus (port of `file_operations.py`
//! plus the Qt UI's Explorer actions).

pub mod clipboard;
pub mod drag;

pub use clipboard::{ClipboardMode, FileClipboard};

use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum FileOpError {
    #[error("not found: {0}")]
    NotFound(PathBuf),
    #[error("permission denied: {0}")]
    PermissionDenied(PathBuf),
    #[error("already exists: {0}")]
    Exists(PathBuf),
    #[error("invalid name: {0}")]
    InvalidName(String),
    #[error("cannot copy or move a folder into itself")]
    IntoItself,
    #[error("io error: {0}")]
    Io(std::io::Error),
}

impl FileOpError {
    fn from_io(err: std::io::Error, path: &Path) -> Self {
        match err.kind() {
            std::io::ErrorKind::NotFound => Self::NotFound(path.to_path_buf()),
            std::io::ErrorKind::PermissionDenied => Self::PermissionDenied(path.to_path_buf()),
            std::io::ErrorKind::AlreadyExists => Self::Exists(path.to_path_buf()),
            _ => Self::Io(err),
        }
    }
}

pub type Result<T> = std::result::Result<T, FileOpError>;

/// Selects `path` in Explorer. The path is passed as one argument, never
/// through a shell string.
pub fn reveal(path: &Path) -> Result<()> {
    if !path.exists() {
        return Err(FileOpError::NotFound(path.to_path_buf()));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let shown = dunce::simplified(path).display().to_string();
        std::process::Command::new("explorer.exe")
            .raw_arg(format!("/select,\"{shown}\""))
            .spawn()
            .map(|_| ())
            .map_err(|e| FileOpError::from_io(e, path))
    }
    #[cfg(not(windows))]
    {
        let dir = if path.is_dir() { path } else { path.parent().unwrap_or(path) };
        open(dir)
    }
}

/// Opens `path` with its default application.
pub fn open(path: &Path) -> Result<()> {
    if !path.exists() {
        return Err(FileOpError::NotFound(path.to_path_buf()));
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let wide = |s: &std::ffi::OsStr| s.encode_wide().chain(Some(0)).collect::<Vec<u16>>();
        let file = wide(dunce::simplified(path).as_os_str());
        let verb = wide(std::ffi::OsStr::new("open"));
        // SAFETY: both strings are NUL-terminated and outlive the call.
        let code = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        } as isize;
        if code > 32 {
            Ok(())
        } else {
            Err(FileOpError::Io(std::io::Error::other(format!("ShellExecuteW failed with code {code}"))))
        }
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("xdg-open").arg(path).spawn().map(|_| ()).map_err(|e| FileOpError::from_io(e, path))
    }
}

/// Checks a new file or folder name the way Windows Explorer does.
pub fn validate_name(name: &str) -> Result<()> {
    let bad = name.is_empty()
        || name == "."
        || name == ".."
        || name.chars().any(|c| matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || (c as u32) < 32)
        || name.ends_with('.')
        || name.ends_with(' ');
    if bad { Err(FileOpError::InvalidName(name.to_string())) } else { Ok(()) }
}

/// Renames `path` in place to `new_name`, returning the new path.
pub fn rename(path: &Path, new_name: &str) -> Result<PathBuf> {
    validate_name(new_name)?;
    if !path.exists() {
        return Err(FileOpError::NotFound(path.to_path_buf()));
    }
    let target = path.parent().unwrap_or(Path::new("")).join(new_name);
    // A case-only rename is allowed on case-insensitive file systems.
    let same = target.as_os_str().to_string_lossy().to_lowercase() == path.as_os_str().to_string_lossy().to_lowercase();
    if target.exists() && !same {
        return Err(FileOpError::Exists(target));
    }
    std::fs::rename(path, &target).map_err(|e| FileOpError::from_io(e, path))?;
    Ok(target)
}

/// Creates the folder `name` inside `parent`, returning its path.
pub fn create_folder(parent: &Path, name: &str) -> Result<PathBuf> {
    validate_name(name)?;
    if !parent.is_dir() {
        return Err(FileOpError::NotFound(parent.to_path_buf()));
    }
    let target = parent.join(name);
    if target.exists() {
        return Err(FileOpError::Exists(target));
    }
    std::fs::create_dir(&target).map_err(|e| FileOpError::from_io(e, &target))?;
    Ok(target)
}

/// Moves `path` to the Recycle Bin.
pub fn delete(path: &Path) -> Result<()> {
    if !path.exists() {
        return Err(FileOpError::NotFound(path.to_path_buf()));
    }
    trash::delete(path).map_err(|e| FileOpError::Io(std::io::Error::other(e.to_string())))
}

fn normalised(path: &Path) -> String {
    let p = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut s = p.to_string_lossy().replace('/', "\\").to_lowercase();
    while s.ends_with('\\') {
        s.pop();
    }
    s
}

fn is_inside(child: &Path, parent: &Path) -> bool {
    let c = normalised(child);
    let p = normalised(parent);
    c == p || c.starts_with(&format!("{p}\\"))
}

/// `dest_dir/<name>`, or `<stem> (n).<ext>` when that already exists.
pub fn unique_target(dest_dir: &Path, name: &std::ffi::OsStr) -> PathBuf {
    let first = dest_dir.join(name);
    if !first.exists() {
        return first;
    }
    let as_path = Path::new(name);
    let (stem, ext) = if first.is_dir() {
        (name.to_string_lossy().to_string(), None)
    } else {
        (
            as_path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
            as_path.extension().map(|e| e.to_string_lossy().to_string()),
        )
    };
    (1..)
        .map(|n| {
            let file = match &ext {
                Some(ext) => format!("{stem} ({n}).{ext}"),
                None => format!("{stem} ({n})"),
            };
            dest_dir.join(file)
        })
        .find(|p| !p.exists())
        .expect("unbounded range")
}

fn copy_recursive(src: &Path, dst: &Path) -> Result<()> {
    if src.is_dir() {
        std::fs::create_dir_all(dst).map_err(|e| FileOpError::from_io(e, dst))?;
        for entry in std::fs::read_dir(src).map_err(|e| FileOpError::from_io(e, src))? {
            let entry = entry.map_err(|e| FileOpError::from_io(e, src))?;
            copy_recursive(&entry.path(), &dst.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(src, dst).map(|_| ()).map_err(|e| FileOpError::from_io(e, src))
    }
}

fn check_copy(src: &Path, dest_dir: &Path) -> Result<()> {
    if !src.exists() {
        return Err(FileOpError::NotFound(src.to_path_buf()));
    }
    if !dest_dir.is_dir() {
        return Err(FileOpError::NotFound(dest_dir.to_path_buf()));
    }
    if src.is_dir() && is_inside(dest_dir, src) {
        return Err(FileOpError::IntoItself);
    }
    Ok(())
}

/// Copies a file or folder into `dest_dir`, returning the created path.
pub fn copy_tree(src: &Path, dest_dir: &Path) -> Result<PathBuf> {
    check_copy(src, dest_dir)?;
    let target = unique_target(dest_dir, src.file_name().unwrap_or_default());
    copy_recursive(src, &target)?;
    Ok(target)
}

/// Moves a file or folder into `dest_dir`, returning the new path. Falls back
/// to copy + delete across volumes.
pub fn move_tree(src: &Path, dest_dir: &Path) -> Result<PathBuf> {
    check_copy(src, dest_dir)?;
    if src.parent().is_some_and(|p| normalised(p) == normalised(dest_dir)) {
        return Ok(src.to_path_buf());
    }
    let target = unique_target(dest_dir, src.file_name().unwrap_or_default());
    if std::fs::rename(src, &target).is_err() {
        copy_recursive(src, &target)?;
        let removed = if src.is_dir() { std::fs::remove_dir_all(src) } else { std::fs::remove_file(src) };
        removed.map_err(|e| FileOpError::from_io(e, src))?;
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_validation() {
        for bad in ["a<b", "a:b", "x?", "trail.", "trail ", "", "a/b", "a\\b", "q\"", "p|", "s*"] {
            assert!(matches!(validate_name(bad), Err(FileOpError::InvalidName(_))), "{bad:?}");
        }
        assert!(validate_name("Wood Planks 4K.jpg").is_ok());
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        assert!(matches!(rename(&a, "b.txt"), Err(FileOpError::Exists(_))));
        assert!(matches!(rename(&a, "c?.txt"), Err(FileOpError::InvalidName(_))));
        let c = rename(&a, "c.txt").unwrap();
        assert!(c.is_file() && !a.exists());
    }

    #[test]
    fn create_folder_checks_name_and_clash() {
        let dir = tempfile::tempdir().unwrap();
        let made = create_folder(dir.path(), "Woods").unwrap();
        assert!(made.is_dir());
        assert!(matches!(create_folder(dir.path(), "Woods"), Err(FileOpError::Exists(_))));
        assert!(matches!(create_folder(dir.path(), "a:b"), Err(FileOpError::InvalidName(_))));
        assert!(matches!(create_folder(&dir.path().join("gone"), "x"), Err(FileOpError::NotFound(_))));
    }

    #[test]
    fn copy_into_itself_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("lib");
        let sub = src.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        assert!(matches!(copy_tree(&src, &sub), Err(FileOpError::IntoItself)));
        assert!(matches!(copy_tree(&src, &src), Err(FileOpError::IntoItself)));
        assert!(matches!(move_tree(&src, &sub), Err(FileOpError::IntoItself)));
    }

    #[test]
    fn name_clash_gets_suffix() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(b.join("folder")).unwrap();
        std::fs::write(a.join("chair.fbx"), "x").unwrap();
        std::fs::write(b.join("chair.fbx"), "y").unwrap();
        let first = copy_tree(&a.join("chair.fbx"), &b).unwrap();
        assert_eq!(first.file_name().unwrap(), "chair (1).fbx");
        let second = copy_tree(&a.join("chair.fbx"), &b).unwrap();
        assert_eq!(second.file_name().unwrap(), "chair (2).fbx");
        std::fs::create_dir_all(a.join("folder")).unwrap();
        std::fs::write(a.join("folder").join("f.txt"), "f").unwrap();
        let moved = move_tree(&a.join("folder"), &b).unwrap();
        assert_eq!(moved.file_name().unwrap(), "folder (1)");
        assert!(moved.join("f.txt").is_file());
        assert!(!a.join("folder").exists());
    }
}
