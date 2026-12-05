//! Walks a directory tree and builds a [`FileTree`] from the metadata of every entry.
//!
//! The tree depends only on what is on disk, never on the order in which the file system
//! lists a directory:
//!
//! - The entries of a directory are sorted by name, byte by byte, before they become nodes.
//! - Directories are read level by level: all directories of one depth, in id order, before
//!   any directory below them. A directory's children get consecutive ids.
//!
//! So node ids ascend by depth first, then by path compared component by component. A file
//! with several hard links is counted at its name with the smallest id, which by this order
//! is its shallowest name, and among names of equal depth the one whose path sorts first.

use std::collections::{HashMap, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use crate::model::{
    FileIdentity, FileKind, FileNode, FileTree, HardLinks, NodeId, ScanError, ScanProgress,
    ScanStatus,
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

/// What the scanner keeps of one entry's metadata. Plain data: no handle, no borrowed path.
#[derive(Debug)]
struct EntryMeta {
    kind: FileKind,
    /// `st_size`.
    size: u64,
    /// `st_blocks` in bytes.
    allocated: u64,
    modified_at: Option<SystemTime>,
    device: u64,
    inode: u64,
    link_count: u64,
}

impl EntryMeta {
    fn of(meta: &fs::Metadata) -> EntryMeta {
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
        EntryMeta {
            kind,
            size: meta.size(),
            allocated: meta.blocks() * 512,
            modified_at: meta.modified().ok(),
            device: meta.dev(),
            inode: meta.ino(),
            link_count: meta.nlink(),
        }
    }
}

/// Everything one directory holds, as read from the file system.
#[derive(Debug, Default)]
struct DirListing {
    /// Sorted by name, byte by byte.
    entries: Vec<(OsString, EntryMeta)>,
    /// The directory could not be opened, or reading it stopped part-way. `entries` holds
    /// what was read before that.
    failure: Option<io::Error>,
    /// Entries whose metadata could not be read; they are not in `entries`. Sorted by path.
    entry_errors: Vec<ScanError>,
    /// The cancel flag was seen while reading; `entries` is not the whole directory.
    cancelled: bool,
}

/// Reads one directory: every entry's name and metadata, without following symlinks. This is
/// the only place that asks the file system about the entries of a directory. A directory
/// that is gone, and entries that vanish while it is read, are left out without an error.
fn read_directory(path: &Path, cancel: &AtomicBool) -> DirListing {
    let mut listing = DirListing::default();
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        // Vanished between lstat and read_dir.
        Err(err) if err.kind() == io::ErrorKind::NotFound => return listing,
        Err(err) => {
            listing.failure = Some(err);
            return listing;
        }
    };
    for (seen, entry) in entries.enumerate() {
        if seen % CANCEL_INTERVAL == CANCEL_INTERVAL - 1 && cancel.load(Ordering::Relaxed) {
            listing.cancelled = true;
            break;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                listing.failure = Some(err);
                break;
            }
        };
        let entry_path = entry.path();
        match fs::symlink_metadata(&entry_path) {
            Ok(meta) => listing
                .entries
                .push((entry.file_name(), EntryMeta::of(&meta))),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => listing.entry_errors.push(scan_error(entry_path, &err)),
        }
    }
    // Names within one directory are unique, so the order is total.
    listing.entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    listing.entry_errors.sort_by(|a, b| a.path.cmp(&b.path));
    listing
}

/// The files with more than one link, while the tree is being built.
#[derive(Default)]
struct LinkTable {
    /// (device, inode) to position in `files`.
    index: HashMap<(u64, u64), u32>,
    /// (link count, how many names were seen), in the order the first name was seen.
    files: Vec<(u64, u32)>,
    /// (position in `files`, node), in the order seen: ascending node ids.
    names: Vec<(u32, NodeId)>,
}

impl LinkTable {
    /// Records `id` as a name of the file and returns whether it is the first one seen.
    fn add(&mut self, meta: &EntryMeta, id: NodeId) -> bool {
        let next = self.files.len() as u32;
        let file = *self.index.entry((meta.device, meta.inode)).or_insert(next);
        if file == next {
            self.files.push((meta.link_count, 0));
        }
        self.files[file as usize].1 += 1;
        self.names.push((file, id));
        file == next
    }

