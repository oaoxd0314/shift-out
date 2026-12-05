use std::path::{Path, PathBuf};

use crate::model::FileIdentity;

mod delete;
pub mod macos;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskUsage {
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub available_bytes: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{0}")]
    Other(String),
}

pub trait Platform {
    fn disk_usage(&self, path: &Path) -> Result<DiskUsage, PlatformError>;
    fn file_identity(&self, path: &Path) -> Result<FileIdentity, PlatformError>;
    fn move_to_trash(&self, path: &Path) -> Result<(), PlatformError>;
    /// Removes the item at `path` for good: a file, a symlink (the link, never its target) or
    /// a directory with everything in it. Never follows a symlink and never leaves the volume
    /// the item is on. See `spec/cleanup.md` for the guarantees.
    fn delete_permanently(&self, path: &Path) -> Result<(), PlatformError>;
    fn reveal_in_file_manager(&self, path: &Path) -> Result<(), PlatformError>;
}
