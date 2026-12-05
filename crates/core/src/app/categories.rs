//! Storage categories of a scanned tree, decided by path only. See the table in
//! `spec/architecture.md`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::model::{FileKind, FileTree, NodeId};

/// How many folders of a category a client lists before the rest is merged into one line.
pub const MAX_FOLDERS: usize = 10;

/// In display order; the discriminant indexes the result of [`breakdown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Applications,
    Documents,
    Developer,
    SystemData,
    Trash,
    Other,
}

/// A name that is not a category. The message lists the names that are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategoryError(pub String);

impl std::fmt::Display for CategoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "`{}` is not a storage category; the categories are {}",
            self.0,
            Category::ALL.map(Category::id).join(", ")
        )
    }
}

impl std::error::Error for CategoryError {}

impl Category {
    pub const ALL: [Category; 6] = [
        Category::Applications,
        Category::Documents,
        Category::Developer,
        Category::SystemData,
        Category::Trash,
        Category::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Category::Applications => "Applications",
            Category::Documents => "Documents",
            Category::Developer => "Developer",
            Category::SystemData => "System Data",
            Category::Trash => "Trash",
            Category::Other => "Other",
        }
    }

    /// The name a category is asked for by, e.g. on a command line.
    pub fn id(self) -> &'static str {
        match self {
            Category::Applications => "applications",
            Category::Documents => "documents",
            Category::Developer => "developer",
            Category::SystemData => "system-data",
            Category::Trash => "trash",
            Category::Other => "other",
        }
    }

    /// Reads an [`id`](Category::id), in any letter case.
    pub fn parse(text: &str) -> Result<Category, CategoryError> {
        let name = text.trim();
        Category::ALL
            .into_iter()
            .find(|category| category.id().eq_ignore_ascii_case(name))
            .ok_or_else(|| CategoryError(text.to_string()))
    }
}

/// A set of categories: the ones a [`FilteredView`] includes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CategorySet(u8);

impl CategorySet {
    pub fn all() -> CategorySet {
        CategorySet((1 << Category::ALL.len()) - 1)
    }

    pub fn none() -> CategorySet {
        CategorySet(0)
    }

    pub fn is_all(self) -> bool {
        self == CategorySet::all()
    }

    pub fn contains(self, category: Category) -> bool {
        self.0 & (1 << category as u8) != 0
    }

    /// Takes `category` out if it is in the set, puts it in if it is not.
    pub fn toggle(&mut self, category: Category) {
        self.0 ^= 1 << category as u8;
    }

    /// The categories of the set, in the order of [`Category::ALL`].
    pub fn iter(self) -> impl Iterator<Item = Category> {
        Category::ALL
            .into_iter()
            .filter(move |&category| self.contains(category))
    }

    /// Reads one or more [`Category::id`]s separated by commas, e.g. `developer,system-data`:
    /// the set of exactly these. The empty set has no such form.
    pub fn parse(text: &str) -> Result<CategorySet, CategoryError> {
        text.split(',').map(Category::parse).collect()
    }
}

impl FromIterator<Category> for CategorySet {
    fn from_iter<I: IntoIterator<Item = Category>>(categories: I) -> CategorySet {
        let bits = categories
            .into_iter()
            .fold(0, |bits, category| bits | 1 << category as u8);
        CategorySet(bits)
    }
}

/// The form [`CategorySet::parse`] reads, in the order of [`Category::ALL`].
impl std::fmt::Display for CategorySet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ids: Vec<&str> = self.iter().map(Category::id).collect();
        f.write_str(&ids.join(","))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub id: NodeId,
    pub path: PathBuf,
    pub bytes: u64,
}

/// What stands for everything of a category that is not listed as a folder of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rest {
    /// `folder_bytes + loose_bytes`.
    pub bytes: u64,
    /// How many folders were merged, and their bytes.
    pub folders: usize,
    pub folder_bytes: u64,
    /// Bytes of the category that are in none of its folders: files directly inside a
    /// directory that is split between categories (home, `~/Library`, the ancestors of
    /// home), and the blocks such a directory holds itself.
    pub loose_bytes: u64,
}

impl Rest {
    /// What the entry holds, in words: "3 more folders", "3 more folders and loose files",
    /// "loose files".
    pub fn describe(&self) -> String {
        let folders = match self.folders {
            0 => None,
            1 => Some("1 more folder".to_string()),
            n => Some(format!("{n} more folders")),
        };
        match (folders, self.loose_bytes > 0) {
            (Some(folders), true) => format!("{folders} and loose files"),
            (Some(folders), false) => folders,
            (None, _) => "loose files".to_string(),
        }
    }
}

/// One line of a category shown as a tree level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// A real directory of the tree; a client can show what is below `id`.
    Folder(Folder),
    /// The synthetic "Other" entry. It is not a place in the tree.
    Other(Rest),
}

impl Entry {
    pub fn bytes(&self) -> u64 {
        match self {
            Entry::Folder(folder) => folder.bytes,
            Entry::Other(rest) => rest.bytes,
        }
    }

