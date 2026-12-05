use std::ffi::OsStr;
use std::ops::Range;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub type NodeId = u32;
pub type RuleId = String;
pub type CleanupPlanId = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileKind {
    File,
    Directory,
    Symlink,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileIdentity {
    pub device_id: u64,
    pub inode: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScanStatus {
    Ok,
    PermissionDenied,
    Error,
}

/// What is known about one entry, apart from its name and its place in the tree. This is what
/// a node is built from ([`FileTreeBuilder::push`]) and what [`NodeRef::meta`] hands back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeMeta {
    pub kind: FileKind,
    /// For directories: aggregated total of the subtree.
    pub logical_size: u64,
    /// For directories: aggregated total of the subtree.
    pub allocated_size: u64,
    pub modified_at: Option<SystemTime>,
    pub identity: Option<FileIdentity>,
    pub scan_status: ScanStatus,
}

impl NodeMeta {
    /// An entry of this kind with nothing else known: 0 bytes, no time, no identity, read
    /// without an error.
    pub fn new(kind: FileKind) -> NodeMeta {
        NodeMeta {
            kind,
            logical_size: 0,
            allocated_size: 0,
            modified_at: None,
            identity: None,
            scan_status: ScanStatus::Ok,
        }
    }
}

/// One node as the tree stores it: 56 bytes (`model_stored_node_is_56_bytes`).
///
/// What a node does not store, and where it is instead:
/// - its id: the position in `FileTree::nodes`;
/// - its name: bytes in `FileTree::names`, from `name_start` to the next node's `name_start`
///   (names are appended in id order);
/// - its children: the ids `first_child .. first_child + child_count`, because the children
///   of a node have consecutive ids;
/// - the device half of its identity: `FileTree::devices`, one entry per run of nodes on the
///   same device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StoredNode {
    logical_size: u64,
    allocated_size: u64,
    /// Meaningful when `flags` has `HAS_IDENTITY`.
    inode: u64,
    /// Whole seconds since the Unix epoch, rounded down: negative before 1970.
    mtime_secs: i64,
    /// Nanoseconds after `mtime_secs`, below 1,000,000,000; `NO_MTIME` when the modification
    /// time is not known.
    mtime_nanos: u32,
    /// `NO_PARENT` for the root.
    parent: u32,
    /// 0 when `child_count` is 0.
    first_child: u32,
    child_count: u32,
    /// The low 32 bits of the position of the name in `FileTree::names`.
    name_start_low: u32,
    /// The bits above them: names may fill up to 2^40 bytes.
    name_start_high: u8,
    /// Bits 0-1 the kind, bits 2-3 the scan status, bit 4 `HAS_IDENTITY`.
    flags: u8,
}

const NO_PARENT: u32 = u32::MAX;
const NO_MTIME: u32 = u32::MAX;
const HAS_IDENTITY: u8 = 1 << 4;
/// Name bytes a tree can hold: what `name_start_low` and `name_start_high` can address.
const MAX_NAME_BYTES: usize = (1 << 40) - 1;

fn kind_bits(kind: FileKind) -> u8 {
    match kind {
        FileKind::File => 0,
        FileKind::Directory => 1,
        FileKind::Symlink => 2,
        FileKind::Other => 3,
    }
}

fn status_bits(status: ScanStatus) -> u8 {
    match status {
        ScanStatus::Ok => 0,
        ScanStatus::PermissionDenied => 1,
        ScanStatus::Error => 2,
    }
}

/// A time as (whole seconds since the epoch rounded down, nanoseconds after them), which is
/// how Unix keeps it, so every time a Unix file system reports is kept exactly, before 1970
/// too. `NO_MTIME` in the second half stands for no time; a time outside what an `i64` of
/// seconds holds, which no Unix `SystemTime` is, is stored as no time.
fn pack_time(time: Option<SystemTime>) -> (i64, u32) {
    let packed = time.and_then(|time| match time.duration_since(UNIX_EPOCH) {
        Ok(after) => Some((i64::try_from(after.as_secs()).ok()?, after.subsec_nanos())),
        Err(err) => {
            let before = err.duration();
            let whole = 0i64.checked_sub_unsigned(before.as_secs())?;
            match before.subsec_nanos() {
                0 => Some((whole, 0)),
                nanos => Some((whole.checked_sub(1)?, 1_000_000_000 - nanos)),
            }
        }
    });
    packed.unwrap_or((0, NO_MTIME))
}

fn unpack_time(secs: i64, nanos: u32) -> Option<SystemTime> {
    if nanos == NO_MTIME {
        return None;
    }
    match u64::try_from(secs) {
        Ok(secs) => UNIX_EPOCH.checked_add(Duration::new(secs, nanos)),
        Err(_) => UNIX_EPOCH
            .checked_sub(Duration::from_secs(secs.unsigned_abs()))?
            .checked_add(Duration::new(0, nanos)),
    }
}

