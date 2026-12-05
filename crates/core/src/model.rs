use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileNode {
    pub id: NodeId,
    pub parent_id: Option<NodeId>,
    pub name: OsString,
    pub kind: FileKind,
    /// For directories: aggregated total of the subtree.
    pub logical_size: u64,
    /// For directories: aggregated total of the subtree.
    pub allocated_size: u64,
    pub modified_at: Option<SystemTime>,
    pub identity: Option<FileIdentity>,
    pub scan_status: ScanStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTree {
    /// Arena; `nodes[id as usize].id == id`.
    pub nodes: Vec<FileNode>,
    pub root_id: NodeId,
    /// Absolute path of the root node. The root node's `name` is not used for path building.
    pub root_path: PathBuf,
    /// `children_index[id as usize]` = child ids of node `id`. Same length as `nodes`.
    pub children_index: Vec<Vec<NodeId>>,
    /// Every file of this tree that has more than one hard link.
    pub hard_links: HardLinks,
}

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
    pub fn children(&self, id: NodeId) -> &[NodeId] {
        &self.children_index[id as usize]
    }

    pub fn node(&self, id: NodeId) -> &FileNode {
        &self.nodes[id as usize]
    }

    pub fn path_of(&self, id: NodeId) -> PathBuf {
        let mut names = Vec::new();
        let mut cur = id;
        while cur != self.root_id {
            let node = self.node(cur);
            names.push(&node.name);
            match node.parent_id {
                Some(parent) => cur = parent,
                None => break,
            }
        }
        let mut path = self.root_path.clone();
        path.extend(names.into_iter().rev());
        path
    }

    pub fn find(&self, path: &Path) -> Option<NodeId> {
        let rel = path.strip_prefix(&self.root_path).ok()?;
        let mut cur = self.root_id;
        for component in rel.components() {
            let name = component.as_os_str();
            cur = *self
                .children(cur)
                .iter()
                .find(|&&child| self.node(child).name == name)?;
        }
        Some(cur)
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
            let identity = self
                .nodes
                .get(first as usize)
                .and_then(|node| node.identity);
            if identity.is_none() {
                return Err("a hard-linked file without an identity");
            }
            for (position, &name) in file.names.iter().enumerate() {
                let Some(node) = self.nodes.get(name as usize) else {
                    return Err("a hard link names a node that does not exist");
                };
                let (word, bit) = (name as usize / 64, 1u64 << (name % 64));
                let repeated = named[word] & bit != 0;
                named[word] |= bit;
                let empty = node.logical_size == 0 && node.allocated_size == 0;
                if repeated
                    || node.kind == FileKind::Directory
                    || node.identity != identity
                    || (position > 0 && !empty)
                {
                    return Err("a hard link names a node that is not a name of the file");
                }
            }
        }
        Ok(())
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
    pub estimated_reclaimable_bytes: Option<u64>,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: NodeId, parent_id: Option<NodeId>, name: &str, kind: FileKind) -> FileNode {
        FileNode {
            id,
            parent_id,
            name: name.into(),
            kind,
            logical_size: 0,
            allocated_size: 0,
            modified_at: None,
            identity: None,
            scan_status: ScanStatus::Ok,
        }
    }

    #[test]
    fn model_file_tree_accessors() {
        // /scan/root            (0)
        // /scan/root/sub        (1)
        // /scan/root/sub/a.txt  (2)
        let tree = FileTree {
            nodes: vec![
                node(0, None, "root", FileKind::Directory),
                node(1, Some(0), "sub", FileKind::Directory),
                node(2, Some(1), "a.txt", FileKind::File),
            ],
            root_id: 0,
            root_path: PathBuf::from("/scan/root"),
            children_index: vec![vec![1], vec![2], vec![]],
            hard_links: HardLinks::default(),
        };

        assert_eq!(tree.children(0), &[1]);
        assert_eq!(tree.children(1), &[2]);
        assert!(tree.children(2).is_empty());
        assert_eq!(tree.node(2).name, "a.txt");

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
