//! Disk Analyzer logic: which categories are included, what one directory looks like with
//! only those counted, and moving between directories. Which bytes count and which items
//! are listed is the core's (`app::FilteredView`).

use std::path::{Path, PathBuf};
use std::rc::Rc;

use shift_out_core::app::{Category, CategorySet, FilteredView};
use shift_out_core::model::{FileKind, FileTree, NodeId};

use crate::sunburst::{self, Child, Label, LabelStyle, Segment, Source};

pub const RINGS: u8 = 3;
/// Segments narrower than this are merged into "Other".
pub const MIN_ANGLE: f64 = 0.035;
/// Ring boundaries in pixels from the chart centre: the hole, then the outer edge of each
/// ring.
pub const RING_BOUNDS: [f64; RINGS as usize + 1] = [72.0, 122.0, 166.0, 205.0];
/// How the names on the chart's segments are measured and drawn.
pub const LABEL: LabelStyle = LabelStyle {
    font_size: 11.0,
    line_height: 14.0,
    pad: 3.0,
    min_chars: 3,
};

/// The tree as a filtered view shows it: the listed children at their included sizes.
struct Included<'a> {
    tree: &'a FileTree,
    filter: &'a FilteredView,
}

impl Source for Included<'_> {
    fn children(&self, id: u32) -> Vec<Child> {
        self.filter
            .children(self.tree, id)
            .into_iter()
            .map(|child| Child {
                id: child.id,
                size: child.bytes,
                is_dir: self.tree.node(child.id).kind == FileKind::Directory,
            })
            .collect()
    }

    fn name(&self, id: u32) -> String {
        name_of(self.tree, id)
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
    /// The included bytes of the item.
    pub size: u64,
    /// Fraction of the directory's included size, 0..=1.
    pub share: f32,
    /// True when a click opens the row.
    pub is_dir: bool,
}

/// Everything the analyzer shows for one directory under one set of categories. Built once
/// per directory and set, and cached.
#[derive(Debug, Clone, PartialEq)]
pub struct DirView {
    pub dir: NodeId,
    /// The centre of the chart: the directory's name.
    pub title: String,
    /// The directory's included size.
    pub size: u64,
    pub segments: Vec<Segment>,
    /// The names drawn on `segments`.
    pub labels: Vec<Label>,
    /// The directory's listed children, largest first: `FilteredView::children`. The
    /// chart's first ring is the same items in the same order, up to the ones merged into
    /// its "Other" segment.
    pub rows: Vec<Row>,
    /// True when the scan holds something and no included category does: there is nothing
    /// to chart or list.
    pub nothing_included: bool,
}

impl DirView {
    /// `size` as a fraction of the directory's included size, 0..=1.
    pub fn share(&self, size: u64) -> f32 {
        share(size, self.size)
    }

    /// The first-ring segment that stands for row `row`, if it has one of its own (a row
    /// merged into "Other" has none).
    pub fn segment_of_row(&self, row: usize) -> Option<usize> {
        let id = self.rows.get(row)?.id;
        self.segments
            .iter()
            .position(|segment| segment.ring == 0 && segment.id == Some(id))
    }

    /// The node whose row segment `segment` stands for: a first-ring segment of one item.
    pub fn row_of_segment(&self, segment: usize) -> Option<NodeId> {
        let segment = self.segments.get(segment)?;
        segment.id.filter(|_| segment.ring == 0)
    }
}

fn share(size: u64, of: u64) -> f32 {
    if of == 0 {
        0.0
    } else {
        (size as f64 / of as f64).min(1.0) as f32
    }
}

fn dir_view(tree: &FileTree, filter: &FilteredView, dir: NodeId) -> DirView {
    let size = filter.size(tree, dir);
    let rows = filter
        .children(tree, dir)
        .into_iter()
        .map(|child| Row {
            id: child.id,
            name: name_of(tree, child.id),
            size: child.bytes,
            share: share(child.bytes, size),
            is_dir: tree.node(child.id).kind == FileKind::Directory,
        })
        .collect();
    let segments = sunburst::layout(&Included { tree, filter }, dir, RINGS, MIN_ANGLE);
    DirView {
        dir,
        title: name_of(tree, dir),
        size,
        labels: sunburst::labels(&segments, &RING_BOUNDS, &LABEL),
        segments,
        rows,
        nothing_included: filter.total() == 0 && tree.node(tree.root_id).allocated_size > 0,
    }
}