/// The scanned entries as a tree. Node ids are positions: the root is node 0 and a tree of
/// `n` nodes has the ids `0..n`.
///
/// What always holds, because [`FileTreeBuilder`] is the only way to make a tree:
/// - there is a root, it is node 0 and the only node without a parent;
/// - a parent has a smaller id than each of its children;
/// - the children of a node have consecutive ids.
///
/// The order of the children of a node is the order they were pushed in. The scanner pushes
/// them sorted by name, byte by byte, and level by level; neither is checked here.
///
/// The storage is private. Everything is read through [`FileTree::node`] and the methods
/// next to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTree {
    nodes: Vec<StoredNode>,
    /// The names of all nodes, one after the other in id order, as raw bytes.
    names: Vec<u8>,
    /// Which device the nodes with an identity are on: (first node, device) for every run of
    /// such nodes on the same device, ascending by node. A tree that is on one device has
    /// one entry; each mount point in it adds two, and a scan across volumes about two per
    /// directory that is on another volume.
    devices: Vec<(NodeId, u64)>,
    /// Always 0.
    pub root_id: NodeId,
    /// Absolute path of the root node. The root node's `name` is not used for path building.
    pub root_path: PathBuf,
    /// Every file of this tree that has more than one hard link.
    pub hard_links: HardLinks,
}

/// One node of a [`FileTree`]: a view, cheap to copy, that reads the tree's storage.
#[derive(Clone, Copy)]
pub struct NodeRef<'a> {
    tree: &'a FileTree,
    id: NodeId,
}

impl<'a> NodeRef<'a> {
    fn stored(self) -> &'a StoredNode {
        &self.tree.nodes[self.id as usize]
    }

    pub fn id(self) -> NodeId {
        self.id
    }

    /// `None` for the root only.
    pub fn parent_id(self) -> Option<NodeId> {
        match self.stored().parent {
            NO_PARENT => None,
            parent => Some(parent),
        }
    }

    /// The name exactly as the file system gave it; it need not be UTF-8.
    pub fn name(self) -> &'a OsStr {
        let tree = self.tree;
        let start = tree.name_start(self.id as usize);
        let end = match self.id as usize + 1 {
            next if next < tree.nodes.len() => tree.name_start(next),
            _ => tree.names.len(),
        };
        OsStr::from_bytes(&tree.names[start..end])
    }

    pub fn kind(self) -> FileKind {
        match self.stored().flags & 0b11 {
            0 => FileKind::File,
            1 => FileKind::Directory,
            2 => FileKind::Symlink,
            _ => FileKind::Other,
        }
    }

    /// For directories: aggregated total of the subtree.
    pub fn logical_size(self) -> u64 {
        self.stored().logical_size
    }

    /// For directories: aggregated total of the subtree.
    pub fn allocated_size(self) -> u64 {
        self.stored().allocated_size
    }

    pub fn modified_at(self) -> Option<SystemTime> {
        let stored = self.stored();
        unpack_time(stored.mtime_secs, stored.mtime_nanos)
    }

    pub fn identity(self) -> Option<FileIdentity> {
        let stored = self.stored();
        if stored.flags & HAS_IDENTITY == 0 {
            return None;
        }
        let devices = &self.tree.devices;
        // The run this node is in: the last one that starts at or before it.
        let run = match devices.len() {
            1 => 0,
            _ => devices.partition_point(|&(first, _)| first <= self.id) - 1,
        };
        Some(FileIdentity {
            device_id: devices[run].1,
            inode: stored.inode,
        })
    }

    pub fn scan_status(self) -> ScanStatus {
        match self.stored().flags >> 2 & 0b11 {
            0 => ScanStatus::Ok,
            1 => ScanStatus::PermissionDenied,
            _ => ScanStatus::Error,
        }
    }

    /// Everything but the name and the place in the tree, as one value.
    pub fn meta(self) -> NodeMeta {
        NodeMeta {
            kind: self.kind(),
            logical_size: self.logical_size(),
            allocated_size: self.allocated_size(),
            modified_at: self.modified_at(),
            identity: self.identity(),
            scan_status: self.scan_status(),
        }
    }
}

impl std::fmt::Debug for NodeRef<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Node")
            .field("id", &self.id())
            .field("parent_id", &self.parent_id())
            .field("name", &self.name())
            .field("meta", &self.meta())
            .finish()
    }
}

/// Two nodes are equal when they say the same: id, parent, name and [`NodeMeta`]. They may
/// be nodes of different trees.
impl PartialEq for NodeRef<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id()
            && self.parent_id() == other.parent_id()
            && self.name() == other.name()
            && self.meta() == other.meta()
    }
}

impl Eq for NodeRef<'_> {}

/// The files with more than one hard link, and the names each has in the tree.
///
/// A file with several names is one set of bytes. The tree counts it once: the name with the
/// smallest node id (the first one in `names`) carries the file's sizes, every other name is
/// a node of 0 bytes. The scanner gives ids in an order that depends only on the directory
/// tree's content (see `scanner`), so which name carries is the same on every scan.
///
/// Stored flat, because a package manager's content store can hold millions of such files:
/// 12 bytes per file plus 4 bytes per name seen. The file's identity and sizes are not
/// repeated here; they are those of the carrying node.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HardLinks {
    /// Ascending by carrying node id.
    files: Vec<LinkedFile>,
    /// The names of all files, one file after the other; ascending within a file.
    names: Vec<NodeId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LinkedFile {
    link_count: u32,
    first_name: u32,
    name_count: u32,
}

