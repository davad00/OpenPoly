use crate::{FileOpError, copy_tree, move_tree};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardMode {
    Cut,
    Copy,
}

/// The in-app cut/copy clipboard for files and folders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileClipboard {
    pub mode: ClipboardMode,
    pub paths: Vec<PathBuf>,
}

impl FileClipboard {
    pub fn new(mode: ClipboardMode, paths: Vec<PathBuf>) -> Self {
        Self { mode, paths }
    }

    /// Pastes every path into `dest_dir`. Returns one result per path.
    pub fn paste(&self, dest_dir: &Path) -> Vec<Result<PathBuf, FileOpError>> {
        self.paths
            .iter()
            .map(|p| match self.mode {
                ClipboardMode::Copy => copy_tree(p, dest_dir),
                ClipboardMode::Cut => move_tree(p, dest_dir),
            })
            .collect()
    }
}