    fn finish(self) -> HardLinks {
        // Group the names by file; within a file they stay in ascending id order.
        let mut start = Vec::with_capacity(self.files.len());
        let mut total = 0u32;
        for &(_, count) in &self.files {
            start.push(total);
            total += count;
        }
        let mut grouped = vec![0 as NodeId; total as usize];
        let mut filled = start.clone();
        for &(file, id) in &self.names {
            grouped[filled[file as usize] as usize] = id;
            filled[file as usize] += 1;
        }
        // Files are in the order of their first name, which is ascending.
        let mut links = HardLinks::default();
        for (&(link_count, count), &start) in self.files.iter().zip(&start) {
            links.push(
                link_count,
                &grouped[start as usize..(start + count) as usize],
            );
        }
        links
    }
}

struct Builder {
    nodes: Vec<FileNode>,
    children_index: Vec<Vec<NodeId>>,
    links: LinkTable,
    scanned_bytes: u64,
}

impl Builder {
    fn push(&mut self, parent_id: Option<NodeId>, name: &OsStr, meta: &EntryMeta) -> NodeId {
        let id = self.nodes.len() as NodeId;
        // A file with several links is one set of bytes: the first name seen carries them.
        let counted =
            meta.kind == FileKind::Directory || meta.link_count <= 1 || self.links.add(meta, id);
        // A directory's own st_size is not content length, so it adds nothing to logical;
        // its own blocks are counted so allocated totals match `du`.
        let (logical_size, allocated_size) = match (counted, meta.kind) {
            (false, _) => (0, 0),
            (true, FileKind::Directory) => (0, meta.allocated),
            (true, _) => (meta.size, meta.allocated),
        };
        self.scanned_bytes += allocated_size;

        self.nodes.push(FileNode {
            id,
            parent_id,
            name: name.to_os_string(),
            kind: meta.kind,
            logical_size,
            allocated_size,
            modified_at: meta.modified_at,
            identity: Some(FileIdentity {
                device_id: meta.device,
                inode: meta.inode,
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
        |_, device| device,
    )
}

/// `scan` with the two things a test needs to control: how often progress is reported, and
/// which device a directory is on, given its name and real device (only used to decide
/// whether to enter it).
fn scan_with(
    root: &Path,
    opts: &ScanOptions,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(ScanProgress),
    progress_interval: Duration,
    device_of: fn(&OsStr, u64) -> u64,
) -> ScanResult {
    let mut b = Builder {
        nodes: Vec::new(),
        children_index: Vec::new(),
        links: LinkTable::default(),
        scanned_bytes: 0,
    };
    let mut errors = Vec::new();
    let mut complete = true;
    // Directories still to read, first in first out: level by level.
    let mut pending: VecDeque<(NodeId, PathBuf)> = VecDeque::new();
    let mut root_dev = 0;
    let root_name = root.file_name().unwrap_or_default();

    // The root is the one path the caller named explicitly, so a symlink there is resolved
    // (e.g. /tmp); symlinks found below it are never followed.
    match fs::metadata(root) {
        Ok(meta) => {
            let meta = EntryMeta::of(&meta);
            root_dev = meta.device;
            let id = b.push(None, root_name, &meta);
            if meta.kind == FileKind::Directory {
                pending.push_back((id, root.to_path_buf()));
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

    'dirs: while let Some((dir_id, dir_path)) = pending.pop_front() {
        if cancel.load(Ordering::Relaxed) {
            complete = false;
            break;
        }
        let listing = read_directory(&dir_path, cancel);
        if let Some(err) = &listing.failure {
            b.nodes[dir_id as usize].scan_status = status_of(err);
            errors.push(scan_error(dir_path.clone(), err));
            complete = false;
        }
        complete &= listing.entry_errors.is_empty();
        errors.extend(listing.entry_errors);
        for (seen, (name, meta)) in listing.entries.iter().enumerate() {
            if seen % CANCEL_INTERVAL == CANCEL_INTERVAL - 1 && cancel.load(Ordering::Relaxed) {
                complete = false;
                break 'dirs;
            }
            let id = b.push(Some(dir_id), name, meta);
            if meta.kind == FileKind::Directory
                && (opts.cross_volumes || device_of(name, meta.device) == root_dev)
            {
                pending.push_back((id, dir_path.join(name)));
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
        if listing.cancelled {
            complete = false;
            break;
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
            hard_links: b.links.finish(),
        },
        errors,
        complete,
    }
}