/// One file with more than one hard link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkedNames<'a> {
    /// How many names the file system says the file has, including names outside the scanned
    /// root. Always more than 1.
    pub link_count: u64,
    /// The nodes that are names of this file, ascending; never empty. The first one carries
    /// the file's sizes.
    pub names: &'a [NodeId],
}

impl HardLinks {
    /// Number of files with more than one hard link.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Gives back the memory the table holds beyond what its files need.
    pub fn shrink_to_fit(&mut self) {
        self.files.shrink_to_fit();
        self.names.shrink_to_fit();
    }

    /// The bytes of heap memory the table holds.
    pub fn heap_bytes(&self) -> usize {
        self.files.capacity() * size_of::<LinkedFile>()
            + self.names.capacity() * size_of::<NodeId>()
    }

    pub fn iter(&self) -> impl Iterator<Item = LinkedNames<'_>> {
        self.files.iter().map(|file| LinkedNames {
            link_count: u64::from(file.link_count),
            names: &self.names
                [file.first_name as usize..(file.first_name + file.name_count) as usize],
        })
    }

    /// Appends one file. `names` must be ascending and not empty, and files must be added in
    /// ascending order of their first name; [`FileTree::check_hard_links`] verifies both.
    pub fn push(&mut self, link_count: u64, names: &[NodeId]) {
        self.files.push(LinkedFile {
            link_count: u32::try_from(link_count).unwrap_or(u32::MAX),
            first_name: self.names.len() as u32,
            name_count: names.len() as u32,
        });
        self.names.extend_from_slice(names);
    }
}

impl FileTree {
    fn name_start(&self, index: usize) -> usize {
        let node = &self.nodes[index];
        (usize::from(node.name_start_high) << 32) | node.name_start_low as usize
    }

    /// How many nodes the tree has; never 0.
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// The node `id`. Panics when there is no such node.
    pub fn node(&self, id: NodeId) -> NodeRef<'_> {
        assert!((id as usize) < self.nodes.len(), "no node {id}");
        NodeRef { tree: self, id }
    }

    /// The node `id`, if there is one.
    pub fn get(&self, id: NodeId) -> Option<NodeRef<'_>> {
        ((id as usize) < self.nodes.len()).then_some(NodeRef { tree: self, id })
    }

    /// Every node, in id order.
    pub fn nodes(&self) -> impl DoubleEndedIterator<Item = NodeRef<'_>> + ExactSizeIterator {
        (0..self.nodes.len() as NodeId).map(|id| NodeRef { tree: self, id })
    }

    /// The ids of the children of `id`, in the order they were pushed: consecutive ids, so a
    /// range. `.len()`, `.is_empty()`, `.start` (the first child, when there is one) and
    /// iteration give what a slice of ids gives.
    pub fn children(&self, id: NodeId) -> Range<NodeId> {
        let node = &self.nodes[id as usize];
        node.first_child..node.first_child + node.child_count
    }

    pub fn path_of(&self, id: NodeId) -> PathBuf {
        let below_root = |id: NodeId| {
            std::iter::successors(Some(id), |&id| self.node(id).parent_id())
                .take_while(|&id| id != self.root_id)
        };
        let names: usize = below_root(id)
            .map(|id| self.node(id).name().len() + 1)
            .sum();
        let mut below: Vec<NodeId> = below_root(id).collect();
        below.reverse();
        let mut path = PathBuf::with_capacity(self.root_path.as_os_str().len() + names);
        path.push(&self.root_path);
        for id in below {
            path.push(self.node(id).name());
        }
        path
    }

    pub fn find(&self, path: &Path) -> Option<NodeId> {
        let rel = path.strip_prefix(&self.root_path).ok()?;
        let mut cur = self.root_id;
        for component in rel.components() {
            let name = component.as_os_str();
            cur = self
                .children(cur)
                .find(|&child| self.node(child).name() == name)?;
        }
        Some(cur)
    }

    /// Replaces the sizes of node `id`. The tree's shape does not depend on them; keeping a
    /// directory's sizes equal to the sum of what is below it is up to the caller.
    pub fn set_sizes(&mut self, id: NodeId, logical_size: u64, allocated_size: u64) {
        let node = &mut self.nodes[id as usize];
        node.logical_size = logical_size;
        node.allocated_size = allocated_size;
    }

    pub fn set_scan_status(&mut self, id: NodeId, status: ScanStatus) {
        let node = &mut self.nodes[id as usize];
        node.flags = node.flags & !0b1100 | status_bits(status) << 2;
    }

    /// The bytes of heap memory the tree holds: the capacity of each of its buffers. With
    /// [`FileTree::node_count`] this gives the memory per node.
    pub fn heap_bytes(&self) -> usize {
        self.nodes.capacity() * size_of::<StoredNode>()
            + self.names.capacity()
            + self.devices.capacity() * size_of::<(NodeId, u64)>()
            + self.root_path.capacity()
            + self.hard_links.heap_bytes()
    }

    /// Whether `hard_links` describes this tree: files ordered by their first name, names
    /// ascending, every name a node that is not a directory and is a name of one file only,
    /// all names of a file with the same identity, link counts above 1, and every name but
    /// the first of 0 bytes.
    pub fn check_hard_links(&self) -> Result<(), &'static str> {
        let mut last_first = None;
        // One bit per node: already a name of some file.
        let mut named = vec![0u64; self.nodes.len().div_ceil(64)];
        for file in self.hard_links.iter() {
            let Some(&first) = file.names.first() else {
                return Err("a hard-linked file without a name");
            };
            if file.link_count < 2 || last_first.is_some_and(|last| last >= first) {
                return Err("hard-linked files are not in order");
            }
            last_first = Some(first);
            if !file.names.windows(2).all(|pair| pair[0] < pair[1]) {
                return Err("names of a hard-linked file are not in order");
            }
            let identity = self.get(first).and_then(|node| node.identity());
            if identity.is_none() {
                return Err("a hard-linked file without an identity");
            }
            for (position, &name) in file.names.iter().enumerate() {
                let Some(node) = self.get(name) else {
                    return Err("a hard link names a node that does not exist");
                };
                let (word, bit) = (name as usize / 64, 1u64 << (name % 64));
                let repeated = named[word] & bit != 0;
                named[word] |= bit;
                let empty = node.logical_size() == 0 && node.allocated_size() == 0;
                if repeated
                    || node.kind() == FileKind::Directory
                    || node.identity() != identity
                    || (position > 0 && !empty)
                {
                    return Err("a hard link names a node that is not a name of the file");
                }
            }
        }
        Ok(())
    }
}

