//! Disk Analyzer logic: what one directory looks like, and moving between directories.

use shift_out_core::model::{FileKind, FileTree, NodeId};

use crate::sunburst::{self, Child, Segment, Source};

pub const RINGS: u8 = 3;
/// Segments narrower than this are merged into "Other".
pub const MIN_ANGLE: f64 = 0.035;

impl Source for FileTree {
    fn children(&self, id: u32) -> Vec<Child> {
        FileTree::children(self, id)
            .iter()
            .map(|&child| {
                let node = self.node(child);
                Child {
                    id: child,
                    size: node.allocated_size,
                    is_dir: node.kind == FileKind::Directory,
                }
            })
            .collect()
    }

    fn name(&self, id: u32) -> String {
        name_of(self, id)
    }
}

pub fn name_of(tree: &FileTree, id: NodeId) -> String {
    if id == tree.root_id {
        match tree.root_path.file_name() {
            Some(name) => name.to_string_lossy().into_owned(),
            None => tree.root_path.display().to_string(),
        }
    } else {
        tree.node(id).name.to_string_lossy().into_owned()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: NodeId,
    pub name: String,
    pub size: u64,
    /// Fraction of the directory's size, 0..=1.
    pub share: f32,
    pub is_dir: bool,
}

/// Everything the analyzer shows for one directory. Built once per directory and cached.
#[derive(Debug, Clone, PartialEq)]
pub struct DirView {
    pub dir: NodeId,
    pub size: u64,
    pub segments: Vec<Segment>,
    /// Direct children, largest first.
    pub rows: Vec<Row>,
}

pub fn dir_view(tree: &FileTree, dir: NodeId) -> DirView {
    let size = tree.node(dir).allocated_size;
    let mut rows: Vec<Row> = Source::children(tree, dir)
        .into_iter()
        .map(|child| Row {
            id: child.id,
            name: name_of(tree, child.id),
            size: child.size,
            share: if size == 0 {
                0.0
            } else {
                (child.size as f64 / size as f64).min(1.0) as f32
            },
            is_dir: child.is_dir,
        })
        .collect();
    rows.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name.cmp(&b.name)));
    DirView {
        dir,
        size,
        segments: sunburst::layout(tree, dir, RINGS, MIN_ANGLE),
        rows,
    }
}

/// The directory to show after a click on `target`: `target` if it is a directory of this
/// tree, otherwise `current` (files and stale ids do not navigate).
pub fn enter(tree: &FileTree, current: NodeId, target: NodeId) -> NodeId {
    match tree.nodes.get(target as usize) {
        Some(node) if node.kind == FileKind::Directory => target,
        _ => current,
    }
}

/// From the scan root down to `current`, inclusive. Clicking an entry navigates to its id.
pub fn breadcrumb(tree: &FileTree, current: NodeId) -> Vec<(NodeId, String)> {
    let mut trail = vec![(current, name_of(tree, current))];
    let mut cursor = current;
    while cursor != tree.root_id {
        match tree.node(cursor).parent_id {
            Some(parent) => {
                trail.push((parent, name_of(tree, parent)));
                cursor = parent;
            }
            None => break,
        }
    }
    trail.reverse();
    trail
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::AtomicBool;

    use shift_out_core::scanner::{self, ScanOptions};

    fn scan(files: &[(&str, usize)]) -> (tempfile::TempDir, FileTree) {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for (file, len) in files {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, vec![b'x'; *len]).unwrap();
        }
        let result = scanner::scan(
            &root,
            &ScanOptions::default(),
            &AtomicBool::new(false),
            &mut |_| {},
        );
        (dir, result.tree)
    }

    fn id(tree: &FileTree, rel: &str) -> NodeId {
        tree.find(&tree.root_path.join(rel)).unwrap()
    }

    const FILES: &[(&str, usize)] = &[
        ("big/deep/blob", 400_000),
        ("big/note.txt", 50_000),
        ("small/a", 20_000),
        ("top.bin", 100_000),
    ];

    #[test]
    fn drill_down_enters_directories_only() {
        let (_dir, tree) = scan(FILES);
        let root = tree.root_id;
        let big = id(&tree, "big");
        let deep = id(&tree, "big/deep");

        assert_eq!(enter(&tree, root, big), big);
        // A chart segment on an outer ring is a grandchild: one click may go two levels down.
        assert_eq!(enter(&tree, root, deep), deep);
        // Files and ids that are not in the tree leave the view where it is.
        assert_eq!(enter(&tree, big, id(&tree, "big/note.txt")), big);
        assert_eq!(enter(&tree, big, 9_999_999), big);
    }

    #[test]
    fn breadcrumb_runs_from_root_to_current_and_navigates_back_up() {
        let (_dir, tree) = scan(FILES);
        let deep = id(&tree, "big/deep");
        let trail = breadcrumb(&tree, deep);
        let root_name = tree
            .root_path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();

        let names: Vec<&str> = trail.iter().map(|(_, name)| name.as_str()).collect();
        assert_eq!(names, [root_name.as_str(), "big", "deep"]);
        assert_eq!(trail[0].0, tree.root_id);

        // Clicking the middle entry goes up one level; its own trail ends there.
        let up = enter(&tree, deep, trail[1].0);
        assert_eq!(up, id(&tree, "big"));
        assert_eq!(breadcrumb(&tree, up).len(), 2);
        assert_eq!(breadcrumb(&tree, tree.root_id).len(), 1);
    }

    #[test]
    fn rows_are_the_direct_children_largest_first() {
        let (_dir, tree) = scan(FILES);
        let view = dir_view(&tree, tree.root_id);

        let names: Vec<&str> = view.rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names, ["big", "top.bin", "small"]);
        assert!(view.rows[0].is_dir && !view.rows[1].is_dir);
        assert!(
            view.rows
                .windows(2)
                .all(|pair| pair[0].size >= pair[1].size)
        );
        assert!(view.rows.iter().all(|row| (0.0..=1.0).contains(&row.share)));
        assert_eq!(view.size, tree.node(tree.root_id).allocated_size);
    }

    #[test]
    fn chart_covers_the_current_directory_and_points_at_real_directories() {
        let (_dir, tree) = scan(FILES);
        let view = dir_view(&tree, id(&tree, "big"));

        let inner: Vec<_> = view.segments.iter().filter(|s| s.ring == 0).collect();
        let sum: f64 = inner.iter().map(|s| s.end - s.start).sum();
        assert!((sum - std::f64::consts::TAU).abs() < 1e-9);
        assert!(view.segments.iter().all(|s| s.ring < RINGS));
        for segment in &view.segments {
            if let Some(dir) = segment.dir {
                assert!(
                    tree.path_of(dir)
                        .starts_with(Path::new(&tree.root_path).join("big"))
                );
            }
        }
    }
}
