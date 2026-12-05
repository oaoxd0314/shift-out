//! Walks a directory tree and builds a [`FileTree`] from the metadata of every entry.
//!
//! Several threads read directories; one thread, the caller's, builds the tree. The tree
//! depends only on what is on disk, never on the order in which the file system lists a
//! directory or in which the threads finish:
//!
//! - The entries of a directory are sorted by name, byte by byte, before they become nodes.
//! - Directories are built level by level: all directories of one depth, in id order, before
//!   any directory below them. A directory's children get consecutive ids.
//! - The builder takes the directories in exactly that order. A directory that was read
//!   early waits until the ones before it are built.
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
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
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
/// The clock for the progress interval is read once per this many entries.
const CLOCK_INTERVAL: u32 = 256;
/// How long the builder waits for a directory before it looks at the cancel flag again.
const CANCEL_POLL: Duration = Duration::from_millis(20);
/// At most this many directories are handed to the readers and not yet built.
const READ_AHEAD_DIRS: usize = 256;
/// No further directory is handed out while this many entries are waiting to be built, or
/// are expected in the directories handed out behind the one the builder needs next.
const READ_AHEAD_ENTRIES: usize = 1 << 17;
/// The default never uses more reader threads than this, however many cores there are:
/// nothing above it has been measured.
const MAX_DEFAULT_THREADS: usize = 16;

#[derive(Debug, Clone, Default)]
pub struct ScanOptions {
    pub cross_volumes: bool,
    /// How many threads read directories. 0 means [`default_threads`]. The tree is the same
    /// for every value; only the time differs.
    pub threads: usize,
}

/// The number of reader threads a scan uses when `ScanOptions::threads` is 0: one per
/// available core, at most 16. On the machine the scanner was measured on (11 cores), a tree
/// too large for the kernel's cache of file metadata, which is what a home directory is,
/// scans faster with every thread added up to the number of cores; a small tree is fastest
/// with 4 to 8 and only slightly slower with all of them (numbers in `spec/architecture.md`).
pub fn default_threads() -> usize {
    let cores = std::thread::available_parallelism().map_or(1, |cores| cores.get());
    cores.min(MAX_DEFAULT_THREADS)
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
    /// For a directory: how many entries it probably has, known before it is read. APFS and
    /// HFS+ report a directory's link count as its number of entries plus 2. Where the count
    /// says less (only the subdirectories, on many other file systems), this is too low and
    /// the limit on directories read ahead is the one that holds.
    fn expected_entries(&self) -> usize {
        usize::try_from(self.link_count.saturating_sub(2)).unwrap_or(usize::MAX)
    }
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

/// Everything one directory holds, as read from the file system. Plain data, so it can be
/// handed from the thread that read it to the thread that builds the tree.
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
/// the only place that asks the file system about the entries of a directory, and it keeps
/// one directory open at a time. A directory that is gone, and entries that vanish while it
/// is read, are left out without an error.
fn read_directory(path: &Path, cancel: &AtomicBool) -> DirListing {
    let mut listing = DirListing::default();
    if cancel.load(Ordering::Relaxed) {
        listing.cancelled = true;
        return listing;
    }
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        // Vanished between lstat and read_dir.
        Err(err) if err.kind() == io::ErrorKind::NotFound => return listing,
        Err(err) => {
            listing.failure = Some(err);
            return listing;
        }
    };
    // One buffer holds the path of whichever entry is being looked at: its name is pushed
    // for the lookup and popped again. The name itself is the entry's only allocation; it
    // ends up in the tree.
    let mut entry_path = path.to_path_buf();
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
        let name = entry.file_name();
        entry_path.push(&name);
        match fs::symlink_metadata(&entry_path) {
            Ok(meta) => listing.entries.push((name, EntryMeta::of(&meta))),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => listing
                .entry_errors
                .push(scan_error(entry_path.clone(), &err)),
        }
        entry_path.pop();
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

/// What a test may set differently from a real scan.
#[derive(Clone, Copy)]
struct Tuning {
    progress_interval: Duration,
    /// Which device a directory is on, given its name and real device. Only used to decide
    /// whether to enter it.
    device_of: fn(&OsStr, u64) -> u64,
    read_ahead_dirs: usize,
    read_ahead_entries: usize,
}

impl Default for Tuning {
    fn default() -> Self {
        Tuning {
            progress_interval: PROGRESS_INTERVAL,
            device_of: |_, device| device,
            read_ahead_dirs: READ_AHEAD_DIRS,
            read_ahead_entries: READ_AHEAD_ENTRIES,
        }
    }
}

/// How much was read ahead of the builder at most, for the tests of the bounds.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct ReadAhead {
    /// Directories handed to the readers and not yet built.
    dirs: usize,
    /// Entries read and not yet built.
    entries: usize,
}