    /// The directory to open; `None` for the synthetic entry.
    pub fn id(&self) -> Option<NodeId> {
        match self {
            Entry::Folder(folder) => Some(folder.id),
            Entry::Other(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usage {
    pub category: Category,
    /// Allocated bytes inside the scanned tree.
    pub bytes: u64,
    /// Every topmost directory that is entirely in this category and holds something,
    /// largest first, then by path.
    pub folders: Vec<Folder>,
}

impl Usage {
    /// The category as one tree level, and the one source for "the folders of a category":
    /// the first `max_folders` folders, largest first, then at most one [`Entry::Other`] for
    /// everything else (the folders beyond the cap and the loose bytes), so that the entries
    /// add up to `bytes` exactly. There is no `Other` entry when nothing is left over.
    pub fn entries(&self, max_folders: usize) -> Vec<Entry> {
        let shown = max_folders.min(self.folders.len());
        let (listed, merged) = self.folders.split_at(shown);
        let in_folders: u64 = self.folders.iter().map(|folder| folder.bytes).sum();
        let folder_bytes: u64 = merged.iter().map(|folder| folder.bytes).sum();
        let loose_bytes = self.bytes.saturating_sub(in_folders);
        let mut entries: Vec<Entry> = listed.iter().cloned().map(Entry::Folder).collect();
        if folder_bytes + loose_bytes > 0 {
            entries.push(Entry::Other(Rest {
                bytes: folder_bytes + loose_bytes,
                folders: merged.len(),
                folder_bytes,
                loose_bytes,
            }));
        }
        entries
    }
}

const SYSTEM_ROOTS: [&str; 3] = ["/Library", "/private", "/System"];

/// The category of `path`, and whether everything below it shares that category. When it
/// does not (home, `~/Library`, the ancestors of home), the category is only for what the
/// directory holds itself.
fn classify(path: &Path, is_dir: bool, home: &Path) -> (Category, bool) {
    if path.starts_with("/Applications") {
        return (Category::Applications, true);
    }
    if let Ok(rel) = path.strip_prefix(home) {
        let mut parts = rel.components().map(|part| part.as_os_str());
        let Some(first) = parts.next() else {
            return (Category::Documents, false);
        };
        let second = parts.next();
        return if first == "Applications" {
            (Category::Applications, true)
        } else if first == ".Trash" {
            (Category::Trash, true)
        } else if first == "Library" {
            match second {
                None => (Category::SystemData, !is_dir),
                Some(name) if name == "Developer" => (Category::Developer, true),
                Some(_) => (Category::SystemData, true),
            }
        } else if first.as_encoded_bytes().starts_with(b".") && (is_dir || second.is_some()) {
            (Category::Developer, true)
        } else {
            (Category::Documents, true)
        };
    }
    if SYSTEM_ROOTS.iter().any(|root| path.starts_with(root)) {
        return (Category::SystemData, !home.starts_with(path));
    }
    let above_a_rule = home.starts_with(path)
        || Path::new("/Applications").starts_with(path)
        || SYSTEM_ROOTS
            .iter()
            .any(|root| Path::new(root).starts_with(path));
    (Category::Other, !above_a_rule)
}

/// Per-category usage of the scanned tree, indexed by `Category as usize`. The totals add up
/// to the scan root's allocated size. Walks down only until a subtree's category is decided.
pub fn breakdown(tree: &FileTree, home: &Path) -> Vec<Usage> {
    let mut usage = Category::ALL.map(|category| Usage {
        category,
        bytes: 0,
        folders: Vec::new(),
    });
    let mut pending = vec![(tree.root_id, tree.root_path.clone())];
    while let Some((id, path)) = pending.pop() {
        let node = tree.node(id);
        let is_dir = node.kind == FileKind::Directory;
        let (category, whole) = classify(&path, is_dir, home);
        let entry = &mut usage[category as usize];
        if whole {
            entry.bytes += node.allocated_size;
            if is_dir && node.allocated_size > 0 {
                entry.folders.push(Folder {
                    id,
                    path,
                    bytes: node.allocated_size,
                });
            }
        } else {
            let mut below = 0u64;
            for &child in tree.children(id) {
                let child_node = tree.node(child);
                below += child_node.allocated_size;
                pending.push((child, path.join(&child_node.name)));
            }
            // What the directory holds itself (its own blocks).
            entry.bytes += node.allocated_size.saturating_sub(below);
        }
    }
    for entry in &mut usage {
        entry
            .folders
            .sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(&b.path)));
    }
    usage.into()
}

/// One line of a directory in a [`FilteredView`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Child {
    pub id: NodeId,
    /// The included bytes of the node: [`FilteredView::size`].
    pub bytes: u64,
}

/// What a [`FilteredView`] knows about a node it walked to.
#[derive(Debug, Clone, Copy)]
enum Decided {
    /// Everything below shares one category; `true` when it is included.
    Whole(bool),
    /// A directory split between categories: its included bytes, and whether the category
    /// of what it holds itself is included.
    Mixed { bytes: u64, own: bool },
}

/// The scanned tree restricted to a set of categories: the same directories, with the sizes
/// of what is included only. It does not borrow the tree; pass the tree it was made from.
///
/// Building it walks down from the scan root and stops at every node whose subtree is one
/// category, as [`breakdown`] does. Such a subtree is included or excluded as a whole, so
/// below that point sizes are the tree's own.
#[derive(Debug, Clone)]
pub struct FilteredView {
    included: CategorySet,
    total: u64,
    decided: HashMap<NodeId, Decided>,
}

impl FilteredView {
    pub fn new(tree: &FileTree, home: &Path, included: CategorySet) -> FilteredView {
        let mut view = FilteredView {
            included,
            total: 0,
            decided: HashMap::new(),
        };
        view.total = view.decide(tree, home, tree.root_id, tree.root_path.clone());
        view
    }

    /// Records `id` and, when it is split between categories, what is below it. Returns its
    /// included bytes.
    fn decide(&mut self, tree: &FileTree, home: &Path, id: NodeId, path: PathBuf) -> u64 {
        let node = tree.node(id);
        let (category, whole) = classify(&path, node.kind == FileKind::Directory, home);
        let own = self.included.contains(category);
        if whole {
            self.decided.insert(id, Decided::Whole(own));
            return if own { node.allocated_size } else { 0 };
        }
        let (mut below, mut bytes) = (0u64, 0u64);
        for &child in tree.children(id) {
            let child_node = tree.node(child);
            below += child_node.allocated_size;
            bytes += self.decide(tree, home, child, path.join(&child_node.name));
        }
        if own {
            // What the directory holds itself (its own blocks).
            bytes += node.allocated_size.saturating_sub(below);
        }
        self.decided.insert(id, Decided::Mixed { bytes, own });
        bytes
    }

    /// What was decided for `id`, or for the nearest directory above it that was walked to.
    fn decided(&self, tree: &FileTree, id: NodeId) -> Decided {
        let mut at = id;
        loop {
            match (self.decided.get(&at), tree.node(at).parent_id) {
                (Some(decided), _) => return *decided,
                (None, Some(parent)) => at = parent,
                (None, None) => return Decided::Whole(false),
            }
        }
    }

    /// The categories this view includes.
    pub fn included(&self) -> CategorySet {
        self.included
    }

    /// The included bytes of the scan root: the sum of the included categories' totals.
    pub fn total(&self) -> u64 {
        self.total
    }

