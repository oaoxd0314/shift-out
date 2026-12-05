use std::path::{Path, PathBuf};

use crate::model::FileIdentity;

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
    fn reveal_in_file_manager(&self, path: &Path) -> Result<(), PlatformError>;
}
