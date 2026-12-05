//! Scan results on disk, one file per scan root, so a client does not have to rescan on
//! every launch. The file holds every file name under the root: it is written with mode 0600
//! and never leaves the machine.
//!
//! Layout (integers are LEB128 unless noted, byte strings are length-prefixed):
//!
//! ```text
//! magic[8] version:u32le complete:u8 scanned_at root_path node_count
//! node*   = parent+1 (0 = none) name flags logical allocated [mtime] [device inode]
//! linked_file_count linked_file* = link_count name_count first_name (name - previous name)*
//! error_count error* = path kind:u8 message
//! end[4] checksum:u64le
//! ```
//!
//! Node ids are not stored: a node's id is its position. `children_index` is rebuilt on load.
//! A linked file is one entry of `FileTree::hard_links`; its names are node ids.
//! The checksum is FNV-1a 64 over every byte before it. It catches accidental corruption (any
//! change confined to one byte always changes it); it is not a defence against tampering.
//! Any change to this layout must bump `VERSION`; a file with another version is ignored.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::StorageError;
use crate::model::{
    FileIdentity, FileKind, FileNode, FileTree, HardLinks, NodeId, ScanError, ScanStatus,
};

#[cfg(test)]
mod tests;

const MAGIC: [u8; 8] = *b"SHOUTSCN";
const VERSION: u32 = 3;
const END: [u8; 4] = *b"END\n";
const CHECKSUM_BYTES: u64 = 8;
/// Longest name, path or message accepted in either direction.
const MAX_BYTES: u64 = 1 << 20;
const IO_BUFFER: usize = 256 * 1024;
/// Smallest encodings, used to reject counts the file cannot possibly hold.
const MIN_NODE_BYTES: u64 = 5;
const MIN_ERROR_BYTES: u64 = 3;
const MIN_LINKED_FILE_BYTES: u64 = 3;

const HAS_MTIME: u8 = 1 << 4;
const MTIME_BEFORE_EPOCH: u8 = 1 << 5;
const HAS_IDENTITY: u8 = 1 << 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedScan {
    pub tree: FileTree,
    pub errors: Vec<ScanError>,
    pub complete: bool,
    pub scanned_at: SystemTime,
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV-1a 64: stable across builds, unlike the std hasher.
fn fnv1a(hash: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(hash, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Hashes what passes through: everything written, or the first `left` bytes read.
struct Hashed<T> {
    inner: T,
    hash: u64,
    left: u64,
}

impl<T> Hashed<T> {
    fn new(inner: T, left: u64) -> Self {
        Hashed {
            inner,
            hash: FNV_OFFSET,
            left,
        }
    }
}

impl<W: Write> Write for Hashed<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(buf)?;
        self.hash = fnv1a(self.hash, &buf[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl<R: Read> Read for Hashed<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buf)?;
        let hashed = (read as u64).min(self.left) as usize;
        self.hash = fnv1a(self.hash, &buf[..hashed]);
        self.left -= hashed as u64;
        Ok(read)
    }
}

/// Where the cache of `root` lives inside `dir`. The name is a hash of the root path.
pub fn file_path(dir: &Path, root: &Path) -> PathBuf {
    let hash = fnv1a(FNV_OFFSET, root.as_os_str().as_bytes());
    dir.join(format!("{hash:016x}.scan"))
}

/// Replaces the cache of `scan.tree.root_path` atomically. Refuses a tree it could not read
/// back exactly (see `check_tree`).
pub fn save(dir: &Path, scan: &CachedScan) -> Result<(), StorageError> {
    check_tree(&scan.tree).map_err(|why| StorageError::Corrupt(format!("scan tree: {why}")))?;
    fs::create_dir_all(dir)?;
    let path = file_path(dir, &scan.tree.root_path);
    let mut tmp = path.clone().into_os_string();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let written = write_file(&tmp, scan).and_then(|()| fs::rename(&tmp, &path));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    Ok(written?)
}

/// `Ok(None)` when there is no usable cache for `root`: no file, another format version, a
/// checksum that does not match, or content that does not decode to a consistent tree of
/// exactly that root.
pub fn load(dir: &Path, root: &Path) -> Result<Option<CachedScan>, StorageError> {
    let file = match File::open(file_path(dir, root)) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    let len = file.metadata()?.len();
    let hashed = Hashed::new(file, len.saturating_sub(CHECKSUM_BYTES));
    let mut reader = BufReader::with_capacity(IO_BUFFER, hashed);
    // `decode` reads to the end of the file, so by then every byte has been hashed.
    Ok(match decode(&mut reader, len, root) {
        Ok((scan, checksum)) if checksum == reader.get_ref().hash => Some(scan),
        _ => None,
    })
}

/// Deletes the cache of `root`. Not an error when there is none.
pub fn remove(dir: &Path, root: &Path) -> Result<(), StorageError> {
    match fs::remove_file(file_path(dir, root)) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err.into()),
        _ => Ok(()),
    }
}