    /// The allocated bytes of everything in `id` (itself included) that is in an included
    /// category. `id` is any node of the tree.
    pub fn size(&self, tree: &FileTree, id: NodeId) -> u64 {
        match self.decided(tree, id) {
            Decided::Whole(true) => tree.node(id).allocated_size,
            Decided::Whole(false) => 0,
            Decided::Mixed { bytes, .. } => bytes,
        }
    }

    /// The children of `id` that are in the view, largest first, then by name. A child is in
    /// the view when it has included bytes, or when it is in an included category and holds
    /// nothing at all (an empty file or directory, which the unfiltered tree lists too).
    ///
    /// As in the unfiltered tree, the children add up to less than [`FilteredView::size`] of
    /// `id` by what the directory holds itself (its own blocks), when that is included.
    pub fn children(&self, tree: &FileTree, id: NodeId) -> Vec<Child> {
        let split = match self.decided(tree, id) {
            Decided::Whole(false) => return Vec::new(),
            Decided::Whole(true) => false,
            Decided::Mixed { .. } => true,
        };
        let mut children: Vec<Child> = tree
            .children(id)
            .iter()
            .filter_map(|&child| {
                let size = tree.node(child).allocated_size;
                // Every child of a split directory was walked to.
                let (bytes, shown) = match self.decided.get(&child) {
                    Some(Decided::Whole(included)) if split => (size, *included),
                    Some(Decided::Mixed { bytes, own }) if split => {
                        (*bytes, *bytes > 0 || (*own && size == 0))
                    }
                    _ => (size, true),
                };
                shown.then_some(Child { id: child, bytes })
            })
            .collect();
        children.sort_by(|a, b| {
            b.bytes
                .cmp(&a.bytes)
                .then_with(|| tree.node(a.id).name.cmp(&tree.node(b.id).name))
        });
        children
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{FileNode, ScanStatus};

    const HOME: &str = "/Users/me";
    /// Every directory holds this much itself, as on a real file system.
    const DIR_BLOCK: u64 = 4096;

    /// In-memory tree rooted at `root`; `files` are paths relative to it with their size.
    /// Directory sizes are subtree totals, like the scanner's.
    fn tree(root: &str, files: &[(&str, u64)]) -> FileTree {
        fn push(tree: &mut FileTree, parent: Option<NodeId>, name: &str, kind: FileKind) -> NodeId {
            let id = tree.nodes.len() as NodeId;
            tree.nodes.push(FileNode {
                id,
                parent_id: parent,
                name: name.into(),
                kind,
                logical_size: 0,
                allocated_size: 0,
                modified_at: None,
                identity: None,
                scan_status: ScanStatus::Ok,
            });
            tree.children_index.push(Vec::new());
            if let Some(parent) = parent {
                tree.children_index[parent as usize].push(id);
            }
            id
        }
        fn add(tree: &mut FileTree, mut id: NodeId, bytes: u64) {
            loop {
                tree.nodes[id as usize].allocated_size += bytes;
                match tree.nodes[id as usize].parent_id {
                    Some(parent) => id = parent,
                    None => break,
                }
            }
        }

        let mut tree = FileTree {
            nodes: Vec::new(),
            root_id: 0,
            root_path: PathBuf::from(root),
            children_index: Vec::new(),
        };
        let root_id = push(&mut tree, None, "", FileKind::Directory);
        add(&mut tree, root_id, DIR_BLOCK);
        for (file, bytes) in files {
            let parts: Vec<&str> = file.split('/').collect();
            let mut cur = root_id;
            for (i, part) in parts.iter().enumerate() {
                let existing = tree
                    .children(cur)
                    .iter()
                    .copied()
                    .find(|&child| tree.node(child).name == *part);
                cur = match existing {
                    Some(child) => child,
                    None if i + 1 == parts.len() => {
                        let id = push(&mut tree, Some(cur), part, FileKind::File);
                        add(&mut tree, id, *bytes);
                        id
                    }
                    None => {
                        let id = push(&mut tree, Some(cur), part, FileKind::Directory);
                        add(&mut tree, id, DIR_BLOCK);
                        id
                    }
                };
            }
        }
        tree
    }

    fn bytes(usage: &[Usage], category: Category) -> u64 {
        usage[category as usize].bytes
    }

    fn folders(usage: &[Usage], category: Category) -> Vec<String> {
        usage[category as usize]
            .folders
            .iter()
            .map(|folder| folder.path.display().to_string())
            .collect()
    }

    fn assert_sums_to_root(tree: &FileTree, usage: &[Usage]) {
        let total: u64 = usage.iter().map(|entry| entry.bytes).sum();
        assert_eq!(total, tree.node(tree.root_id).allocated_size);
    }

    const HOME_FILES: &[(&str, u64)] = &[
        ("Applications/Tool.app/bin", 7_000),
        (".Trash/old.zip", 5_000),
        (".npm/_cacache/blob", 30_000),
        (".cargo/registry/crate", 20_000),
        (".zshrc", 100),
        ("Library/Developer/Xcode/DerivedData/x", 60_000),
        ("Library/Caches/app/blob", 40_000),
        ("Library/Logs/a.log", 2_000),
        ("Library/prefs.plist", 300),
        ("code/project/target/bin", 90_000),
        ("Documents/a.pdf", 10_000),
        ("notes.txt", 800),
    ];

    #[test]
    fn scan_root_is_home() {
        let tree = tree(HOME, HOME_FILES);
        let usage = breakdown(&tree, Path::new(HOME));
        assert_sums_to_root(&tree, &usage);
        assert_eq!(
            usage.iter().map(|u| u.category).collect::<Vec<_>>(),
            Category::ALL
        );

        assert_eq!(bytes(&usage, Category::Applications), 7_000 + 2 * DIR_BLOCK);
        assert_eq!(bytes(&usage, Category::Trash), 5_000 + DIR_BLOCK);
        // Home's own block, the two folders, and the two loose files (`.zshrc` is a file,
        // not a dot-directory).
        assert_eq!(
            bytes(&usage, Category::Documents),
            DIR_BLOCK + (90_000 + 3 * DIR_BLOCK) + (10_000 + DIR_BLOCK) + 100 + 800
        );
        assert_eq!(bytes(&usage, Category::Other), 0);

        assert_eq!(
            folders(&usage, Category::Documents),
            ["/Users/me/code", "/Users/me/Documents"]
        );
        assert_eq!(
            folders(&usage, Category::Applications),
            ["/Users/me/Applications"]
        );
        let code = &usage[Category::Documents as usize].folders[0];
        assert_eq!(tree.path_of(code.id), code.path);
        assert_eq!(code.bytes, 90_000 + 3 * DIR_BLOCK);
    }

    #[test]
    fn dot_directories_are_developer_and_trash_is_trash() {
        let tree = tree(HOME, HOME_FILES);
        let usage = breakdown(&tree, Path::new(HOME));

        assert_eq!(
            folders(&usage, Category::Developer),
            [
                "/Users/me/Library/Developer",
                "/Users/me/.npm",
                "/Users/me/.cargo"
            ]
        );
        assert_eq!(
            bytes(&usage, Category::Developer),
            (60_000 + 3 * DIR_BLOCK) + (30_000 + 2 * DIR_BLOCK) + (20_000 + 2 * DIR_BLOCK)
        );
        assert_eq!(folders(&usage, Category::Trash), ["/Users/me/.Trash"]);
    }

    #[test]
    fn library_splits_into_developer_and_system_data() {
        let tree = tree(HOME, HOME_FILES);
        let usage = breakdown(&tree, Path::new(HOME));

        // `~/Library` itself, Caches, Logs and the loose file; not `~/Library/Developer`.
        assert_eq!(
            bytes(&usage, Category::SystemData),
            DIR_BLOCK + (40_000 + 2 * DIR_BLOCK) + (2_000 + DIR_BLOCK) + 300
        );
        assert_eq!(
            folders(&usage, Category::SystemData),
            ["/Users/me/Library/Caches", "/Users/me/Library/Logs"]
        );
    }

    #[test]
    fn scan_root_inside_home() {
        let tree = tree(
            "/Users/me/Library",
            &[
                ("Developer/CoreSimulator/dev", 50_000),
                ("Caches/blob", 40_000),
                ("Application Support/db", 9_000),
                ("prefs.plist", 300),
            ],
        );
        let usage = breakdown(&tree, Path::new(HOME));
        assert_sums_to_root(&tree, &usage);

        assert_eq!(bytes(&usage, Category::Developer), 50_000 + 2 * DIR_BLOCK);
        assert_eq!(
            bytes(&usage, Category::SystemData),
            DIR_BLOCK + (40_000 + DIR_BLOCK) + (9_000 + DIR_BLOCK) + 300
        );
        assert_eq!(bytes(&usage, Category::Documents), 0);
        assert_eq!(
            folders(&usage, Category::SystemData),
            [
                "/Users/me/Library/Caches",
                "/Users/me/Library/Application Support"
            ]
        );

        // A root that is entirely one category is its own only contributor.
        let deep = self::tree("/Users/me/.cargo/registry", &[("crate/src", 1_000)]);
        let usage = breakdown(&deep, Path::new(HOME));
        assert_sums_to_root(&deep, &usage);
        assert_eq!(
            bytes(&usage, Category::Developer),
            deep.node(deep.root_id).allocated_size
        );
        assert_eq!(
            folders(&usage, Category::Developer),
            ["/Users/me/.cargo/registry"]
        );
    }

    #[test]
    fn scan_root_above_home() {
        let tree = tree(
            "/",
            &[
                ("Applications/Safari.app/bin", 80_000),
                ("Library/Caches/blob", 11_000),
                ("private/var/vm/swapfile", 70_000),
                ("System/Library/x", 33_000),
                ("usr/bin/tool", 4_000),
                ("Users/Shared/file", 2_500),
                ("Users/me/.Trash/old", 5_000),
                ("Users/me/.npm/blob", 30_000),
                ("Users/me/Library/Developer/x", 60_000),
                ("Users/me/Library/Caches/y", 40_000),
                ("Users/me/Pictures/a.jpg", 10_000),
            ],
        );
        let usage = breakdown(&tree, Path::new(HOME));
        assert_sums_to_root(&tree, &usage);

        assert_eq!(
            bytes(&usage, Category::Applications),
            80_000 + 2 * DIR_BLOCK
        );
        assert_eq!(bytes(&usage, Category::Trash), 5_000 + DIR_BLOCK);
        assert_eq!(
            bytes(&usage, Category::Developer),
            (30_000 + DIR_BLOCK) + (60_000 + DIR_BLOCK)
        );
        assert_eq!(
            bytes(&usage, Category::SystemData),
            (11_000 + 2 * DIR_BLOCK)
                + (70_000 + 3 * DIR_BLOCK)
                + (33_000 + 2 * DIR_BLOCK)
                + DIR_BLOCK
                + (40_000 + DIR_BLOCK)
        );
        assert_eq!(
            bytes(&usage, Category::Documents),
            DIR_BLOCK + (10_000 + DIR_BLOCK)
        );
        // `/` and `/Users` themselves, `/usr`, `/Users/Shared`.
        assert_eq!(
            bytes(&usage, Category::Other),
            2 * DIR_BLOCK + (4_000 + 2 * DIR_BLOCK) + (2_500 + DIR_BLOCK)
        );
        assert_eq!(
            folders(&usage, Category::SystemData),
            [
                "/private",
                "/Users/me/Library/Caches",
                "/System",
                "/Library"
            ]
        );
        assert_eq!(folders(&usage, Category::Other), ["/usr", "/Users/Shared"]);
        assert_eq!(folders(&usage, Category::Documents), ["/Users/me/Pictures"]);
    }

    /// `count` folders directly in home named `<prefix>NN`, the last one the largest.
    fn numbered(prefix: &str, count: u64) -> FileTree {
        let files: Vec<(String, u64)> = (1..=count)
            .map(|i| (format!("{prefix}{i:02}/file"), i * 1_000))
            .collect();
        let files: Vec<(&str, u64)> = files.iter().map(|(p, b)| (p.as_str(), *b)).collect();
        tree(HOME, &files)
    }

    fn sum(entries: &[Entry]) -> u64 {
        entries.iter().map(Entry::bytes).sum()
    }

    /// The `Other` entry, after checking that there is at most one and that it is last.
    fn rest(entries: &[Entry]) -> Option<Rest> {
        let others: Vec<Rest> = entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Other(rest) => Some(*rest),
                Entry::Folder(_) => None,
            })
            .collect();
        assert!(others.len() <= 1, "more than one Other entry");
        if let Some(last) = entries.last() {
            assert_eq!(others.is_empty(), last.id().is_some(), "Other is last");
        }
        others.first().copied()
    }