/// The one owner of the tree while it grows. Runs on the thread that called `scan`.
struct Builder<'a> {
    root: &'a Path,
    nodes: Vec<FileNode>,
    children_index: Vec<Vec<NodeId>>,
    links: LinkTable,
    scanned_bytes: u64,
    errors: Vec<ScanError>,
    complete: bool,
    /// Directories still to hand to the readers, each with its expected number of entries;
    /// first in first out: level by level. Their paths are built when they are handed out.
    pending: VecDeque<(NodeId, usize)>,
    root_dev: u64,
    cross_volumes: bool,
    tuning: Tuning,
    cancel: &'a AtomicBool,
    last_progress: Instant,
    /// Entries to add before the clock is read again.
    until_clock: u32,
}

impl Builder<'_> {
    fn push(&mut self, parent_id: Option<NodeId>, name: OsString, meta: &EntryMeta) -> NodeId {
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
            name,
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

    /// The full path of a node. Nodes do not keep theirs: a path is built for a directory
    /// that is handed to a reader, for an error and for a progress report, not per entry.
    fn path_of(&self, id: NodeId) -> PathBuf {
        let ancestors = |id: NodeId| {
            std::iter::successors(Some(id), |&id| self.nodes[id as usize].parent_id)
                .take_while(|&id| id != 0)
        };
        let names: usize = ancestors(id)
            .map(|id| self.nodes[id as usize].name.len() + 1)
            .sum();
        let mut below: Vec<NodeId> = ancestors(id).collect();
        below.reverse();
        let mut path = PathBuf::with_capacity(self.root.as_os_str().len() + names);
        path.push(self.root);
        for id in below {
            path.push(&self.nodes[id as usize].name);
        }
        path
    }

    fn progress(&self, current_dir: NodeId) -> ScanProgress {
        ScanProgress {
            scanned_entries: self.nodes.len() as u64,
            scanned_bytes: self.scanned_bytes,
            current_dir: self.path_of(current_dir),
        }
    }

    /// Adds what was read of the directory `dir_id` to the tree. False when the scan was
    /// cancelled; the entries added until then stay.
    fn build(
        &mut self,
        dir_id: NodeId,
        listing: DirListing,
        on_progress: &mut dyn FnMut(ScanProgress),
    ) -> bool {
        if let Some(err) = &listing.failure {
            self.nodes[dir_id as usize].scan_status = status_of(err);
            self.errors.push(scan_error(self.path_of(dir_id), err));
            self.complete = false;
        }
        self.complete &= listing.entry_errors.is_empty();
        self.errors.extend(listing.entry_errors);
        for (seen, (name, meta)) in listing.entries.into_iter().enumerate() {
            if seen % CANCEL_INTERVAL == CANCEL_INTERVAL - 1 && self.cancel.load(Ordering::Relaxed)
            {
                return false;
            }
            let enter = meta.kind == FileKind::Directory
                && (self.cross_volumes
                    || (self.tuning.device_of)(&name, meta.device) == self.root_dev);
            // The name moves into the node: it is not copied.
            let id = self.push(Some(dir_id), name, &meta);
            if enter {
                self.pending.push_back((id, meta.expected_entries()));
            }
            // The clock is read for the first entry of the scan and then once per
            // `CLOCK_INTERVAL` entries, not for every entry.
            if self.until_clock == 0 {
                self.until_clock = CLOCK_INTERVAL;
                if self.last_progress.elapsed() >= self.tuning.progress_interval {
                    self.last_progress = Instant::now();
                    on_progress(self.progress(dir_id));
                }
            }
            self.until_clock -= 1;
        }
        !listing.cancelled
    }
}

pub fn scan(
    root: &Path,
    opts: &ScanOptions,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(ScanProgress),
) -> ScanResult {
    scan_with(root, opts, cancel, on_progress, Tuning::default()).0
}