/// `dir`, or the nearest directory above it that the view still lists; the scan root at
/// worst. Walks down from the root for as long as the next directory is among the listed
/// children.
fn surviving(tree: &FileTree, filter: &FilteredView, dir: NodeId) -> NodeId {
    let mut chain = vec![dir];
    while let Some(parent) = tree.node(chain[chain.len() - 1]).parent_id {
        chain.push(parent);
    }
    let mut at = tree.root_id;
    for &next in chain.iter().rev().skip(1) {
        if !filter
            .children(tree, at)
            .iter()
            .any(|child| child.id == next)
        {
            break;
        }
        at = next;
    }
    at
}

/// The trail from the scan root down to `dir`, each directory with its name.
pub fn breadcrumb(tree: &FileTree, dir: NodeId) -> Vec<(NodeId, String)> {
    let mut trail = Vec::new();
    let mut cursor = Some(dir);
    while let Some(id) = cursor {
        trail.push((id, name_of(tree, id)));
        cursor = tree.node(id).parent_id;
    }
    trail.reverse();
    trail
}

/// The Disk Analyzer of one scan: the included categories and the directory on screen. A
/// new scan gets a new one, so it starts with every category included, at the scan root.
#[derive(Debug, Clone)]
pub struct Explorer {
    home: PathBuf,
    filter: FilteredView,
    view: Rc<DirView>,
}

impl Explorer {
    pub fn new(tree: &FileTree, home: &Path) -> Explorer {
        let filter = FilteredView::new(tree, home, CategorySet::all());
        let view = Rc::new(dir_view(tree, &filter, tree.root_id));
        Explorer {
            home: home.to_path_buf(),
            filter,
            view,
        }
    }

    /// The categories counted in the chart and the list.
    pub fn included(&self) -> CategorySet {
        self.filter.included()
    }

    /// What is on screen.
    pub fn view(&self) -> &Rc<DirView> {
        &self.view
    }

    /// A click on `target` (a row, a chart segment or a breadcrumb entry): goes into it if
    /// it is a directory of this tree. Files and stale ids do not navigate. Returns whether
    /// the view changed.
    pub fn open(&mut self, tree: &FileTree, target: NodeId) -> bool {
        let is_dir = tree
            .nodes
            .get(target as usize)
            .is_some_and(|node| node.kind == FileKind::Directory);
        if !is_dir || target == self.view.dir {
            return false;
        }
        self.view = Rc::new(dir_view(tree, &self.filter, target));
        true
    }

    /// A click on a category's legend item: excludes it if it is included, includes it if
    /// it is not.
    pub fn toggle(&mut self, tree: &FileTree, category: Category) {
        let mut included = self.included();
        included.toggle(category);
        self.include(tree, included);
    }

    /// The "Include all" action.
    pub fn include_all(&mut self, tree: &FileTree) {
        self.include(tree, CategorySet::all());
    }

    /// Counts `included` only. The directory on screen stays if the view still lists it;
    /// otherwise the nearest directory above it that is listed takes its place.
    fn include(&mut self, tree: &FileTree, included: CategorySet) {
        self.filter = FilteredView::new(tree, &self.home, included);
        let dir = surviving(tree, &self.filter, self.view.dir);
        self.view = Rc::new(dir_view(tree, &self.filter, dir));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::AtomicBool;

    use shift_out_core::app;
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

    /// A home: the scan root is the home directory, so `Library` is System Data (except
    /// `Library/Developer`), dot-directories are Developer and the rest is Documents.
    const HOME_FILES: &[(&str, usize)] = &[
        ("Library/Caches/app/blob", 300_000),
        ("Library/Caches/other.bin", 30_000),
        ("Library/Logs/a.log", 40_000),
        ("Library/prefs.plist", 10_000),
        ("Library/Developer/Xcode/x", 200_000),
        (".npm/_cacache/blob", 100_000),
        ("Documents/a.pdf", 50_000),
        ("Documents/empty/.keep", 0),
        ("code/project/target/bin", 150_000),
        ("notes.txt", 20_000),
    ];

    /// The scanned home and its analyzer, as a new scan shows it.
    fn home() -> (tempfile::TempDir, FileTree, Explorer) {
        let (dir, tree) = scan(HOME_FILES);
        let explorer = Explorer::new(&tree, &tree.root_path);
        (dir, tree, explorer)
    }

    /// The tree itself, with no view in between: children largest first, then by name.
    struct Plain<'a>(&'a FileTree);