    #[test]
    fn folders_are_all_listed_largest_first() {
        let tree = numbered("dir", 14);
        let usage = breakdown(&tree, Path::new(HOME));
        assert_sums_to_root(&tree, &usage);

        let documents = &usage[Category::Documents as usize];
        assert_eq!(documents.folders.len(), 14);
        assert_eq!(documents.folders[0].path, Path::new("/Users/me/dir14"));
        assert_eq!(documents.folders[13].path, Path::new("/Users/me/dir01"));
        assert!(
            documents
                .folders
                .windows(2)
                .all(|pair| pair[0].bytes > pair[1].bytes)
        );
        assert_eq!(documents.bytes, tree.node(tree.root_id).allocated_size);
    }

    #[test]
    fn equal_folders_are_ordered_by_path_and_empty_ones_are_left_out() {
        let mut tree = tree(HOME, &[(".b/x", 500), (".a/x", 500), (".c/x", 900)]);
        // A directory that holds nothing contributes nothing.
        let empty = tree.nodes.len() as NodeId;
        tree.nodes.push(FileNode {
            id: empty,
            parent_id: Some(tree.root_id),
            name: ".empty".into(),
            kind: FileKind::Directory,
            logical_size: 0,
            allocated_size: 0,
            modified_at: None,
            identity: None,
            scan_status: ScanStatus::Ok,
        });
        tree.children_index.push(Vec::new());
        tree.children_index[tree.root_id as usize].push(empty);

        let usage = breakdown(&tree, Path::new(HOME));
        assert_eq!(
            folders(&usage, Category::Developer),
            ["/Users/me/.c", "/Users/me/.a", "/Users/me/.b"]
        );
    }