/// The one way to make a [`FileTree`]: push the nodes in id order, then [`finish`].
///
/// `push` refuses whatever would break what a tree promises: the first node is the root and
/// has no parent; every other node names a parent that is already there; and the children of
/// a node are pushed one right after the other, with nothing in between, so they get
/// consecutive ids. Any order that keeps each node's children together is accepted, level
/// by level as the scanner does it or another one. The order of names within a directory is
/// not checked: the scanner sorts them, a tree built by hand may list them as it likes.
///
/// [`finish`]: FileTreeBuilder::finish
#[derive(Debug)]
pub struct FileTreeBuilder {
    tree: FileTree,
}

impl FileTreeBuilder {
    pub fn new(root_path: PathBuf) -> FileTreeBuilder {
        FileTreeBuilder::with_capacity(root_path, 0, 0)
    }

    /// A builder with room for `nodes` nodes whose names take `name_bytes` bytes together.
    pub fn with_capacity(root_path: PathBuf, nodes: usize, name_bytes: usize) -> FileTreeBuilder {
        FileTreeBuilder {
            tree: FileTree {
                nodes: Vec::with_capacity(nodes),
                names: Vec::with_capacity(name_bytes),
                devices: Vec::new(),
                root_id: 0,
                root_path,
                hard_links: HardLinks::default(),
            },
        }
    }

    /// How many nodes were pushed; also the id the next one gets.
    pub fn len(&self) -> usize {
        self.tree.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tree.nodes.is_empty()
    }