    impl Source for Plain<'_> {
        fn children(&self, id: u32) -> Vec<Child> {
            let mut children: Vec<Child> = self
                .0
                .children(id)
                .iter()
                .map(|&child| Child {
                    id: child,
                    size: self.0.node(child).allocated_size,
                    is_dir: self.0.node(child).kind == FileKind::Directory,
                })
                .collect();
            children.sort_by(|a, b| {
                b.size
                    .cmp(&a.size)
                    .then_with(|| self.0.node(a.id).name.cmp(&self.0.node(b.id).name))
            });
            children
        }

        fn name(&self, id: u32) -> String {
            name_of(self.0, id)
        }
    }

    /// `dir` as an unfiltered scan shows it, built from the tree alone.
    fn unfiltered(tree: &FileTree, dir: NodeId) -> DirView {
        let size = tree.node(dir).allocated_size;
        let rows = Plain(tree)
            .children(dir)
            .into_iter()
            .map(|child| Row {
                id: child.id,
                name: name_of(tree, child.id),
                size: child.size,
                share: share(child.size, size),
                is_dir: child.is_dir,
            })
            .collect();
        let segments = sunburst::layout(&Plain(tree), dir, RINGS, MIN_ANGLE);
        DirView {
            dir,
            title: name_of(tree, dir),
            size,
            labels: sunburst::labels(&segments, &RING_BOUNDS, &LABEL),
            segments,
            rows,
            nothing_included: false,
        }
    }

    fn row_names(view: &DirView) -> Vec<&str> {
        view.rows.iter().map(|row| row.name.as_str()).collect()
    }

    fn first_ring(view: &DirView) -> Vec<&Segment> {
        view.segments.iter().filter(|s| s.ring == 0).collect()
    }

    /// The list, the chart's first ring and the core's view agree: the same items, in the
    /// same order, at the same sizes; the centre is the directory's included size.
    fn assert_matches_the_core(tree: &FileTree, explorer: &Explorer) {
        let view = explorer.view();
        let filter = FilteredView::new(tree, &tree.root_path, explorer.included());
        let children = filter.children(tree, view.dir);
        let listed: Vec<(NodeId, u64)> = children.iter().map(|c| (c.id, c.bytes)).collect();
        let rows: Vec<(NodeId, u64)> = view.rows.iter().map(|row| (row.id, row.size)).collect();
        assert_eq!(rows, listed);
        assert_eq!(view.size, filter.size(tree, view.dir));

        let ring = first_ring(view);
        // Nothing in these fixtures is narrow enough to be merged, and empty items have
        // no segment.
        assert!(ring.iter().all(|segment| !segment.other));
        let drawn: Vec<(NodeId, u64)> = ring
            .iter()
            .map(|segment| (segment.id.unwrap(), segment.size))
            .collect();
        let with_bytes: Vec<(NodeId, u64)> = listed
            .iter()
            .copied()
            .filter(|(_, bytes)| *bytes > 0)
            .collect();
        assert_eq!(drawn, with_bytes);
        if !ring.is_empty() {
            let sum: f64 = ring.iter().map(|s| s.end - s.start).sum();
            assert!((sum - std::f64::consts::TAU).abs() < 1e-9);
        }
        // Every segment, on any ring, is something the view counts, at that size.
        for segment in &view.segments {
            if let Some(node) = segment.id {
                assert_eq!(segment.size, filter.size(tree, node));
                assert!(segment.size > 0);
            }
        }
        assert_eq!(
            view.labels,
            sunburst::labels(&view.segments, &RING_BOUNDS, &LABEL)
        );
        for row in &view.rows {
            assert!((0.0..=1.0).contains(&row.share));
            assert_eq!(row.share, view.share(row.size));
        }
    }

    #[test]
    fn a_new_scan_includes_every_category_and_is_the_unfiltered_tree() {
        let (_dir, tree, mut explorer) = home();
        assert!(explorer.included().is_all());
        assert_eq!(explorer.included(), CategorySet::all());
        assert_eq!(explorer.view().dir, tree.root_id);

        // The root, a directory split between categories, one inside a single category,
        // and an empty one: rows, sizes, ring segments and labels are the tree's own.
        for rel in [
            "",
            "Library",
            "Library/Caches",
            "code/project",
            "Documents/empty",
        ] {
            let dir = id(&tree, rel);
            explorer.open(&tree, dir);
            assert_eq!(**explorer.view(), unfiltered(&tree, dir), "{rel}");
            assert_eq!(explorer.view().size, tree.node(dir).allocated_size);
            assert_matches_the_core(&tree, &explorer);
        }
        explorer.open(&tree, tree.root_id);
        let view = explorer.view();
        assert_eq!(
            row_names(view),
            ["Library", "code", ".npm", "Documents", "notes.txt"]
        );
        assert!(view.rows[0].is_dir && !view.rows[4].is_dir);
        assert_eq!(view.title, name_of(&tree, tree.root_id));
        assert!(!view.nothing_included);
        assert!(view.segments.iter().all(|s| s.ring < RINGS));
        assert!(!view.labels.is_empty());
    }

    #[test]
    fn excluding_a_category_removes_its_folders_and_shrinks_what_held_them() {
        let (_dir, tree, mut explorer) = home();
        let all = explorer.view().clone();
        let library = id(&tree, "Library");
        let developer = id(&tree, "Library/Developer");
        let npm = id(&tree, ".npm");
        let usage = app::breakdown(&tree, &tree.root_path);

        explorer.toggle(&tree, Category::Developer);
        assert!(!explorer.included().contains(Category::Developer));
        assert!(!explorer.included().is_all());
        let view = explorer.view().clone();
        assert_matches_the_core(&tree, &explorer);
        // `.npm` is gone from the list and from every ring; `Library` is still there.
        assert_eq!(
            row_names(&view),
            ["Library", "code", "Documents", "notes.txt"]
        );
        assert!(view.segments.iter().all(|s| s.id != Some(npm)));
        assert!(view.segments.iter().all(|s| s.id != Some(developer)));
        assert!(all.segments.iter().any(|s| s.id == Some(developer)));
        // The centre: the scan without the category's total.
        assert_eq!(view.dir, tree.root_id);
        assert_eq!(
            view.size,
            all.size - usage[Category::Developer as usize].bytes
        );
        // `Library` holds some of the category: it shrinks by exactly that folder.
        let developer_bytes = tree.node(developer).allocated_size;
        assert_eq!(
            view.rows[0].size,
            tree.node(library).allocated_size - developer_bytes
        );
        assert_eq!(first_ring(&view)[0].size, view.rows[0].size);
        assert!(view.rows[0].size < all.rows[0].size);
        // What holds none of it is unchanged in bytes, and a larger share of a smaller whole.
        assert_eq!(view.rows[1].size, all.rows[1].size);
        assert!(view.rows[1].share > all.rows[1].share);

        // Inside the shrunk directory: the real directory without the excluded folder.
        assert!(explorer.open(&tree, library));
        assert_matches_the_core(&tree, &explorer);
        let inside = explorer.view().clone();
        assert_eq!(row_names(&inside), ["Caches", "Logs", "prefs.plist"]);
        assert_eq!(inside.size, view.rows[0].size);
        // Below a folder of one category nothing changes.
        let caches = id(&tree, "Library/Caches");
        explorer.open(&tree, caches);
        assert_eq!(**explorer.view(), unfiltered(&tree, caches));

        // Including it again restores everything.
        explorer.toggle(&tree, Category::Developer);
        assert!(explorer.included().is_all());
        assert_eq!(**explorer.view(), unfiltered(&tree, caches));
        explorer.open(&tree, tree.root_id);
        assert_eq!(*explorer.view(), all);
    }

    #[test]
    fn several_categories_can_be_excluded_at_once() {
        let (_dir, tree, mut explorer) = home();
        let usage = app::breakdown(&tree, &tree.root_path);
        let all = explorer.view().size;
        explorer.toggle(&tree, Category::Developer);
        explorer.toggle(&tree, Category::Documents);
        assert_matches_the_core(&tree, &explorer);
        assert_eq!(row_names(explorer.view()), ["Library"]);
        assert_eq!(
            explorer.view().size,
            all - usage[Category::Developer as usize].bytes
                - usage[Category::Documents as usize].bytes
        );
        assert_eq!(
            explorer.view().size,
            usage[Category::SystemData as usize].bytes
        );
        // A category with nothing in this scan changes nothing.
        let before = explorer.view().clone();
        explorer.toggle(&tree, Category::Trash);
        assert_eq!(*explorer.view(), before);
    }

    #[test]
    fn a_new_scan_resets_the_included_categories() {
        let (_dir, tree, mut explorer) = home();
        explorer.toggle(&tree, Category::Documents);
        explorer.open(&tree, id(&tree, "Library"));
        assert!(!explorer.included().is_all());

        // The next scan (here: of the same files) starts over.
        let (_dir2, rescanned) = scan(HOME_FILES);
        let next = Explorer::new(&rescanned, &rescanned.root_path);
        assert!(next.included().is_all());
        assert_eq!(next.view().dir, rescanned.root_id);
        assert_eq!(**next.view(), unfiltered(&rescanned, rescanned.root_id));
    }

    #[test]
    fn a_directory_that_leaves_the_view_gives_way_to_the_nearest_one_that_stays() {
        let (_dir, tree, mut explorer) = home();
        let library = id(&tree, "Library");
        let xcode = id(&tree, "Library/Developer/Xcode");

        // Two levels inside a Developer folder; `Library` above it also holds System Data.
        explorer.open(&tree, xcode);
        explorer.toggle(&tree, Category::Developer);
        assert_eq!(explorer.view().dir, library);
        assert_matches_the_core(&tree, &explorer);
        assert!(explorer.view().size > 0);
        // Now `Library` has nothing included either: the scan root.
        explorer.toggle(&tree, Category::SystemData);
        assert_eq!(explorer.view().dir, tree.root_id);
        assert_matches_the_core(&tree, &explorer);
        assert_eq!(
            row_names(explorer.view()),
            ["code", "Documents", "notes.txt"]
        );
        // Including them again does not move back down.
        explorer.toggle(&tree, Category::Developer);
        explorer.toggle(&tree, Category::SystemData);
        assert_eq!(**explorer.view(), unfiltered(&tree, tree.root_id));

        // A directory the toggle does not concern stays on screen, an empty one too.
        for rel in ["Library/Caches/app", "Documents/empty"] {
            let dir = id(&tree, rel);
            explorer.open(&tree, dir);
            explorer.toggle(&tree, Category::Developer);
            assert_eq!(explorer.view().dir, dir, "{rel}");
            assert_eq!(**explorer.view(), unfiltered(&tree, dir), "{rel}");
            explorer.toggle(&tree, Category::Developer);
        }
        // A folder directly in the scan root: the root takes its place.
        explorer.open(&tree, id(&tree, ".npm/_cacache"));
        explorer.toggle(&tree, Category::Developer);
        assert_eq!(explorer.view().dir, tree.root_id);
    }

    #[test]
    fn no_category_included_is_the_empty_state_and_include_all_restores_everything() {
        let (_dir, tree, mut explorer) = home();
        let all = explorer.view().clone();
        explorer.open(&tree, id(&tree, "Library/Caches"));
        for category in Category::ALL {
            explorer.toggle(&tree, category);
        }
        assert_eq!(explorer.included(), CategorySet::none());
        let view = explorer.view().clone();
        assert!(view.nothing_included);
        assert_eq!((view.dir, view.size), (tree.root_id, 0));
        assert!(view.rows.is_empty() && view.segments.is_empty() && view.labels.is_empty());
        assert_eq!(breadcrumb(&tree, view.dir).len(), 1);

        explorer.include_all(&tree);
        assert!(explorer.included().is_all());
        assert_eq!(*explorer.view(), all);

        // Every category that holds something excluded, the empty ones still included:
        // the same empty state.
        for category in [
            Category::Developer,
            Category::SystemData,
            Category::Documents,
        ] {
            assert!(!explorer.view().nothing_included);
            explorer.toggle(&tree, category);
        }
        assert!(explorer.included().contains(Category::Trash));
        assert!(explorer.view().nothing_included);
        assert!(explorer.view().rows.is_empty());
        explorer.include_all(&tree);
        assert_eq!(*explorer.view(), all);
        // "Include all" from one category off, while drilled in: the directory stays.
        let caches = id(&tree, "Library/Caches");
        explorer.open(&tree, caches);
        explorer.toggle(&tree, Category::Documents);
        explorer.include_all(&tree);
        assert_eq!(**explorer.view(), unfiltered(&tree, caches));
    }

    #[test]
    fn drill_down_enters_directories_only() {
        let (_dir, tree, mut explorer) = home();
        let library = id(&tree, "Library");
        let app = id(&tree, "Library/Caches/app");

        assert!(explorer.open(&tree, library));
        assert_eq!(explorer.view().dir, library);
        // A chart segment on an outer ring is a grandchild: one click may go two levels down.
        assert!(explorer.open(&tree, app));
        assert_eq!(explorer.view().dir, app);
        assert_eq!(explorer.view().title, "app");
        // Files, ids that are not in the tree and the directory on screen change nothing.
        let before = explorer.view().clone();
        assert!(!explorer.open(&tree, id(&tree, "Library/Caches/app/blob")));
        assert!(!explorer.open(&tree, 9_999_999));
        assert!(!explorer.open(&tree, app));
        assert!(Rc::ptr_eq(explorer.view(), &before));
        // The same with a category excluded: the directories are the real ones.
        explorer.toggle(&tree, Category::Developer);
        assert!(explorer.open(&tree, library));
        assert_eq!(explorer.view().dir, library);
        assert!(!explorer.open(&tree, id(&tree, "Library/prefs.plist")));
    }

    #[test]
    fn breadcrumb_is_the_real_path_from_the_scan_root() {
        let (_dir, tree, mut explorer) = home();
        let (library, caches) = (id(&tree, "Library"), id(&tree, "Library/Caches"));
        let app = id(&tree, "Library/Caches/app");
        let root_name = name_of(&tree, tree.root_id);

        assert_eq!(
            breadcrumb(&tree, tree.root_id),
            [(tree.root_id, root_name.clone())]
        );
        explorer.open(&tree, app);
        // Whatever is excluded, the trail is the path.
        for excluded in [None, Some(Category::Developer), Some(Category::Documents)] {
            if let Some(category) = excluded {
                explorer.toggle(&tree, category);
            }
            let trail = breadcrumb(&tree, explorer.view().dir);
            let names: Vec<&str> = trail.iter().map(|(_, name)| name.as_str()).collect();
            assert_eq!(names, [root_name.as_str(), "Library", "Caches", "app"]);
            let ids: Vec<NodeId> = trail.iter().map(|(id, _)| *id).collect();
            assert_eq!(ids, [tree.root_id, library, caches, app]);
        }
        // Clicking an entry goes up to it; its own trail ends there.
        assert!(explorer.open(&tree, caches));
        assert_eq!(breadcrumb(&tree, explorer.view().dir).len(), 3);
        assert!(explorer.open(&tree, tree.root_id));
        assert_eq!(breadcrumb(&tree, explorer.view().dir).len(), 1);
    }

    #[test]
    fn a_row_and_its_first_ring_segment_point_at_each_other() {
        let (_dir, tree, mut explorer) = home();
        explorer.toggle(&tree, Category::Developer);
        let view = explorer.view().clone();

        for (ix, row) in view.rows.iter().enumerate() {
            let segment = view.segment_of_row(ix).expect("every row here is drawn");
            assert_eq!(view.segments[segment].ring, 0);
            assert_eq!(view.segments[segment].id, Some(row.id));
            assert_eq!(view.row_of_segment(segment), Some(row.id));
        }
        // A segment of an outer ring is nobody's row; nor is an index out of range.
        let outer = view.segments.iter().position(|s| s.ring > 0).unwrap();
        assert_eq!(view.row_of_segment(outer), None);
        assert_eq!(view.row_of_segment(view.segments.len()), None);
        assert_eq!(view.segment_of_row(view.rows.len()), None);
        // An empty item is listed and has no segment.
        explorer.open(&tree, id(&tree, "Documents/empty"));
        let empty = explorer.view();
        assert_eq!(row_names(empty), [".keep"]);
        assert_eq!(empty.segment_of_row(0), None);
    }

    #[test]
    fn rows_too_narrow_for_the_chart_are_merged_there_and_still_listed() {
        // One large file and 40 small ones: each small one is far below the minimum angle.
        let mut files = vec![("big.bin".to_string(), 4_000_000)];
        files.extend((0..40).map(|i| (format!("small{i:02}"), 1_000)));
        let files: Vec<(&str, usize)> = files.iter().map(|(p, len)| (p.as_str(), *len)).collect();
        let (_dir, tree) = scan(&files);
        let explorer = Explorer::new(&tree, &tree.root_path);
        let view = explorer.view();

        assert_eq!(view.rows.len(), 41);
        let ring = first_ring(view);
        assert_eq!(ring.len(), 2);
        assert_eq!(ring[0].id, Some(view.rows[0].id));
        assert!(ring[1].other && ring[1].id.is_none());
        assert_eq!(
            ring[1].size,
            view.rows[1..].iter().map(|r| r.size).sum::<u64>()
        );
        assert_eq!(view.segment_of_row(0), Some(0));
        assert_eq!(view.segment_of_row(1), None);
        assert_eq!(view.row_of_segment(1), None);
    }
}