    #[test]
    fn entries_sum_to_the_category_total_for_every_scan_root() {
        let above: &[(&str, u64)] = &[
            ("Applications/Safari.app/bin", 80_000),
            ("Library/Caches/blob", 11_000),
            ("private/var/vm/swapfile", 70_000),
            ("usr/bin/tool", 4_000),
            ("Users/Shared/file", 2_500),
            ("Users/me/.Trash/old", 5_000),
            ("Users/me/.npm/blob", 30_000),
            ("Users/me/Library/Developer/x", 60_000),
            ("Users/me/Library/Caches/y", 40_000),
            ("Users/me/Library/prefs.plist", 300),
            ("Users/me/Pictures/a.jpg", 10_000),
            ("Users/me/notes.txt", 800),
        ];
        let inside: &[(&str, u64)] = &[
            ("Developer/CoreSimulator/dev", 50_000),
            ("Caches/blob", 40_000),
            ("Application Support/db", 9_000),
            ("prefs.plist", 300),
        ];
        for (root, files) in [
            (HOME, HOME_FILES),
            ("/Users/me/Library", inside),
            ("/", above),
        ] {
            let tree = tree(root, files);
            let usage = breakdown(&tree, Path::new(HOME));
            assert_sums_to_root(&tree, &usage);
            for entry in &usage {
                // Whatever the cap, nothing is lost and nothing is counted twice.
                for max in [0, 1, 2, MAX_FOLDERS, usize::MAX] {
                    let entries = entry.entries(max);
                    assert_eq!(
                        sum(&entries),
                        entry.bytes,
                        "{root} {:?} {max}",
                        entry.category
                    );
                    assert!(entries.iter().all(|e| e.bytes() > 0));
                    rest(&entries);
                    let listed = entries.iter().filter(|e| e.id().is_some()).count();
                    assert_eq!(listed, max.min(entry.folders.len()));
                }
                assert_eq!(entry.entries(MAX_FOLDERS).is_empty(), entry.bytes == 0);
            }
        }
    }

    #[test]
    fn loose_bytes_are_in_the_other_entry() {
        let tree = tree(HOME, HOME_FILES);
        let usage = breakdown(&tree, Path::new(HOME));

        // System Data: `~/Library` itself and the loose file in it are in no folder.
        let entries = usage[Category::SystemData as usize].entries(MAX_FOLDERS);
        assert_eq!(entries.len(), 3);
        assert_eq!(
            rest(&entries),
            Some(Rest {
                bytes: DIR_BLOCK + 300,
                folders: 0,
                folder_bytes: 0,
                loose_bytes: DIR_BLOCK + 300,
            })
        );
        assert_eq!(rest(&entries).unwrap().describe(), "loose files");

        // Developer is made of whole folders only: nothing is left over.
        let entries = usage[Category::Developer as usize].entries(MAX_FOLDERS);
        assert_eq!(entries.len(), 3);
        assert_eq!(rest(&entries), None);

        // A real entry carries the node to open.
        let Entry::Folder(first) = &entries[0] else {
            panic!("not a folder")
        };
        assert_eq!(tree.path_of(first.id), first.path);
        assert_eq!(entries[0].id(), Some(first.id));
    }