/// Deletes what `dir` no longer needs and returns how many files went: caches whose recorded
/// root no longer exists, caches of another format version, and temp files a `save` left
/// behind. Only regular files named `*.scan` or `*.tmp` that start with the magic are
/// considered; anything else is left alone, and so is a cache whose header cannot be read or
/// whose root cannot be checked. Not to be run while a `save` into `dir` is in progress.
pub fn prune(dir: &Path) -> Result<usize, StorageError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(err) => return Err(err.into()),
    };
    let mut removed = 0;
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let is_tmp = match path.extension().and_then(|ext| ext.to_str()) {
            Some("tmp") => true,
            Some("scan") => false,
            _ => continue,
        };
        if !entry.file_type()?.is_file() || !is_stale(&path, is_tmp).unwrap_or(false) {
            continue;
        }
        match fs::remove_file(&path) {
            Ok(()) => removed += 1,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
    }
    Ok(removed)
}

/// Whether `prune` should delete this file. An error means it could not be identified.
fn is_stale(path: &Path, is_tmp: bool) -> io::Result<bool> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut magic = [0u8; 8];
    reader.read_exact(&mut magic)?;
    if magic != MAGIC {
        return Ok(false);
    }
    if is_tmp {
        return Ok(true);
    }
    let mut version = [0u8; 4];
    reader.read_exact(&mut version)?;
    if u32::from_le_bytes(version) != VERSION {
        return Ok(true);
    }
    let (_, _, root) = get_header(&mut reader)?;
    Ok(!root.try_exists()?)
}

/// The shape the scanner produces and `decode` rebuilds: ids are positions, node 0 is the
/// root and the only node without a parent, parents come before their children, and
/// `children_index` lists each node's children in id order, and `hard_links` describes the
/// nodes (`FileTree::check_hard_links`).
fn check_tree(tree: &FileTree) -> Result<(), &'static str> {
    let count = tree.nodes.len();
    if count == 0 || count > u32::MAX as usize || tree.root_id != 0 {
        return Err("the root must be node 0");
    }
    if tree.children_index.len() != count {
        return Err("children_index does not cover every node");
    }
    for (index, node) in tree.nodes.iter().enumerate() {
        if node.id as usize != index {
            return Err("a node id is not its position");
        }
        match node.parent_id {
            None if index == 0 => {}
            Some(parent) if (parent as usize) < index => {}
            _ => return Err("a parent does not come before its child"),
        }
    }
    let mut listed = 0;
    for (index, children) in tree.children_index.iter().enumerate() {
        listed += children.len();
        let ascending = children.windows(2).all(|pair| pair[0] < pair[1]);
        let own = children.iter().all(|&child| {
            tree.nodes
                .get(child as usize)
                .is_some_and(|node| node.parent_id == Some(index as NodeId))
        });
        if !ascending || !own {
            return Err("children_index does not match parent_id");
        }
    }
    if listed != count - 1 {
        return Err("children_index does not match parent_id");
    }
    tree.check_hard_links()
}

fn write_file(path: &Path, scan: &CachedScan) -> io::Result<()> {
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    // `mode` only applies when the file is created; a leftover temp file keeps its own.
    file.set_permissions(Permissions::from_mode(0o600))?;
    let mut writer = BufWriter::with_capacity(IO_BUFFER, Hashed::new(file, 0));
    encode(&mut writer, scan)?;
    let Hashed {
        inner: mut file,
        hash,
        ..
    } = writer.into_inner().map_err(|err| err.into_error())?;
    file.write_all(&hash.to_le_bytes())?;
    file.sync_all()
}

// --- encoding ---

fn invalid(why: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

fn put_uint(w: &mut impl Write, mut value: u64) -> io::Result<()> {
    let mut buf = [0u8; 10];
    let mut len = 0;
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            buf[len] = byte;
            return w.write_all(&buf[..=len]);
        }
        buf[len] = byte | 0x80;
        len += 1;
    }
}

fn put_bytes(w: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err(invalid("a name, path or message is too long"));
    }
    put_uint(w, bytes.len() as u64)?;
    w.write_all(bytes)
}

/// (before the epoch, distance from the epoch).
fn time_parts(time: SystemTime) -> (bool, Duration) {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => (false, after),
        Err(err) => (true, err.duration()),
    }
}

fn put_duration(w: &mut impl Write, duration: Duration) -> io::Result<()> {
    put_uint(w, duration.as_secs())?;
    put_uint(w, u64::from(duration.subsec_nanos()))
}

fn kind_code(kind: FileKind) -> u8 {
    match kind {
        FileKind::File => 0,
        FileKind::Directory => 1,
        FileKind::Symlink => 2,
        FileKind::Other => 3,
    }
}