/// `scan` with the things a test needs to control, and with how far the readers got ahead.
fn scan_with(
    root: &Path,
    opts: &ScanOptions,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(ScanProgress),
    tuning: Tuning,
) -> (ScanResult, ReadAhead) {
    let mut b = Builder {
        root,
        nodes: Vec::new(),
        children_index: Vec::new(),
        links: LinkTable::default(),
        scanned_bytes: 0,
        errors: Vec::new(),
        complete: true,
        pending: VecDeque::new(),
        root_dev: 0,
        cross_volumes: opts.cross_volumes,
        tuning,
        cancel,
        last_progress: Instant::now(),
        until_clock: 0,
    };
    let root_name = root.file_name().unwrap_or_default();

    // The root is the one path the caller named explicitly, so a symlink there is resolved
    // (e.g. /tmp); symlinks found below it are never followed.
    match fs::metadata(root) {
        Ok(meta) => {
            let meta = EntryMeta::of(&meta);
            b.root_dev = meta.device;
            let id = b.push(None, root_name.to_os_string(), &meta);
            if meta.kind == FileKind::Directory {
                b.pending.push_back((id, meta.expected_entries()));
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
            b.errors.push(scan_error(root.to_path_buf(), &err));
            b.complete = false;
        }
    }

    let threads = match opts.threads {
        0 => default_threads(),
        threads => threads,
    };
    let mut current_dir: NodeId = 0;
    let mut read_ahead = ReadAhead::default();

    // The readers end with the scope: when this closure returns, the job channel closes and
    // every reader leaves its loop; a reader in the middle of a directory sees the cancel
    // flag within `CANCEL_INTERVAL` entries. `scan` returns only after all of them are gone.
    // Jobs and results carry the position of the directory in the build order.
    let (job_tx, job_rx) = mpsc::channel::<(u64, PathBuf)>();
    let job_rx = Mutex::new(job_rx);
    let (done_tx, done_rx) = mpsc::channel::<(u64, DirListing)>();
    std::thread::scope(|scope| {
        // Owned by this closure, so that leaving it closes the job channel.
        let (job_tx, done_tx) = (job_tx, done_tx);
        if b.pending.is_empty() {
            return;
        }
        for _ in 0..threads {
            let (job_rx, done_tx) = (&job_rx, done_tx.clone());
            scope.spawn(move || {
                loop {
                    // The lock is held while waiting for a job: one reader waits on the
                    // channel, the others on the lock.
                    let job = match job_rx.lock() {
                        Ok(jobs) => jobs.recv(),
                        Err(_) => break,
                    };
                    let Ok((position, path)) = job else { break };
                    let listing = read_directory(&path, cancel);
                    if done_tx.send((position, listing)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(done_tx);

        // Handed to the readers and not yet built, in build order, each with its expected
        // number of entries; `expected` is their sum.
        let mut handed_out: VecDeque<(NodeId, usize)> = VecDeque::new();
        let mut expected = 0usize;
        // Read, and waiting for the directories before them to be built.
        let mut read: HashMap<u64, DirListing> = HashMap::new();
        let mut read_entries = 0;
        let (mut next_job, mut next_built) = (0u64, 0u64);
        loop {
            // Take in what the readers finished meanwhile, so the count is current.
            for (position, listing) in done_rx.try_iter() {
                read_entries += listing.entries.len();
                read.insert(position, listing);
            }
            read_ahead.entries = read_ahead.entries.max(read_entries);
            // Backpressure: the readers get no further directory while enough is waiting or
            // on its way. The directory the builder needs next is not read-ahead, so its
            // size does not count: a huge directory does not keep the other readers idle.
            let next_needed = handed_out.front().map_or(0, |&(_, entries)| entries);
            while handed_out.len() < tuning.read_ahead_dirs
                && read_entries < tuning.read_ahead_entries
                && expected.saturating_sub(next_needed) < tuning.read_ahead_entries
                && let Some((dir_id, entries)) = b.pending.pop_front()
            {
                if job_tx.send((next_job, b.path_of(dir_id))).is_err() {
                    break;
                }
                next_job += 1;
                expected = expected.saturating_add(entries);
                handed_out.push_back((dir_id, entries));
            }
            read_ahead.dirs = read_ahead.dirs.max(handed_out.len());
            let Some((dir_id, entries)) = handed_out.pop_front() else {
                break;
            };
            expected = expected.saturating_sub(entries);

            // Wait for exactly the next directory in build order.
            let listing = loop {
                if cancel.load(Ordering::Relaxed) {
                    break None;
                }
                if let Some(listing) = read.remove(&next_built) {
                    break Some(listing);
                }
                match done_rx.recv_timeout(CANCEL_POLL) {
                    Ok((position, listing)) => {
                        read_entries += listing.entries.len();
                        read_ahead.entries = read_ahead.entries.max(read_entries);
                        read.insert(position, listing);
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        // A slow directory: keep the caller informed while waiting.
                        if b.last_progress.elapsed() >= tuning.progress_interval {
                            b.last_progress = Instant::now();
                            on_progress(b.progress(dir_id));
                        }
                    }
                    // Every reader is gone, which only a panic in one of them does; the
                    // scope passes the panic on.
                    Err(RecvTimeoutError::Disconnected) => break None,
                }
            };
            let Some(listing) = listing else {
                b.complete = false;
                break;
            };
            next_built += 1;
            read_entries -= listing.entries.len();
            if !b.build(dir_id, listing, on_progress) {
                b.complete = false;
                break;
            }
            current_dir = dir_id;
        }
    });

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

    on_progress(b.progress(current_dir));

    let result = ScanResult {
        tree: FileTree {
            nodes: b.nodes,
            root_id: 0,
            root_path: root.to_path_buf(),
            children_index: b.children_index,
            hard_links: b.links.finish(),
        },
        errors: b.errors,
        complete: b.complete,
    };
    (result, read_ahead)
}
