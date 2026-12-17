//! Slow-volume detection for network drive browsing: UNC shares and mapped
//! network drives are scanned with a pause between folders, and their
//! thumbnails are pre-cached in the background after a scan.

use std::path::Path;
use std::time::Duration;

/// Pause between folder listings on a slow volume, so a scan does not
/// saturate the link while the user browses the same share.
pub const SLOW_VOLUME_PAUSE: Duration = Duration::from_millis(5);

/// True for paths on a network volume: `\\server\share`, `\\?\UNC\...`, and
/// (on Windows) drive letters whose drive type is `DRIVE_REMOTE`. On other
/// systems, paths under common network mount types are checked from
/// `/proc/mounts`.
pub fn is_slow_volume(path: &Path) -> bool {
    let s = path.to_string_lossy();
    let lower = s.to_ascii_lowercase();
    if lower.starts_with(r"\\?\unc\") || (s.starts_with(r"\\") && !s.starts_with(r"\\?\") && !s.starts_with(r"\\.\")) {
        return true;
    }
    if s.starts_with("//") {
        return true;
    }
    platform_is_remote(&s)
}

#[cfg(windows)]
fn platform_is_remote(s: &str) -> bool {
    const DRIVE_REMOTE: u32 = 4;
    let s = s.strip_prefix(r"\\?\").unwrap_or(s);
    let b = s.as_bytes();
    if b.len() < 2 || b[1] != b':' || !b[0].is_ascii_alphabetic() {
        return false;
    }
    let root: Vec<u16> = format!("{}:\\", b[0] as char).encode_utf16().chain(Some(0)).collect();
    // SAFETY: `root` is NUL-terminated and outlives the call.
    unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr()) == DRIVE_REMOTE }
}

#[cfg(not(windows))]
fn platform_is_remote(s: &str) -> bool {
    const NET: &[&str] = &["nfs", "nfs4", "cifs", "smbfs", "smb3", "afpfs", "sshfs", "fuse.sshfs", "9p", "davfs", "fuse.rclone"];
    let Ok(mounts) = std::fs::read_to_string("/proc/mounts") else { return false };
    let mut best: Option<(usize, bool)> = None;
    for line in mounts.lines() {
        let mut it = line.split_whitespace();
        let (Some(_), Some(mnt), Some(fs)) = (it.next(), it.next(), it.next()) else { continue };
        let within = s == mnt || s.starts_with(&format!("{}/", mnt.trim_end_matches('/')));
        if within && best.is_none_or(|(len, _)| mnt.len() > len) {
            best = Some((mnt.len(), NET.contains(&fs)));
        }
    }
    best.is_some_and(|(_, net)| net)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unc_paths_are_slow() {
        assert!(is_slow_volume(Path::new(r"\\nas\assets\wood")));
        assert!(is_slow_volume(Path::new(r"\\?\UNC\nas\assets")));
        assert!(!is_slow_volume(Path::new(r"\\?\C:\lib")));
        let tmp = tempfile::tempdir().unwrap();
        assert!(!is_slow_volume(tmp.path()), "the temp folder is local");
    }
}
