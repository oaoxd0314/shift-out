use std::collections::HashSet;
use std::fs::{self, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::model::{
    FileIdentity, FileKind, FileNode, FileTree, NodeId, ScanError, ScanProgress, ScanStatus,
};

#[cfg(test)]
mod bench;
#[cfg(test)]
mod tests;

const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
/// The cancel flag is read once per this many entries, so a huge directory stops promptly.
const CANCEL_INTERVAL: usize = 256;

#[derive(Debug, Clone, Default)]
pub struct ScanOptions {
    pub cross_volumes: bool,
}

#[derive(Debug, Clone)]
pub struct ScanResult {
    pub tree: FileTree,
    pub errors: Vec<ScanError>,
    pub complete: bool,
}

fn status_of(err: &io::Error) -> ScanStatus {
    if err.kind() == io::ErrorKind::PermissionDenied {
        ScanStatus::PermissionDenied
    } else {
        ScanStatus::Error
    }
}

fn scan_error(path: PathBuf, err: &io::Error) -> ScanError {
    ScanError {
        path,
        kind: status_of(err),
        message: err.to_string(),
    }
}

struct Builder {
    nodes: Vec<FileNode>,
    children_index: Vec<Vec<NodeId>>,
    /// (device, inode) of multi-link files already counted.
    seen_links: HashSet<(u64, u64)>,
    scanned_bytes: u64,
}

impl Builder {
    fn push(
        &mut self,
        parent_id: Option<NodeId>,
        name: &std::ffi::OsStr,
        meta: &Metadata,
    ) -> NodeId {
        let file_type = meta.file_type();
        let kind = if file_type.is_symlink() {
            FileKind::Symlink
        } else if file_type.is_dir() {
            FileKind::Directory
        } else if file_type.is_file() {
            FileKind::File
        } else {
            FileKind::Other
        };
        let counted = kind == FileKind::Directory
            || meta.nlink() <= 1
            || self.seen_links.insert((meta.dev(), meta.ino()));
        // A directory's own st_size is not content length, so it adds nothing to logical;
        // its own blocks are counted so allocated totals match `du`.
        let (logical_size, allocated_size) = match (counted, kind) {
            (false, _) => (0, 0),
            (true, FileKind::Directory) => (0, meta.blocks() * 512),
            (true, _) => (meta.size(), meta.blocks() * 512),
        };
        self.scanned_bytes += allocated_size;

        let id = self.nodes.len() as NodeId;
        self.nodes.push(FileNode {
            id,
            parent_id,
            name: name.to_os_string(),
            kind,
            logical_size,
            allocated_size,
            modified_at: meta.modified().ok(),
            identity: Some(FileIdentity {
                device_id: meta.dev(),
                inode: meta.ino(),
            }),
            scan_status: ScanStatus::Ok,
        });
        self.children_index.push(Vec::new());
        if let Some(parent) = parent_id {
            self.children_index[parent as usize].push(id);
        }
        id
    }
}

pub fn scan(
    root: &Path,
    opts: &ScanOptions,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(ScanProgress),
) -> ScanResult {
    scan_with(
        root,
        opts,
        cancel,
        on_progress,
        PROGRESS_INTERVAL,
        |_, meta| meta.dev(),
    )
}

/// `scan` with the two things a test needs to control: how often progress is reported, and
/// which device a directory is on (only used to decide whether to enter it).
fn scan_with(
    root: &Path,
    opts: &ScanOptions,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(ScanProgress),
    progress_interval: Duration,
    device_of: fn(&Path, &Metadata) -> u64,
) -> ScanResult {
    let mut b = Builder {
        nodes: Vec::new(),
        children_index: Vec::new(),
        seen_links: HashSet::new(),
        scanned_bytes: 0,
    };
    let mut errors = Vec::new();
    let mut complete = true;
    let mut pending: Vec<(NodeId, PathBuf)> = Vec::new();
    let mut root_dev = 0;
    let root_name = root.file_name().unwrap_or_default();

    // The root is the one path the caller named explicitly, so a symlink there is resolved
    // (e.g. /tmp); symlinks found below it are never followed.
    match fs::metadata(root) {
        Ok(meta) => {
            root_dev = meta.dev();
            let id = b.push(None, root_name, &meta);
            if meta.is_dir() {
                pending.push((id, root.to_path_buf()));
            }
        }
        Err(err) => {
            b.nodes.push(FileNode {
                id: 0,
                parent_id: None,
                name: root_name.to_os_string(),
                kind: FileKind::Other,
                logical_size: 0,
                allocated_size: 0,
                modified_at: None,
                identity: None,
                scan_status: status_of(&err),
            });
            b.children_index.push(Vec::new());
            errors.push(scan_error(root.to_path_buf(), &err));
            complete = false;
        }
    }

    let mut last_progress = Instant::now();
    let mut current_dir = root.to_path_buf();

    'dirs: while let Some((dir_id, dir_path)) = pending.pop() {
        if cancel.load(Ordering::Relaxed) {
            complete = false;
            break;
        }
        let entries = match fs::read_dir(&dir_path) {
            Ok(entries) => entries,
            // Vanished between lstat and read_dir.
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => {
                b.nodes[dir_id as usize].scan_status = status_of(&err);
                errors.push(scan_error(dir_path, &err));
                complete = false;
                continue;
            }
        };
        for (seen, entry) in entries.enumerate() {
            if seen % CANCEL_INTERVAL == CANCEL_INTERVAL - 1 && cancel.load(Ordering::Relaxed) {
                complete = false;
                break 'dirs;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(err) => {
                    b.nodes[dir_id as usize].scan_status = status_of(&err);
                    errors.push(scan_error(dir_path.clone(), &err));
                    complete = false;
                    break;
                }
            };
            let path = entry.path();
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                Err(err) => {
                    errors.push(scan_error(path, &err));
                    complete = false;
                    continue;
                }
            };
            let id = b.push(Some(dir_id), &entry.file_name(), &meta);
            if meta.is_dir() && (opts.cross_volumes || device_of(&path, &meta) == root_dev) {
                pending.push((id, path));
            }
            if last_progress.elapsed() >= progress_interval {
                last_progress = Instant::now();
                on_progress(ScanProgress {
                    scanned_entries: b.nodes.len() as u64,
                    scanned_bytes: b.scanned_bytes,
                    current_dir: dir_path.clone(),
                });
            }
        }
        current_dir = dir_path;
    }

    // Children are always pushed after their parent, so a reverse pass sees every child
    // fully aggregated before adding it to its parent.
    for i in (1..b.nodes.len()).rev() {
        if let Some(parent) = b.nodes[i].parent_id {
            let (logical, allocated) = (b.nodes[i].logical_size, b.nodes[i].allocated_size);
            let parent = &mut b.nodes[parent as usize];
            parent.logical_size += logical;
            parent.allocated_size += allocated;
        }
    }

    on_progress(ScanProgress {
        scanned_entries: b.nodes.len() as u64,
        scanned_bytes: b.scanned_bytes,
        current_dir,
    });

    ScanResult {
        tree: FileTree {
            nodes: b.nodes,
            root_id: 0,
            root_path: root.to_path_buf(),
            children_index: b.children_index,
        },
        errors,
        complete,
    }
}