fn status_code(status: ScanStatus) -> u8 {
    match status {
        ScanStatus::Ok => 0,
        ScanStatus::PermissionDenied => 1,
        ScanStatus::Error => 2,
    }
}

fn encode(w: &mut impl Write, scan: &CachedScan) -> io::Result<()> {
    w.write_all(&MAGIC)?;
    w.write_all(&VERSION.to_le_bytes())?;
    w.write_all(&[u8::from(scan.complete)])?;
    let (before, distance) = time_parts(scan.scanned_at);
    w.write_all(&[u8::from(before)])?;
    put_duration(w, distance)?;
    put_bytes(w, scan.tree.root_path.as_os_str().as_bytes())?;

    put_uint(w, scan.tree.nodes.len() as u64)?;
    for node in &scan.tree.nodes {
        put_uint(w, node.parent_id.map_or(0, |parent| u64::from(parent) + 1))?;
        put_bytes(w, node.name.as_bytes())?;
        let mtime = node.modified_at.map(time_parts);
        let mut flags = kind_code(node.kind) | status_code(node.scan_status) << 2;
        if let Some((before, _)) = mtime {
            flags |= HAS_MTIME | if before { MTIME_BEFORE_EPOCH } else { 0 };
        }
        if node.identity.is_some() {
            flags |= HAS_IDENTITY;
        }
        w.write_all(&[flags])?;
        put_uint(w, node.logical_size)?;
        put_uint(w, node.allocated_size)?;
        if let Some((_, distance)) = mtime {
            put_duration(w, distance)?;
        }
        if let Some(identity) = node.identity {
            put_uint(w, identity.device_id)?;
            put_uint(w, identity.inode)?;
        }
    }

    put_uint(w, scan.tree.hard_links.len() as u64)?;
    for file in scan.tree.hard_links.iter() {
        put_uint(w, file.link_count)?;
        put_uint(w, file.names.len() as u64)?;
        let mut previous = 0;
        for &name in file.names {
            // Names ascend (`check_tree`), so the differences are small and never negative.
            put_uint(w, u64::from(name.wrapping_sub(previous)))?;
            previous = name;
        }
    }

    put_uint(w, scan.errors.len() as u64)?;
    for error in &scan.errors {
        put_bytes(w, error.path.as_os_str().as_bytes())?;
        w.write_all(&[status_code(error.kind)])?;
        put_bytes(w, error.message.as_bytes())?;
    }
    w.write_all(&END)
}

// --- decoding: every value is checked, nothing is allocated on the file's say-so alone ---

fn get_byte(r: &mut impl Read) -> io::Result<u8> {
    let mut byte = [0u8; 1];
    r.read_exact(&mut byte)?;
    Ok(byte[0])
}

fn get_uint(r: &mut impl Read) -> io::Result<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = get_byte(r)?;
        let bits = u64::from(byte & 0x7f);
        if shift == 63 && bits > 1 {
            break;
        }
        value |= bits << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(invalid("integer too long"))
}

fn get_bytes(r: &mut impl Read) -> io::Result<Vec<u8>> {
    let len = get_uint(r)?;
    if len > MAX_BYTES {
        return Err(invalid("length out of range"));
    }
    let mut bytes = vec![0u8; len as usize];
    r.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn get_time(r: &mut impl Read, before: bool) -> io::Result<SystemTime> {
    let secs = get_uint(r)?;
    let nanos = get_uint(r)?;
    if nanos >= 1_000_000_000 {
        return Err(invalid("nanoseconds out of range"));
    }
    let distance = Duration::new(secs, nanos as u32);
    let time = if before {
        UNIX_EPOCH.checked_sub(distance)
    } else {
        UNIX_EPOCH.checked_add(distance)
    };
    time.ok_or_else(|| invalid("time out of range"))
}

fn get_bool(r: &mut impl Read) -> io::Result<bool> {
    match get_byte(r)? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(invalid("not a boolean")),
    }
}

fn get_status(code: u8) -> io::Result<ScanStatus> {
    match code {
        0 => Ok(ScanStatus::Ok),
        1 => Ok(ScanStatus::PermissionDenied),
        2 => Ok(ScanStatus::Error),
        _ => Err(invalid("unknown scan status")),
    }
}

/// A count of records of at least `min_bytes` each, in a file of `file_len` bytes.
fn get_count(r: &mut impl Read, file_len: u64, min_bytes: u64) -> io::Result<usize> {
    let count = get_uint(r)?;
    if count > file_len / min_bytes || count > u64::from(u32::MAX) {
        return Err(invalid("count larger than the file"));
    }
    Ok(count as usize)
}