    /// Appends a node and returns its id. An error, with nothing appended, when the node
    /// would break the tree (see the type), or when the tree is full: `u32::MAX` nodes, or
    /// 2^40 bytes of names.
    pub fn try_push(
        &mut self,
        parent: Option<NodeId>,
        name: &OsStr,
        meta: NodeMeta,
    ) -> Result<NodeId, &'static str> {
        let tree = &mut self.tree;
        let index = tree.nodes.len();
        if index >= NO_PARENT as usize || tree.names.len() > MAX_NAME_BYTES {
            return Err("the tree is full");
        }
        let id = index as NodeId;
        match parent {
            None if index == 0 => {}
            None => return Err("a second node without a parent"),
            Some(parent) => {
                let Some(above) = tree.nodes.get_mut(parent as usize) else {
                    return Err("a parent does not come before its child");
                };
                if above.child_count == 0 {
                    above.first_child = id;
                } else if above.first_child + above.child_count != id {
                    return Err("the children of a node are not consecutive");
                }
                above.child_count += 1;
            }
        }
        let name_start = tree.names.len();
        tree.names.extend_from_slice(name.as_bytes());
        if let Some(identity) = meta.identity
            && tree.devices.last().map(|&(_, device)| device) != Some(identity.device_id)
        {
            tree.devices.push((id, identity.device_id));
        }
        let (mtime_secs, mtime_nanos) = pack_time(meta.modified_at);
        let identity_bit = match meta.identity {
            Some(_) => HAS_IDENTITY,
            None => 0,
        };
        tree.nodes.push(StoredNode {
            logical_size: meta.logical_size,
            allocated_size: meta.allocated_size,
            inode: meta.identity.map_or(0, |identity| identity.inode),
            mtime_secs,
            mtime_nanos,
            parent: parent.unwrap_or(NO_PARENT),
            first_child: 0,
            child_count: 0,
            name_start_low: name_start as u32,
            name_start_high: (name_start >> 32) as u8,
            flags: kind_bits(meta.kind) | status_bits(meta.scan_status) << 2 | identity_bit,
        });
        Ok(id)
    }

    /// [`try_push`](FileTreeBuilder::try_push) for a caller that pushes in a valid order by
    /// construction. Panics where `try_push` gives an error.
    pub fn push(&mut self, parent: Option<NodeId>, name: &OsStr, meta: NodeMeta) -> NodeId {
        match self.try_push(parent, name, meta) {
            Ok(id) => id,
            Err(why) => panic!("node {} cannot be added: {why}", self.len()),
        }
    }

    /// What is built so far, to read. Only meaningful once the root is pushed.
    pub fn tree(&self) -> &FileTree {
        &self.tree
    }

    /// What is built so far, for [`FileTree::set_sizes`], [`FileTree::set_scan_status`] and
    /// `hard_links`.
    pub fn tree_mut(&mut self) -> &mut FileTree {
        &mut self.tree
    }

    /// The tree, with no memory held beyond what its nodes need. Panics when nothing was
    /// pushed: a tree has a root.
    pub fn finish(self) -> FileTree {
        let mut tree = self.tree;
        assert!(!tree.nodes.is_empty(), "a tree has a root");
        tree.nodes.shrink_to_fit();
        tree.names.shrink_to_fit();
        tree.devices.shrink_to_fit();
        tree
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanProgress {
    pub scanned_entries: u64,
    pub scanned_bytes: u64,
    pub current_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanError {
    pub path: PathBuf,
    /// `PermissionDenied` or `Error`.
    pub kind: ScanStatus,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    Low,
    Medium,
    High,
    Protected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Regenerability {
    Regenerable,
    #[serde(rename = "conditional")]
    ConditionallyRegenerable,
    NotRegenerable,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManagedAction {
    DockerPrune,
    SimctlDeleteUnavailable,
    TmutilDeleteLocalSnapshots,
    PnpmStorePrune,
    NpmCacheClean,
    EmptyTrash,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupStrategy {
    /// The item is cleaned by removing its files. Whether they are deleted for good or moved
    /// to the Trash is the [`Disposal`] of the run, not of the rule.
    Remove,
    ManagedOperation(ManagedAction),
    InspectOnly,
}

/// What a cleanup run does with the items it removes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Disposal {
    /// Deleted permanently: the space is freed and nothing can be put back.
    #[default]
    Delete,
    /// Moved to the Trash: no space is freed until the Trash is emptied.
    Trash,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JunkCategory {
    Cache,
    Logs,
    Trash,
    Developer,
    AppLeftover,
    Backup,
    System,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JunkCandidate {
    pub node_id: NodeId,
    pub path: PathBuf,
    pub rule_id: RuleId,
    pub rule_name: String,
    pub category: JunkCategory,
    pub risk: RiskLevel,
    pub reasons: Vec<String>,
    pub side_effect: String,
    pub regenerability: Regenerability,
    /// What removing the candidate frees: `size_on_disk_bytes` without the hard-linked files
    /// that keep a link outside the candidate.
    pub estimated_reclaimable_bytes: Option<u64>,
    /// The allocated size of the candidate's node, the size the file tree shows for it.
    pub size_on_disk_bytes: u64,
    pub cleanup_strategy: CleanupStrategy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupItem {
    pub path: PathBuf,
    pub identity: Option<FileIdentity>,
    pub kind: FileKind,
    pub strategy: CleanupStrategy,
    pub risk: RiskLevel,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupPlan {
    pub id: CleanupPlanId,
    pub items: Vec<CleanupItem>,
    pub estimated_bytes: Option<u64>,
    pub created_at: SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemOutcome {
    /// Deleted permanently.
    Deleted,
    /// Dry run: passed every check, a real run would delete it permanently.
    WouldDelete,
    Trashed,
    WouldTrash,
    Skipped(String),
    Failed(String),
    NotExecuted(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupReport {
    pub plan_id: CleanupPlanId,
    pub dry_run: bool,
    pub disposal: Disposal,
    pub results: Vec<(CleanupItem, ItemOutcome)>,
    pub started_at: SystemTime,
}

/// Where a cleanup run is. Sent before each item is processed and once more when the run is
/// over, with `done == total` and no current item. Bytes are the plan's per-item estimates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupProgress {
    /// Items already processed, whatever their outcome.
    pub done: usize,
    pub total: usize,
    /// The item about to be processed; `None` in the closing call.
    pub current: Option<PathBuf>,
    pub bytes_done: u64,
    pub bytes_total: u64,
}

/// For tests that describe a tree path by path, which is not an order [`FileTreeBuilder`]
/// takes: the nodes are collected in any order and [`TreeDraft::build`] pushes them level by
/// level, the children of a node in the order they were added. A node is named by its
/// position in the draft, which is not the id it gets in the tree.
#[cfg(test)]
pub(crate) struct TreeDraft {
    root_path: PathBuf,
    /// (parent, name, what the node holds); the root is 0.
    nodes: Vec<(Option<usize>, std::ffi::OsString, NodeMeta)>,
    children: Vec<Vec<usize>>,
}

#[cfg(test)]
impl FileTree {
    /// For tests: this tree with what each node holds replaced by what `meta` says of it.
    pub(crate) fn with_meta(&self, mut meta: impl FnMut(NodeRef<'_>) -> NodeMeta) -> FileTree {
        let mut tree = FileTreeBuilder::new(self.root_path.clone());
        for node in self.nodes() {
            tree.push(node.parent_id(), node.name(), meta(node));
        }
        let mut tree = tree.finish();
        tree.hard_links = self.hard_links.clone();
        tree
    }
}

#[cfg(test)]
impl TreeDraft {
    /// A draft with its root, which is position 0.
    pub(crate) fn new(root_path: impl Into<PathBuf>, root_name: &str, root: NodeMeta) -> TreeDraft {
        TreeDraft {
            root_path: root_path.into(),
            nodes: vec![(None, root_name.into(), root)],
            children: vec![Vec::new()],
        }
    }

    pub(crate) fn add(&mut self, parent: usize, name: impl AsRef<OsStr>, meta: NodeMeta) -> usize {
        let position = self.nodes.len();
        self.nodes
            .push((Some(parent), name.as_ref().to_os_string(), meta));
        self.children.push(Vec::new());
        self.children[parent].push(position);
        position
    }

    pub(crate) fn child(&self, parent: usize, name: impl AsRef<OsStr>) -> Option<usize> {
        let mut children = self.children[parent].iter().copied();
        children.find(|&child| self.nodes[child].1 == name.as_ref())
    }

    pub(crate) fn parent(&self, position: usize) -> Option<usize> {
        self.nodes[position].0
    }

    pub(crate) fn meta_mut(&mut self, position: usize) -> &mut NodeMeta {
        &mut self.nodes[position].2
    }

    pub(crate) fn build(self) -> FileTree {
        let mut tree = FileTreeBuilder::new(self.root_path);
        // (position in the draft, id of its parent in the tree), in the order to push.
        let mut queue = std::collections::VecDeque::from([(0, None)]);
        while let Some((position, parent)) = queue.pop_front() {
            let (_, name, meta) = &self.nodes[position];
            let id = tree.push(parent, name, *meta);
            queue.extend(
                self.children[position]
                    .iter()
                    .map(|&child| (child, Some(id))),
            );
        }
        tree.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push(b: &mut FileTreeBuilder, parent: Option<NodeId>, name: &str, kind: FileKind) -> NodeId {
        b.push(parent, OsStr::new(name), NodeMeta::new(kind))
    }

    #[test]
    fn model_stored_node_is_56_bytes() {
        // 4 × 8 bytes (two sizes, inode, seconds), 5 × 4 bytes (nanoseconds, parent, first
        // child, child count, name position), 2 × 1 byte (name position high bits, flags),
        // 2 bytes of padding. A field added here costs memory for every scanned entry.
        assert_eq!(size_of::<StoredNode>(), 56);
        assert_eq!(align_of::<StoredNode>(), 8);
    }

    /// Every field of every node comes back as it was pushed: names that are empty, long or
    /// not UTF-8, each kind and status, sizes up to the maximum, times before and after 1970
    /// with nanoseconds, a missing time, a missing identity and identities on several devices.
    #[test]
    fn model_every_field_comes_back_as_pushed() {
        use FileKind::*;
        use ScanStatus::{Error, Ok as Fine, PermissionDenied as Denied};
        let at = |secs: u64, nanos: u32| Some(UNIX_EPOCH + Duration::new(secs, nanos));
        let before = |secs: u64, nanos: u32| Some(UNIX_EPOCH - Duration::new(secs, nanos));
        let on = |device_id: u64, inode: u64| Some(FileIdentity { device_id, inode });
        let long = vec![b'x'; 70_000];
        // (parent, name, meta)
        let mut pushed: Vec<(Option<NodeId>, Vec<u8>, NodeMeta)> = Vec::new();
        let mut add = |parent, name: &[u8], kind, sizes: (u64, u64), time, identity, status| {
            let meta = NodeMeta {
                kind,
                logical_size: sizes.0,
                allocated_size: sizes.1,
                modified_at: time,
                identity,
                scan_status: status,
            };
            pushed.push((parent, name.to_vec(), meta));
        };
        let max = (u64::MAX, u64::MAX);
        add(
            None,
            b"root",
            Directory,
            (10, 20),
            at(1_700_000_000, 1),
            on(7, 2),
            Fine,
        );
        add(Some(0), b"", File, (0, 0), None, None, Fine);
        add(
            Some(0),
            b"caf\xe9-\xff\xfe",
            File,
            (1, 4096),
            at(0, 0),
            on(7, 3),
            Fine,
        );
        add(
            Some(0),
            &long,
            Symlink,
            max,
            before(1, 0),
            on(7, u64::MAX),
            Fine,
        );
        add(
            Some(0),
            b"mount",
            Directory,
            (5, 6),
            before(86_400, 5),
            on(9, 2),
            Denied,
        );
        add(
            Some(0),
            b"other",
            Other,
            (0, 0),
            at(0, 999_999_999),
            on(7, 0),
            Error,
        );
        add(Some(0), b"old", File, (3, 3), before(0, 1), None, Fine);
        // Children of "mount", on other devices, then back to the first one.
        add(
            Some(4),
            b"a",
            File,
            (1, 1),
            before(4_000_000_000, 999_999_999),
            on(9, 10),
            Fine,
        );
        add(
            Some(4),
            b"b",
            Directory,
            (1, 1),
            at(1 << 40, 0),
            on(u64::MAX, 11),
            Fine,
        );
        add(Some(8), b"c", File, (1, 1), None, on(7, 12), Fine);

        let mut b = FileTreeBuilder::new(PathBuf::from("/r"));
        for (id, (parent, name, meta)) in pushed.iter().enumerate() {
            assert_eq!(b.len(), id);
            assert_eq!(
                b.push(*parent, OsStr::from_bytes(name), *meta),
                id as NodeId
            );
        }
        let tree = b.finish();
        assert_eq!(tree.node_count(), pushed.len());
        for (id, (parent, name, meta)) in pushed.iter().enumerate() {
            let node = tree.node(id as NodeId);
            assert_eq!(node.id(), id as NodeId);
            assert_eq!(node.parent_id(), *parent);
            assert_eq!(node.name().as_bytes(), &name[..], "name of {id}");
            assert_eq!(node.kind(), meta.kind);
            assert_eq!(node.logical_size(), meta.logical_size);
            assert_eq!(node.allocated_size(), meta.allocated_size);
            assert_eq!(node.modified_at(), meta.modified_at, "time of {id}");
            assert_eq!(node.identity(), meta.identity, "identity of {id}");
            assert_eq!(node.scan_status(), meta.scan_status);
            assert_eq!(node.meta(), *meta);
            let children: Vec<NodeId> = (0..pushed.len() as NodeId)
                .filter(|&child| pushed[child as usize].0 == Some(id as NodeId))
                .collect();
            assert_eq!(tree.children(id as NodeId).collect::<Vec<_>>(), children);
        }
        assert!(tree.node(2).name().to_str().is_none());
        // One entry per run of nodes on one device, not one per node.
        assert_eq!(
            tree.devices,
            [(0, 7), (4, 9), (5, 7), (7, 9), (8, u64::MAX), (9, 7)]
        );

        // A copy is equal; a difference in one field of one node is seen.
        assert_eq!(tree.clone(), tree);
        for changed in 0..pushed.len() {
            let mut b = FileTreeBuilder::new(PathBuf::from("/r"));
            for (id, (parent, name, meta)) in pushed.iter().enumerate() {
                let mut meta = *meta;
                if id == changed {
                    meta.allocated_size ^= 1;
                }
                b.push(*parent, OsStr::from_bytes(name), meta);
            }
            let other = b.finish();
            assert_ne!(other, tree);
            assert_ne!(other.node(changed as NodeId), tree.node(changed as NodeId));
        }
    }

    #[test]
    fn model_times_keep_their_nanoseconds_on_both_sides_of_1970() {
        let cases = [
            UNIX_EPOCH,
            UNIX_EPOCH + Duration::new(0, 1),
            UNIX_EPOCH - Duration::new(0, 1),
            UNIX_EPOCH - Duration::new(1, 0),
            UNIX_EPOCH - Duration::new(1, 999_999_999),
            UNIX_EPOCH + Duration::new(253_402_300_800, 123_456_789),
            UNIX_EPOCH - Duration::new(62_167_219_200, 987_654_321),
            UNIX_EPOCH + Duration::new(i64::MAX as u64, 999_999_999),
            UNIX_EPOCH - Duration::new(i64::MAX as u64, 999_999_999),
            UNIX_EPOCH - Duration::new(1 << 63, 0),
        ];
        for time in cases {
            let (secs, nanos) = pack_time(Some(time));
            assert!(nanos < 1_000_000_000, "{time:?}");
            assert_eq!(unpack_time(secs, nanos), Some(time), "{time:?}");
        }
        let just_before = UNIX_EPOCH - Duration::new(0, 1);
        assert_eq!(pack_time(Some(just_before)), (-1, 999_999_999));
        assert_eq!(pack_time(Some(UNIX_EPOCH - Duration::new(2, 0))), (-2, 0));
        let (secs, nanos) = pack_time(None);
        assert_eq!(unpack_time(secs, nanos), None);
    }

    #[test]
    fn model_builder_refuses_what_would_break_the_tree() {
        let dir = NodeMeta::new(FileKind::Directory);
        let name = OsStr::new("n");
        let mut b = FileTreeBuilder::new(PathBuf::from("/r"));
        assert!(b.is_empty());
        // The first node is the root.
        assert!(b.try_push(Some(0), name, dir).is_err());
        assert_eq!(b.try_push(None, name, dir), Ok(0));
        // One root only, and a parent that exists.
        assert!(b.try_push(None, name, dir).is_err());
        assert!(b.try_push(Some(1), name, dir).is_err());
        assert!(b.try_push(Some(7), name, dir).is_err());
        assert_eq!(b.try_push(Some(0), name, dir), Ok(1));
        assert_eq!(b.try_push(Some(0), name, dir), Ok(2));
        assert_eq!(b.try_push(Some(1), name, dir), Ok(3));
        // Node 0 has the children 1 and 2; node 3 came after them, so 0 takes no further
        // child. Node 2 has none yet and may start.
        assert_eq!(
            b.try_push(Some(0), name, dir),
            Err("the children of a node are not consecutive")
        );
        assert_eq!(b.try_push(Some(1), name, dir), Ok(4));
        assert_eq!(b.try_push(Some(2), name, dir), Ok(5));
        assert!(b.try_push(Some(1), name, dir).is_err());
        // A refused push leaves nothing behind.
        assert_eq!(b.len(), 6);
        let tree = b.finish();
        assert_eq!(tree.children(0), 1..3);
        assert_eq!(tree.children(1), 3..5);
        assert_eq!(tree.children(2), 5..6);
        assert_eq!(tree.names.len(), 6);
    }

    #[test]
    #[should_panic(expected = "a tree has a root")]
    fn model_builder_does_not_finish_without_a_root() {
        FileTreeBuilder::new(PathBuf::from("/r")).finish();
    }

    #[test]
    fn model_sizes_and_status_can_be_replaced() {
        let mut b = FileTreeBuilder::new(PathBuf::from("/r"));
        let meta = NodeMeta {
            identity: Some(FileIdentity {
                device_id: 1,
                inode: 2,
            }),
            ..NodeMeta::new(FileKind::Directory)
        };
        b.push(None, OsStr::new("r"), meta);
        b.tree_mut().set_sizes(0, 5, 6);
        b.tree_mut()
            .set_scan_status(0, ScanStatus::PermissionDenied);
        let mut tree = b.finish();
        let expected = NodeMeta {
            logical_size: 5,
            allocated_size: 6,
            scan_status: ScanStatus::PermissionDenied,
            ..meta
        };
        assert_eq!(tree.node(0).meta(), expected);
        tree.set_scan_status(0, ScanStatus::Error);
        assert_eq!(tree.node(0).scan_status(), ScanStatus::Error);
        tree.set_scan_status(0, ScanStatus::Ok);
        let fine = NodeMeta {
            scan_status: ScanStatus::Ok,
            ..expected
        };
        assert_eq!(tree.node(0).meta(), fine);
    }

    #[test]
    fn model_heap_bytes_is_what_the_nodes_need() {
        let mut b = FileTreeBuilder::new(PathBuf::from("/r"));
        push(&mut b, None, "root", FileKind::Directory);
        for file in 0..1000 {
            push(&mut b, Some(0), &format!("file-{file:04}"), FileKind::File);
        }
        let tree = b.finish();
        // 1001 nodes of 56 bytes, 4 + 1000 × 9 bytes of names, the root path.
        assert_eq!(
            tree.heap_bytes(),
            1001 * 56 + 9004 + tree.root_path.capacity()
        );
    }

    #[test]
    fn model_file_tree_accessors() {
        // /scan/root            (0)
        // /scan/root/sub        (1)
        // /scan/root/sub/a.txt  (2)
        let mut b = FileTreeBuilder::new(PathBuf::from("/scan/root"));
        push(&mut b, None, "root", FileKind::Directory);
        push(&mut b, Some(0), "sub", FileKind::Directory);
        push(&mut b, Some(1), "a.txt", FileKind::File);
        let tree = b.finish();

        assert_eq!(tree.node_count(), 3);
        assert_eq!(tree.children(0), 1..2);
        assert_eq!(tree.children(1), 2..3);
        assert!(tree.children(2).is_empty());
        assert_eq!(tree.node(2).name(), "a.txt");
        assert_eq!(tree.node(2).parent_id(), Some(1));
        assert!(tree.get(2).is_some());
        assert!(tree.get(3).is_none());
        let ids: Vec<NodeId> = tree.nodes().map(|node| node.id()).collect();
        assert_eq!(ids, [0, 1, 2]);

        assert_eq!(tree.path_of(0), PathBuf::from("/scan/root"));
        assert_eq!(tree.path_of(1), PathBuf::from("/scan/root/sub"));
        assert_eq!(tree.path_of(2), PathBuf::from("/scan/root/sub/a.txt"));

        assert_eq!(tree.find(Path::new("/scan/root")), Some(0));
        assert_eq!(tree.find(Path::new("/scan/root/sub")), Some(1));
        assert_eq!(tree.find(Path::new("/scan/root/sub/a.txt")), Some(2));
        assert_eq!(tree.find(Path::new("/scan/root/missing")), None);
        assert_eq!(tree.find(Path::new("/elsewhere")), None);
    }
}
