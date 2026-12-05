//! Storage categories for the Disk Analyzer bar, decided by path only. See the table in
//! `spec/architecture.md`. No UI types.

use std::path::{Path, PathBuf};

use shift_out_core::model::{FileKind, FileTree, NodeId};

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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub id: NodeId,
    pub path: PathBuf,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usage {
    pub category: Category,
    /// Allocated bytes inside the scanned tree.
    pub bytes: u64,
    /// The topmost directories that are entirely in this category, largest first,
    /// at most [`MAX_FOLDERS`].
    pub folders: Vec<Folder>,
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
            if is_dir {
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
        entry.folders.truncate(MAX_FOLDERS);
    }
    usage.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use shift_out_core::model::{FileNode, ScanStatus};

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

    #[test]
    fn folders_are_sorted_and_capped() {
        let files: Vec<(String, u64)> = (1..=14u64)
            .map(|i| (format!("dir{i:02}/file"), i * 1_000))
            .collect();
        let files: Vec<(&str, u64)> = files.iter().map(|(p, b)| (p.as_str(), *b)).collect();
        let tree = tree(HOME, &files);
        let usage = breakdown(&tree, Path::new(HOME));
        assert_sums_to_root(&tree, &usage);

        let documents = &usage[Category::Documents as usize];
        assert_eq!(documents.folders.len(), MAX_FOLDERS);
        assert_eq!(documents.folders[0].path, Path::new("/Users/me/dir14"));
        assert_eq!(documents.folders[9].path, Path::new("/Users/me/dir05"));
        assert!(
            documents
                .folders
                .windows(2)
                .all(|pair| pair[0].bytes > pair[1].bytes)
        );
        // The cap only limits the list, not the total.
        assert_eq!(documents.bytes, tree.node(tree.root_id).allocated_size);
    }
}