/// What follows the magic and version: (complete, scanned_at, root_path).
fn get_header(r: &mut impl Read) -> io::Result<(bool, SystemTime, PathBuf)> {
    let complete = get_bool(r)?;
    let before = get_bool(r)?;
    let scanned_at = get_time(r, before)?;
    let root_path = PathBuf::from(OsString::from_vec(get_bytes(r)?));
    Ok((complete, scanned_at, root_path))
}

/// The scan and the checksum stored after it; the caller compares that with what it read.
fn decode(r: &mut impl Read, file_len: u64, root: &Path) -> io::Result<(CachedScan, u64)> {
    let mut magic = [0u8; 8];
    r.read_exact(&mut magic)?;
    let mut version = [0u8; 4];
    r.read_exact(&mut version)?;
    if magic != MAGIC || u32::from_le_bytes(version) != VERSION {
        return Err(invalid("not a scan cache of this version"));
    }
    let (complete, scanned_at, root_path) = get_header(r)?;
    if root_path != root {
        return Err(invalid("cache of another root"));
    }

    let count = get_count(r, file_len, MIN_NODE_BYTES)?;
    if count == 0 {
        return Err(invalid("no root node"));
    }
    let mut nodes = Vec::with_capacity(count);
    let mut children_index = vec![Vec::new(); count];
    for index in 0..count {
        // Stored as parent + 1; only the root (node 0) has none, and a parent always comes
        // first, so walking up `parent_id` terminates.
        let parent_id = match get_uint(r)? {
            0 if index == 0 => None,
            parent if parent >= 1 && parent <= index as u64 => Some((parent - 1) as NodeId),
            _ => return Err(invalid("parent id out of range")),
        };
        let name = OsString::from_vec(get_bytes(r)?);
        let flags = get_byte(r)?;
        if flags & 0x80 != 0 || (flags & MTIME_BEFORE_EPOCH != 0 && flags & HAS_MTIME == 0) {
            return Err(invalid("unknown node flags"));
        }
        let kind = match flags & 0b11 {
            0 => FileKind::File,
            1 => FileKind::Directory,
            2 => FileKind::Symlink,
            _ => FileKind::Other,
        };
        let scan_status = get_status(flags >> 2 & 0b11)?;
        let logical_size = get_uint(r)?;
        let allocated_size = get_uint(r)?;
        let modified_at = if flags & HAS_MTIME != 0 {
            Some(get_time(r, flags & MTIME_BEFORE_EPOCH != 0)?)
        } else {
            None
        };
        let identity = if flags & HAS_IDENTITY != 0 {
            Some(FileIdentity {
                device_id: get_uint(r)?,
                inode: get_uint(r)?,
            })
        } else {
            None
        };
        if let Some(parent) = parent_id {
            children_index[parent as usize].push(index as NodeId);
        }
        nodes.push(FileNode {
            id: index as NodeId,
            parent_id,
            name,
            kind,
            logical_size,
            allocated_size,
            modified_at,
            identity,
            scan_status,
        });
    }

    let mut hard_links = HardLinks::default();
    let mut names = Vec::new();
    for _ in 0..get_count(r, file_len, MIN_LINKED_FILE_BYTES)? {
        let link_count = get_uint(r)?;
        let name_count = get_count(r, file_len, 1)?;
        names.clear();
        let mut previous = 0u64;
        for _ in 0..name_count {
            previous = previous
                .checked_add(get_uint(r)?)
                .filter(|&name| name < count as u64)
                .ok_or_else(|| invalid("hard link name out of range"))?;
            names.push(previous as NodeId);
        }
        if link_count > u64::from(u32::MAX) {
            return Err(invalid("link count out of range"));
        }
        hard_links.push(link_count, &names);
    }

    let error_count = get_count(r, file_len, MIN_ERROR_BYTES)?;
    let mut errors = Vec::with_capacity(error_count);
    for _ in 0..error_count {
        let path = PathBuf::from(OsString::from_vec(get_bytes(r)?));
        let kind = get_status(get_byte(r)?)?;
        let message =
            String::from_utf8(get_bytes(r)?).map_err(|_| invalid("message is not UTF-8"))?;
        errors.push(ScanError {
            path,
            kind,
            message,
        });
    }

    let mut end = [0u8; 4];
    r.read_exact(&mut end)?;
    let mut checksum = [0u8; CHECKSUM_BYTES as usize];
    r.read_exact(&mut checksum)?;
    if end != END || r.read(&mut [0u8; 1])? != 0 {
        return Err(invalid("missing end marker or trailing bytes"));
    }
    let tree = FileTree {
        nodes,
        root_id: 0,
        root_path,
        children_index,
        hard_links,
    };
    tree.check_hard_links().map_err(invalid)?;
    let scan = CachedScan {
        tree,
        errors,
        complete,
        scanned_at,
    };
    Ok((scan, u64::from_le_bytes(checksum)))
}