    #[test]
    fn folders_beyond_the_cap_become_one_other_entry() {
        // 14 dot-directories: Developer, and no loose bytes in that category.
        let tree = numbered(".tool", 14);
        let usage = breakdown(&tree, Path::new(HOME));
        let developer = &usage[Category::Developer as usize];

        let entries = developer.entries(MAX_FOLDERS);
        assert_eq!(entries.len(), MAX_FOLDERS + 1);
        assert_eq!(sum(&entries), developer.bytes);
        // The four smallest: 1, 2, 3 and 4 KB, each with its directory block.
        let merged = 10_000 + 4 * DIR_BLOCK;
        assert_eq!(
            rest(&entries),
            Some(Rest {
                bytes: merged,
                folders: 4,
                folder_bytes: merged,
                loose_bytes: 0,
            })
        );
        assert_eq!(rest(&entries).unwrap().describe(), "4 more folders");
        // The listed ones are the largest, in order: the head of `folders`.
        let listed: Vec<&Folder> = entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Folder(folder) => Some(folder),
                Entry::Other(_) => None,
            })
            .collect();
        assert_eq!(listed[0].path, Path::new("/Users/me/.tool14"));
        assert_eq!(listed[9].path, Path::new("/Users/me/.tool05"));
        assert!(listed.iter().copied().eq(&developer.folders[..MAX_FOLDERS]));
        assert!(listed.windows(2).all(|pair| pair[0].bytes > pair[1].bytes));

        // A smaller cap moves more folders into the same single entry.
        let top3 = developer.entries(3);
        assert_eq!(top3.len(), 4);
        assert_eq!(rest(&top3).unwrap().folders, 11);
        assert_eq!(sum(&top3), developer.bytes);

        // Merged folders and loose bytes share the one entry.
        let documents = breakdown(&numbered("dir", 14), Path::new(HOME));
        let entries = documents[Category::Documents as usize].entries(MAX_FOLDERS);
        let other = rest(&entries).unwrap();
        assert_eq!((other.folders, other.loose_bytes), (4, DIR_BLOCK));
        assert_eq!(other.bytes, other.folder_bytes + other.loose_bytes);
        assert_eq!(other.describe(), "4 more folders and loose files");
    }

    #[test]
    fn exactly_the_cap_gives_no_other_entry() {
        let tree = numbered(".tool", MAX_FOLDERS as u64);
        let usage = breakdown(&tree, Path::new(HOME));
        let developer = &usage[Category::Developer as usize];

        let entries = developer.entries(MAX_FOLDERS);
        assert_eq!(entries.len(), MAX_FOLDERS);
        assert_eq!(rest(&entries), None);
        assert_eq!(sum(&entries), developer.bytes);
        // One fewer listed: the smallest becomes the entry.
        let fewer = developer.entries(MAX_FOLDERS - 1);
        assert_eq!(rest(&fewer).unwrap().describe(), "1 more folder");
    }

    const INSIDE_FILES: &[(&str, u64)] = &[
        ("Developer/CoreSimulator/dev", 50_000),
        ("Caches/blob", 40_000),
        ("Application Support/db", 9_000),
        ("Application Support/empty", 0),
        ("prefs.plist", 300),
    ];

    const ABOVE_FILES: &[(&str, u64)] = &[
        ("Applications/Safari.app/bin", 80_000),
        ("Library/Caches/blob", 11_000),
        ("private/var/vm/swapfile", 70_000),
        ("System/Library/x", 33_000),
        ("usr/bin/tool", 4_000),
        ("Users/Shared/file", 2_500),
        ("Users/me/.Trash/old", 5_000),
        ("Users/me/.npm/blob", 30_000),
        ("Users/me/Library/Developer/x", 60_000),
        ("Users/me/Library/Caches/y", 40_000),
        ("Users/me/Library/prefs.plist", 300),
        ("Users/me/Pictures/a.jpg", 10_000),
        ("Users/me/notes.txt", 800),
        ("Users/me/empty.txt", 0),
    ];

    /// A scan of home, of a folder inside home, and of a root above home.
    fn fixtures() -> [FileTree; 3] {
        [
            tree(HOME, HOME_FILES),
            tree("/Users/me/Library", INSIDE_FILES),
            tree("/", ABOVE_FILES),
        ]
    }

    fn subsets() -> impl Iterator<Item = CategorySet> {
        (0u8..64).map(|bits| {
            Category::ALL
                .into_iter()
                .filter(|&category| bits & (1 << category as u8) != 0)
                .collect()
        })
    }

    fn id_of(tree: &FileTree, rel: &str) -> NodeId {
        tree.find(&tree.root_path.join(rel))
            .unwrap_or_else(|| panic!("{rel} is not in the tree"))
    }

    /// The names of `children`, in order.
    fn names(tree: &FileTree, children: &[Child]) -> Vec<String> {
        children
            .iter()
            .map(|child| tree.node(child.id).name.to_string_lossy().into_owned())
            .collect()
    }

    /// The tree's own children of `id` in the list order: largest first, then by name.
    fn sorted_children(tree: &FileTree, id: NodeId) -> Vec<Child> {
        let mut children: Vec<Child> = tree
            .children(id)
            .iter()
            .map(|&id| Child {
                id,
                bytes: tree.node(id).allocated_size,
            })
            .collect();
        children.sort_by(|a, b| {
            b.bytes
                .cmp(&a.bytes)
                .then_with(|| tree.node(a.id).name.cmp(&tree.node(b.id).name))
        });
        children
    }

    /// Whether the category of what `id` holds itself is in `set`, by its path alone.
    fn own_included(tree: &FileTree, id: NodeId, set: CategorySet) -> bool {
        let is_dir = tree.node(id).kind == FileKind::Directory;
        set.contains(classify(&tree.path_of(id), is_dir, Path::new(HOME)).0)
    }

    /// What `id` holds itself: a file's bytes, a directory's own blocks.
    fn own_bytes(tree: &FileTree, id: NodeId) -> u64 {
        let below: u64 = tree
            .children(id)
            .iter()
            .map(|&child| tree.node(child).allocated_size)
            .sum();
        tree.node(id).allocated_size - below
    }

    /// The included bytes of `id`, by classifying every node below it on its own.
    fn slow_size(tree: &FileTree, id: NodeId, set: CategorySet) -> u64 {
        let own = match own_included(tree, id, set) {
            true => own_bytes(tree, id),
            false => 0,
        };
        let below: u64 = tree
            .children(id)
            .iter()
            .map(|&child| slow_size(tree, child, set))
            .sum();
        own + below
    }

    #[test]
    fn every_category_included_is_the_tree_itself() {
        for tree in fixtures() {
            let view = FilteredView::new(&tree, Path::new(HOME), CategorySet::all());
            assert!(view.included().is_all());
            assert_eq!(view.total(), tree.node(tree.root_id).allocated_size);
            for node in &tree.nodes {
                assert_eq!(view.size(&tree, node.id), node.allocated_size);
                // Empty files included: nothing of the tree is missing.
                assert_eq!(
                    view.children(&tree, node.id),
                    sorted_children(&tree, node.id)
                );
            }
        }
    }

    #[test]
    fn every_subset_agrees_with_the_breakdown_and_with_node_by_node_classification() {
        for tree in fixtures() {
            let usage = breakdown(&tree, Path::new(HOME));
            for set in subsets() {
                let view = FilteredView::new(&tree, Path::new(HOME), set);
                let root = &tree.root_path;
                let expected: u64 = set.iter().map(|category| bytes(&usage, category)).sum();
                assert_eq!(view.total(), expected, "{root:?} {set}");
                assert_eq!(view.size(&tree, tree.root_id), expected, "{root:?} {set}");

                for node in &tree.nodes {
                    let id = node.id;
                    let size = view.size(&tree, id);
                    assert_eq!(size, slow_size(&tree, id, set), "{root:?} {set} {id}");

                    let shown: Vec<Child> = sorted_children(&tree, id)
                        .into_iter()
                        .map(|child| Child {
                            id: child.id,
                            bytes: slow_size(&tree, child.id, set),
                        })
                        .filter(|child| {
                            child.bytes > 0
                                || (tree.node(child.id).allocated_size == 0
                                    && own_included(&tree, child.id, set))
                        })
                        .collect();
                    let children = view.children(&tree, id);
                    assert!(children.windows(2).all(|w| w[0].bytes >= w[1].bytes));
                    let mut sorted = children.clone();
                    sorted.sort_by_key(|child| child.id);
                    let mut expected = shown;
                    expected.sort_by_key(|child| child.id);
                    assert_eq!(sorted, expected, "{root:?} {set} {id}");

                    // The children and what the directory holds itself add up to it.
                    let own = match own_included(&tree, id, set) {
                        true => own_bytes(&tree, id),
                        false => 0,
                    };
                    let listed: u64 = children.iter().map(|child| child.bytes).sum();
                    assert_eq!(listed + own, size, "{root:?} {set} {id}");
                }
            }
        }
    }

    #[test]
    fn excluding_a_category_removes_its_subtrees_and_shrinks_what_contained_them() {
        let tree = tree(HOME, HOME_FILES);
        let usage = breakdown(&tree, Path::new(HOME));
        let root_size = tree.node(tree.root_id).allocated_size;
        let library = id_of(&tree, "Library");
        let library_size = tree.node(library).allocated_size;

        let mut set = CategorySet::all();
        set.toggle(Category::Documents);
        let view = FilteredView::new(&tree, Path::new(HOME), set);
        // `code`, `Documents`, `notes.txt` and `.zshrc` are gone; home's own block with them.
        assert_eq!(
            names(&tree, &view.children(&tree, tree.root_id)),
            ["Library", ".npm", ".cargo", "Applications", ".Trash"]
        );
        assert_eq!(
            view.total(),
            root_size - bytes(&usage, Category::Documents)
        );
        assert_eq!(view.size(&tree, id_of(&tree, "code")), 0);
        assert_eq!(view.size(&tree, id_of(&tree, "code/project/target")), 0);
        assert!(view.children(&tree, id_of(&tree, "code")).is_empty());
        // `~/Library` holds no Documents: unchanged.
        assert_eq!(view.size(&tree, library), library_size);
        assert_eq!(
            view.children(&tree, library),
            sorted_children(&tree, library)
        );

        let mut set = CategorySet::all();
        set.toggle(Category::Developer);
        let view = FilteredView::new(&tree, Path::new(HOME), set);
        assert_eq!(
            names(&tree, &view.children(&tree, tree.root_id)),
            ["code", "Library", "Applications", "Documents", ".Trash", "notes.txt", ".zshrc"]
        );
        assert_eq!(
            view.total(),
            root_size - bytes(&usage, Category::Developer)
        );
        // `~/Library` shrinks by `~/Library/Developer`, the only Developer bytes under it.
        let developer = tree.node(id_of(&tree, "Library/Developer")).allocated_size;
        assert_eq!(view.size(&tree, library), library_size - developer);
        assert_eq!(
            names(&tree, &view.children(&tree, library)),
            ["Caches", "Logs", "prefs.plist"]
        );
    }

    #[test]
    fn below_a_single_category_node_sizes_are_the_trees() {
        let tree = tree(HOME, HOME_FILES);
        let view = FilteredView::new(
            &tree,
            Path::new(HOME),
            CategorySet::parse("developer,system-data").unwrap(),
        );
        for rel in [
            ".npm",
            ".npm/_cacache",
            ".npm/_cacache/blob",
            "Library/Caches/app",
            "Library/Developer/Xcode/DerivedData",
        ] {
            let id = id_of(&tree, rel);
            assert_eq!(view.size(&tree, id), tree.node(id).allocated_size, "{rel}");
            assert_eq!(view.children(&tree, id), sorted_children(&tree, id), "{rel}");
        }
        // Only the split directories and their children are walked to: home, `~/Library`,
        // the 8 other children of home and the 4 children of `~/Library`.
        assert_eq!(view.decided.len(), 14);
        assert!(tree.nodes.len() > 30);
    }

    #[test]
    fn a_directory_with_nothing_included_is_not_listed() {
        let tree = tree("/", ABOVE_FILES);
        let view = FilteredView::new(&tree, Path::new(HOME), CategorySet::parse("trash").unwrap());
        // `/Users` and home are listed for the Trash inside them, at its size.
        let trash = 5_000 + DIR_BLOCK;
        assert_eq!(view.total(), trash);
        assert_eq!(
            view.children(&tree, tree.root_id),
            [Child {
                id: id_of(&tree, "Users"),
                bytes: trash
            }]
        );
        assert_eq!(names(&tree, &view.children(&tree, id_of(&tree, "Users"))), ["me"]);
        // `~/Library` holds bytes, none of them included; `empty.txt` is Documents.
        assert_eq!(
            names(&tree, &view.children(&tree, id_of(&tree, "Users/me"))),
            [".Trash"]
        );
        assert_eq!(view.size(&tree, id_of(&tree, "Users/me/Library")), 0);
        assert!(view.children(&tree, id_of(&tree, "Users/me/Library")).is_empty());

        // An empty file is listed with its category, as the unfiltered tree lists it.
        let view =
            FilteredView::new(&tree, Path::new(HOME), CategorySet::parse("documents").unwrap());
        assert_eq!(
            names(&tree, &view.children(&tree, id_of(&tree, "Users/me"))),
            ["Pictures", "notes.txt", "empty.txt"]
        );
    }

    #[test]
    fn no_category_included_is_an_empty_root() {
        for tree in fixtures() {
            let view = FilteredView::new(&tree, Path::new(HOME), CategorySet::none());
            assert_eq!(view.total(), 0);
            for node in &tree.nodes {
                assert_eq!(view.size(&tree, node.id), 0);
                assert!(view.children(&tree, node.id).is_empty());
            }
        }
    }

    #[test]
    fn category_set_toggles_parses_and_formats_in_the_canonical_order() {
        let mut set = CategorySet::all();
        assert!(set.is_all());
        assert_eq!(set.iter().collect::<Vec<_>>(), Category::ALL);
        assert_eq!(
            set.to_string(),
            "applications,documents,developer,system-data,trash,other"
        );

        set.toggle(Category::Documents);
        assert!(!set.is_all() && !set.contains(Category::Documents));
        assert!(set.contains(Category::Developer));
        assert_eq!(set.to_string(), "applications,developer,system-data,trash,other");
        set.toggle(Category::Documents);
        assert_eq!(set, CategorySet::all());

        let mut none = CategorySet::none();
        assert_eq!((none.iter().count(), none.to_string().as_str()), (0, ""));
        assert!(Category::ALL.iter().all(|&category| !none.contains(category)));
        for category in Category::ALL {
            none.toggle(category);
        }
        assert_eq!(none, CategorySet::all());

        // Any order, any letter case, repeats: one set, formatted in the canonical order.
        let set = CategorySet::parse("System-Data, developer,TRASH,developer").unwrap();
        assert_eq!(
            set.iter().collect::<Vec<_>>(),
            [Category::Developer, Category::SystemData, Category::Trash]
        );
        assert_eq!(set.to_string(), "developer,system-data,trash");
        assert_eq!(
            [Category::Trash, Category::Developer, Category::SystemData]
                .into_iter()
                .collect::<CategorySet>(),
            set
        );
        for set in subsets().filter(|set| *set != CategorySet::none()) {
            assert_eq!(CategorySet::parse(&set.to_string()), Ok(set));
        }
        for (text, bad) in [("", ""), ("developer,", ""), ("developer,apps", "apps")] {
            assert_eq!(CategorySet::parse(text), Err(CategoryError(bad.into())));
        }
    }

    /// Timing of a view over at least 1,000,000 nodes. Run it in a release build:
    /// `cargo test --release -p shift-out-core -- app::categories --ignored --nocapture`.
    #[test]
    #[ignore = "a timing, not a check of behaviour"]
    fn timing_of_a_view_over_a_million_nodes() {
        const NODES: usize = 1_000_000;
        let mut tree = FileTree {
            nodes: Vec::with_capacity(NODES),
            root_id: 0,
            root_path: PathBuf::from("/"),
            children_index: Vec::with_capacity(NODES),
        };
        let mut push = |parent: Option<NodeId>, name: String, kind: FileKind| -> NodeId {
            let id = tree.nodes.len() as NodeId;
            tree.nodes.push(FileNode {
                id,
                parent_id: parent,
                name: name.into(),
                kind,
                logical_size: 0,
                allocated_size: 4096,
                modified_at: None,
                identity: None,
                scan_status: ScanStatus::Ok,
            });
            tree.children_index.push(Vec::new());
            if let Some(parent) = parent {
                tree.children_index[parent as usize].push(id);
            }
            id
        };
        let dir = FileKind::Directory;
        let root = push(None, String::new(), dir);
        let mut tops = Vec::new();
        // The newest node; `push` holds the tree.
        let mut last = root;
        for name in ["Applications", "Library", "private", "System", "usr"] {
            tops.push(push(Some(root), name.into(), dir));
        }
        let users = push(Some(root), "Users".into(), dir);
        let home = push(Some(users), "me".into(), dir);
        let library = push(Some(home), "Library".into(), dir);
        for i in 0..300 {
            tops.push(push(Some(library), format!("lib{i:03}"), dir));
        }
        tops.push(push(Some(library), "Developer".into(), dir));
        for i in 0..40 {
            tops.push(push(Some(home), format!("dir{i:02}"), dir));
            tops.push(push(Some(home), format!(".tool{i:02}"), dir));
            last = push(Some(home), format!("file{i:02}"), FileKind::File);
        }
        // Fill the single-category folders breadth-first, 8 directories and 8 files each.
        let mut next = 0;
        while (last as usize) + 1 < NODES {
            let parent = tops[next];
            next += 1;
            for i in 0..8 {
                tops.push(push(Some(parent), format!("d{i}"), dir));
                last = push(Some(parent), format!("f{i}"), FileKind::File);
            }
        }
        // Directory sizes are subtree totals: children come after their parent.
        for id in (1..tree.nodes.len()).rev() {
            let parent = tree.nodes[id].parent_id.unwrap() as usize;
            tree.nodes[parent].allocated_size += tree.nodes[id].allocated_size;
        }

        let home_path = Path::new(HOME);
        let mut set = CategorySet::all();
        set.toggle(Category::Documents);
        let started = std::time::Instant::now();
        let view = FilteredView::new(&tree, home_path, set);
        let built = started.elapsed();
        let children = view.children(&tree, tree.root_id);
        let answered = started.elapsed();
        let deepest = (tree.nodes.len() - 1) as NodeId;
        let started = std::time::Instant::now();
        let size = view.size(&tree, deepest);
        let looked_up = started.elapsed();

        let usage = breakdown(&tree, home_path);
        assert_eq!(
            view.total(),
            tree.nodes[0].allocated_size - bytes(&usage, Category::Documents)
        );
        assert_eq!((children.len(), size), (6, 4096));
        eprintln!(
            "{} nodes: view built in {built:?} walking to {} of them; with the root's {} \
             children {answered:?}; the size of the deepest node in {looked_up:?}",
            tree.nodes.len(),
            view.decided.len(),
            children.len()
        );
    }

    #[test]
    fn category_names_parse_in_any_case() {
        for category in Category::ALL {
            assert_eq!(Category::parse(category.id()), Ok(category));
            assert_eq!(Category::parse(&category.id().to_uppercase()), Ok(category));
        }
        assert_eq!(Category::parse("System-Data"), Ok(Category::SystemData));
        assert_eq!(Category::parse(" trash "), Ok(Category::Trash));
        for text in ["", "system data", "systemdata", "apps", "developers"] {
            assert_eq!(Category::parse(text), Err(CategoryError(text.into())));
        }
        assert_eq!(
            Category::parse("apps").unwrap_err().to_string(),
            "`apps` is not a storage category; the categories are applications, documents, \
             developer, system-data, trash, other"
        );
    }
}
