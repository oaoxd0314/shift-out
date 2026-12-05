//! Disk Analyzer logic: what one directory or one storage category looks like, and moving
//! between them. Which folders make up a category is the core's (`app::Usage::entries`).

use std::path::Path;

use shift_out_core::app::{Category, Entry, MAX_FOLDERS, Usage};
use shift_out_core::model::{FileKind, FileTree, NodeId};

use crate::format::tilde;
use crate::sunburst::{self, Child, Root, Segment, Source};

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

/// What the analyzer is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Location {
    /// A directory of the whole scan; the scan root when nothing was opened.
    Dir(NodeId),
    /// The top level of a storage category: its folders.
    Category(Category),
    /// A directory opened from a category. The category stays selected.
    InCategory(Category, NodeId),
}

impl Location {
    /// The selected category, if any.
    pub fn category(self) -> Option<Category> {
        match self {
            Location::Dir(_) => None,
            Location::Category(category) | Location::InCategory(category, _) => Some(category),
        }
    }

    /// Distinct per place on screen, so a list can reset its scroll position.
    pub fn key(self) -> usize {
        match self {
            Location::Dir(dir) | Location::InCategory(_, dir) => dir as usize,
            Location::Category(category) => usize::MAX - category as usize,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// The node the row stands for; `None` for the synthetic "Other" row of a category.
    pub id: Option<NodeId>,
    pub name: String,
    /// What the row holds when the name does not say it, e.g. "4 more folders".
    pub note: Option<String>,
    pub size: u64,
    /// Fraction of the level's size, 0..=1.
    pub share: f32,
    /// True when a click opens the row.
    pub is_dir: bool,
}

/// Everything the analyzer shows for one location. Built once per location and cached.
#[derive(Debug, Clone, PartialEq)]
pub struct DirView {
    pub location: Location,
    /// The centre of the chart: the directory's name or the category's.
    pub title: String,
    /// The directory's size, or the category's total.
    pub size: u64,
    pub segments: Vec<Segment>,
    /// A directory's direct children, largest first; a category's entries in the core's
    /// order, which is also the order of the chart's first ring.
    pub rows: Vec<Row>,
}

fn share(size: u64, of: u64) -> f32 {
    if of == 0 {
        0.0
    } else {
        (size as f64 / of as f64).min(1.0) as f32
    }
}

pub fn dir_view(tree: &FileTree, dir: NodeId) -> DirView {
    let size = tree.node(dir).allocated_size;
    let mut rows: Vec<Row> = Source::children(tree, dir)
        .into_iter()
        .map(|child| Row {
            id: Some(child.id),
            name: name_of(tree, child.id),
            note: None,
            size: child.size,
            share: share(child.size, size),
            is_dir: child.is_dir,
        })
        .collect();
    rows.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name.cmp(&b.name)));
    DirView {
        location: Location::Dir(dir),
        title: name_of(tree, dir),
        size,
        segments: sunburst::layout(tree, dir, RINGS, MIN_ANGLE),
        rows,
    }
}

/// A category as one level: the core's entries (`Usage::entries`) are the rows and, one
/// segment per row in the same order, the chart's first ring. The rings outside it are the
/// real contents of each folder. The synthetic "Other" entry has no node: nothing opens it.
pub fn category_view(tree: &FileTree, usage: &Usage, home: &Path) -> DirView {
    let entries = usage.entries(MAX_FOLDERS);
    let rows: Vec<Row> = entries
        .iter()
        .map(|entry| {
            let (name, note) = match entry {
                Entry::Folder(folder) => (tilde(&folder.path, home), None),
                Entry::Other(rest) => ("Other".to_string(), Some(rest.describe())),
            };
            Row {
                id: entry.id(),
                name,
                note,
                size: entry.bytes(),
                share: share(entry.bytes(), usage.bytes),
                is_dir: entry.id().is_some(),
            }
        })
        .collect();
    let roots: Vec<Root> = rows
        .iter()
        .map(|row| Root {
            name: match &row.note {
                Some(note) => format!("{} ({note})", row.name),
                None => row.name.clone(),
            },
            size: row.size,
            dir: row.id,
        })
        .collect();
    DirView {
        location: Location::Category(usage.category),
        title: usage.category.label().to_string(),
        size: usage.bytes,
        segments: sunburst::layout_roots(tree, &roots, RINGS, MIN_ANGLE),
        rows,
    }
}

/// The view of `location`. `usages` is `app::breakdown` of `tree`.
pub fn view(tree: &FileTree, usages: &[Usage], home: &Path, location: Location) -> DirView {
    match location {
        Location::Dir(dir) => dir_view(tree, dir),
        Location::Category(category) => category_view(tree, &usages[category as usize], home),
        Location::InCategory(_, dir) => DirView {
            location,
            ..dir_view(tree, dir)
        },
    }
}

/// Where a click on `target` (a row or a chart segment) leads: into `target` if it is a
/// directory of this tree, keeping the selected category; otherwise nowhere (files and stale
/// ids do not navigate).
pub fn enter(tree: &FileTree, current: Location, target: NodeId) -> Location {
    match tree.nodes.get(target as usize) {
        Some(node) if node.kind == FileKind::Directory => match current.category() {
            Some(category) => Location::InCategory(category, target),
            None => Location::Dir(target),
        },
        _ => current,
    }
}

/// Where a click on a category's legend item leads: to that category's top level, from
/// anywhere; on the category already selected, back to the whole scan.
pub fn select_category(tree: &FileTree, current: Location, category: Category) -> Location {
    if current.category() == Some(category) {
        Location::Dir(tree.root_id)
    } else {
        Location::Category(category)
    }
}

/// One entry of the breadcrumb.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Crumb {
    /// The whole scan. Always first; with a category selected, clicking it clears the
    /// category.
    Root,
    /// The selected category's top level.
    Category(Category),
    Dir(NodeId),
}

/// Where a click on a breadcrumb entry leads.
pub fn open_crumb(tree: &FileTree, current: Location, crumb: Crumb) -> Location {
    match crumb {
        Crumb::Root => Location::Dir(tree.root_id),
        Crumb::Category(category) => Location::Category(category),
        Crumb::Dir(dir) => enter(tree, current, dir),
    }
}

/// The trail to `location`, each entry with its label. Whole scan: the scan root, then every
/// directory down to the current one. With a category selected: the scan root, the category,
/// then from the category's folder that holds the current directory down to it; the
/// directories between the scan root and that folder are not part of the category and are
/// not listed.
pub fn breadcrumb(tree: &FileTree, usages: &[Usage], location: Location) -> Vec<(Crumb, String)> {
    let root = (Crumb::Root, name_of(tree, tree.root_id));
    let (category, dir) = match location {
        Location::Dir(dir) => (None, dir),
        Location::Category(category) => {
            return vec![
                root,
                (Crumb::Category(category), category.label().to_string()),
            ];
        }
        Location::InCategory(category, dir) => (Some(category), dir),
    };
    // Where the walk up stops: a folder of the category, or the scan root.
    let is_top = |id: NodeId| match category {
        Some(category) => usages[category as usize]
            .folders
            .iter()
            .any(|folder| folder.id == id),
        None => id == tree.root_id,
    };
    let mut below = Vec::new();
    let mut cursor = dir;
    loop {
        if category.is_some() || cursor != tree.root_id {
            below.push((Crumb::Dir(cursor), name_of(tree, cursor)));
        }
        match tree.node(cursor).parent_id {
            Some(parent) if !is_top(cursor) => cursor = parent,
            _ => break,
        }
    }
    let mut trail = vec![root];
    trail.extend(category.map(|c| (Crumb::Category(c), c.label().to_string())));
    trail.extend(below.into_iter().rev());
    trail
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

    const FILES: &[(&str, usize)] = &[
        ("big/deep/blob", 400_000),
        ("big/note.txt", 50_000),
        ("small/a", 20_000),
        ("top.bin", 100_000),
    ];

    /// A home: the scan root is the home directory, so `Library` is System Data (except
    /// `Library/Developer`) and dot-directories are Developer.
    const HOME_FILES: &[(&str, usize)] = &[
        ("Library/Caches/app/blob", 300_000),
        ("Library/Caches/other.bin", 30_000),
        ("Library/Logs/a.log", 40_000),
        ("Library/prefs.plist", 10_000),
        ("Library/Developer/Xcode/x", 200_000),
        (".npm/_cacache/blob", 100_000),
        ("Documents/a.pdf", 50_000),
    ];

    /// The home above with 12 more folders in `Library`: 14 System Data folders.
    fn crowded_home() -> (tempfile::TempDir, FileTree, Vec<Usage>) {
        let more: Vec<(String, usize)> = (1..=12)
            .map(|i| (format!("Library/App{i:02}/blob"), 5_000 * i))
            .collect();
        let mut files = HOME_FILES.to_vec();
        files.extend(more.iter().map(|(path, len)| (path.as_str(), *len)));
        let (dir, tree) = scan(&files);
        let usages = app::breakdown(&tree, &tree.root_path);
        (dir, tree, usages)
    }

    fn names(trail: &[(Crumb, String)]) -> Vec<&str> {
        trail.iter().map(|(_, name)| name.as_str()).collect()
    }

    fn crumbs(trail: &[(Crumb, String)]) -> Vec<Crumb> {
        trail.iter().map(|(crumb, _)| *crumb).collect()
    }

    #[test]
    fn drill_down_enters_directories_only() {
        let (_dir, tree) = scan(FILES);
        let root = Location::Dir(tree.root_id);
        let big = id(&tree, "big");
        let deep = id(&tree, "big/deep");

        assert_eq!(enter(&tree, root, big), Location::Dir(big));
        // A chart segment on an outer ring is a grandchild: one click may go two levels down.
        assert_eq!(enter(&tree, root, deep), Location::Dir(deep));
        // Files and ids that are not in the tree leave the view where it is.
        let at_big = Location::Dir(big);
        assert_eq!(enter(&tree, at_big, id(&tree, "big/note.txt")), at_big);
        assert_eq!(enter(&tree, at_big, 9_999_999), at_big);
    }

    #[test]
    fn breadcrumb_runs_from_root_to_current_and_navigates_back_up() {
        let (_dir, tree) = scan(FILES);
        let usages = app::breakdown(&tree, Path::new("/nowhere"));
        let deep = Location::Dir(id(&tree, "big/deep"));
        let trail = breadcrumb(&tree, &usages, deep);
        let root_name = name_of(&tree, tree.root_id);

        assert_eq!(names(&trail), [root_name.as_str(), "big", "deep"]);
        assert_eq!(
            crumbs(&trail),
            [
                Crumb::Root,
                Crumb::Dir(id(&tree, "big")),
                Crumb::Dir(id(&tree, "big/deep"))
            ]
        );

        // Clicking the middle entry goes up one level; its own trail ends there.
        let up = open_crumb(&tree, deep, trail[1].0);
        assert_eq!(up, Location::Dir(id(&tree, "big")));
        assert_eq!(breadcrumb(&tree, &usages, up).len(), 2);
        let top = open_crumb(&tree, deep, trail[0].0);
        assert_eq!(top, Location::Dir(tree.root_id));
        assert_eq!(crumbs(&breadcrumb(&tree, &usages, top)), [Crumb::Root]);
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
                .iter()
                .all(|row| row.id.is_some() && row.note.is_none())
        );
        assert!(
            view.rows
                .windows(2)
                .all(|pair| pair[0].size >= pair[1].size)
        );
        assert!(view.rows.iter().all(|row| (0.0..=1.0).contains(&row.share)));
        assert_eq!(view.size, tree.node(tree.root_id).allocated_size);
        assert_eq!(view.title, name_of(&tree, tree.root_id));
        assert_eq!(view.location, Location::Dir(tree.root_id));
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

    // --- a selected category ---

    #[test]
    fn category_chart_first_ring_is_exactly_the_list() {
        let (_dir, tree, usages) = crowded_home();
        let usage = &usages[Category::SystemData as usize];
        let entries = usage.entries(MAX_FOLDERS);
        let view = view(
            &tree,
            &usages,
            &tree.root_path,
            Location::Category(Category::SystemData),
        );
        let ring: Vec<&Segment> = view.segments.iter().filter(|s| s.ring == 0).collect();

        // Chart, list and the core's entries: the same things, in the same order.
        assert_eq!(entries.len(), MAX_FOLDERS + 1);
        assert_eq!(ring.len(), entries.len());
        assert_eq!(view.rows.len(), entries.len());
        for ((segment, row), entry) in ring.iter().zip(&view.rows).zip(&entries) {
            assert_eq!(segment.dir, entry.id());
            assert_eq!(row.id, entry.id());
            assert_eq!(segment.size, entry.bytes());
            assert_eq!(row.size, entry.bytes());
            assert_eq!(row.is_dir, entry.id().is_some());
            assert_eq!(segment.other, entry.id().is_none());
        }
        let groups: Vec<usize> = ring.iter().map(|s| s.group).collect();
        assert_eq!(groups, (0..ring.len()).collect::<Vec<_>>());
        assert_eq!(view.rows[0].name, "~/Library/Caches");
        assert!(
            ring.windows(2)
                .all(|pair| pair[0].end <= pair[1].start + 1e-9)
        );
        let sum: f64 = ring.iter().map(|s| s.end - s.start).sum();
        assert!((sum - std::f64::consts::TAU).abs() < 1e-9);

        // The centre: the category and its total, which the entries add up to.
        assert_eq!(view.title, "System Data");
        assert_eq!(view.size, usage.bytes);
        assert_eq!(ring.iter().map(|s| s.size).sum::<u64>(), usage.bytes);
        assert_eq!(
            view.rows.iter().map(|row| row.size).sum::<u64>(),
            usage.bytes
        );
        assert!(view.size < tree.node(tree.root_id).allocated_size);

        // The synthetic entry: last, named in words, the neutral segment, and not a place.
        let (other_row, other_segment) = (view.rows.last().unwrap(), ring.last().unwrap());
        assert_eq!(other_row.name, "Other");
        assert_eq!(
            other_row.note.as_deref(),
            Some("4 more folders and loose files")
        );
        assert_eq!(other_segment.name, "Other (4 more folders and loose files)");
        assert!(other_segment.other && other_segment.dir.is_none());
        assert!(other_row.id.is_none() && !other_row.is_dir);
        assert!(
            view.segments
                .iter()
                .filter(|s| s.ring > 0)
                .all(|s| s.group != other_segment.group),
            "nothing is drawn below the synthetic entry"
        );

        // Outside the first ring: the real contents of each folder.
        let caches = id(&tree, "Library/Caches");
        assert_eq!(ring[0].dir, Some(caches));
        let app = view
            .segments
            .iter()
            .find(|s| s.ring == 1 && s.dir == Some(id(&tree, "Library/Caches/app")))
            .expect("the folder's children are on the second ring");
        assert_eq!(app.group, ring[0].group);
        assert!(app.start >= ring[0].start && app.end <= ring[0].end + 1e-9);
        for segment in view.segments.iter().filter(|s| s.ring > 0) {
            if let Some(dir) = segment.dir {
                assert!(
                    tree.path_of(dir)
                        .starts_with(tree.root_path.join("Library"))
                );
            }
        }
    }

    #[test]
    fn category_without_leftovers_has_no_other_entry() {
        let (_dir, tree) = scan(HOME_FILES);
        let usages = app::breakdown(&tree, &tree.root_path);
        let view = category_view(
            &tree,
            &usages[Category::Developer as usize],
            &tree.root_path,
        );

        let names: Vec<&str> = view.rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names, ["~/Library/Developer", "~/.npm"]);
        assert!(view.rows.iter().all(|row| row.is_dir && row.note.is_none()));
        assert!(view.segments.iter().all(|s| !s.other || s.ring > 0));
        let shares: f32 = view.rows.iter().map(|row| row.share).sum();
        assert!((shares - 1.0).abs() < 1e-4);
    }

    #[test]
    fn drilling_into_a_folder_keeps_the_category() {
        let (_dir, tree, usages) = crowded_home();
        let home = tree.root_path.clone();
        let root_name = name_of(&tree, tree.root_id);
        let (caches, app) = (id(&tree, "Library/Caches"), id(&tree, "Library/Caches/app"));

        let whole = Location::Dir(tree.root_id);
        let level = select_category(&tree, whole, Category::SystemData);
        assert_eq!(level, Location::Category(Category::SystemData));
        let trail = breadcrumb(&tree, &usages, level);
        assert_eq!(names(&trail), [root_name.as_str(), "System Data"]);

        // A click on a folder, in the chart or the list, goes into it and keeps the category.
        let in_caches = enter(&tree, level, caches);
        assert_eq!(
            in_caches,
            Location::InCategory(Category::SystemData, caches)
        );
        let in_app = enter(&tree, in_caches, app);
        assert_eq!(in_app, Location::InCategory(Category::SystemData, app));
        assert_eq!(in_app.category(), Some(Category::SystemData));

        // The breadcrumb after the scan root: Category, folder, sub. `Library` is between
        // the root and the folder but is not part of the category, so it is not listed.
        let trail = breadcrumb(&tree, &usages, in_app);
        assert_eq!(
            crumbs(&trail),
            [
                Crumb::Root,
                Crumb::Category(Category::SystemData),
                Crumb::Dir(caches),
                Crumb::Dir(app)
            ]
        );
        assert_eq!(names(&trail)[1..], ["System Data", "Caches", "app"]);
        // A segment on an outer ring goes two levels down in one click; same trail.
        assert_eq!(enter(&tree, level, app), in_app);

        // Inside the folder: the real directory, as in the whole scan, still in the category.
        let shown = view(&tree, &usages, &home, in_caches);
        let plain = dir_view(&tree, caches);
        assert_eq!(shown.location, in_caches);
        assert_eq!(shown.title, "Caches");
        assert_eq!(shown.size, tree.node(caches).allocated_size);
        assert_eq!(
            (&shown.rows, &shown.segments),
            (&plain.rows, &plain.segments)
        );

        // The folder crumb goes up inside the category; the category crumb to its top level.
        assert_eq!(open_crumb(&tree, in_app, trail[2].0), in_caches);
        let back = open_crumb(&tree, in_app, trail[1].0);
        assert_eq!(back, level);
        assert_eq!(
            view(&tree, &usages, &home, back),
            category_view(&tree, &usages[Category::SystemData as usize], &home)
        );
    }

    #[test]
    fn clearing_the_category_returns_to_the_whole_scan() {
        let (_dir, tree, usages) = crowded_home();
        let home = tree.root_path.clone();
        let whole = Location::Dir(tree.root_id);
        let level = Location::Category(Category::SystemData);
        let drilled = Location::InCategory(Category::SystemData, id(&tree, "Library/Caches"));

        for from in [level, drilled] {
            // The selected legend item again, or the root crumb.
            assert_eq!(select_category(&tree, from, Category::SystemData), whole);
            let trail = breadcrumb(&tree, &usages, from);
            assert_eq!(trail[0].0, Crumb::Root);
            assert_eq!(open_crumb(&tree, from, trail[0].0), whole);
        }
        assert_eq!(whole.category(), None);
        let shown = view(&tree, &usages, &home, whole);
        assert_eq!(shown, dir_view(&tree, tree.root_id));
        assert_eq!(shown.size, tree.node(tree.root_id).allocated_size);
        assert_eq!(crumbs(&breadcrumb(&tree, &usages, whole)), [Crumb::Root]);
        // Without a category a click navigates the whole scan, as before.
        let library = id(&tree, "Library");
        assert_eq!(enter(&tree, whole, library), Location::Dir(library));
    }

    #[test]
    fn another_category_while_drilled_in_shows_its_top_level() {
        let (_dir, tree, usages) = crowded_home();
        let drilled = Location::InCategory(Category::SystemData, id(&tree, "Library/Caches/app"));

        let next = select_category(&tree, drilled, Category::Developer);
        assert_eq!(next, Location::Category(Category::Developer));
        let shown = view(&tree, &usages, &tree.root_path, next);
        assert_eq!(shown.title, "Developer");
        assert_eq!(shown.size, usages[Category::Developer as usize].bytes);
        assert_eq!(shown.rows[0].name, "~/Library/Developer");
        assert_eq!(names(&breadcrumb(&tree, &usages, next))[1..], ["Developer"]);
        // Each place on screen has its own list key.
        assert_ne!(next.key(), Location::Category(Category::SystemData).key());
        assert_ne!(next.key(), drilled.key());
    }

    #[test]
    fn the_other_entry_cannot_be_drilled() {
        let (_dir, tree, usages) = crowded_home();
        let level = Location::Category(Category::SystemData);
        let shown = view(&tree, &usages, &tree.root_path, level);

        // Neither the row nor the segment names a node, so there is nothing to click into.
        let row = shown.rows.last().unwrap();
        let segment = shown
            .segments
            .iter()
            .find(|s| s.ring == 0 && s.other)
            .unwrap();
        assert_eq!((row.id, row.is_dir, segment.dir), (None, false, None));
        // Every other first-ring entry does open.
        for row in &shown.rows[..shown.rows.len() - 1] {
            let target = row.id.unwrap();
            assert_eq!(
                enter(&tree, level, target),
                Location::InCategory(Category::SystemData, target)
            );
        }
        // A file never navigates, in a category either.
        let file = id(&tree, "Library/prefs.plist");
        assert_eq!(enter(&tree, level, file), level);
    }

    #[test]
    fn a_scan_root_that_is_one_folder_of_the_category_is_its_own_crumb() {
        let (_dir, tree) = scan(FILES);
        // Home is the parent of the scan root's parent: the root is `~/x/<root>`, Documents.
        let home = tree
            .root_path
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let usages = app::breakdown(&tree, &home);
        let level = Location::Category(Category::Documents);
        let shown = view(&tree, &usages, &home, level);
        assert_eq!(shown.rows.len(), 1);
        assert_eq!(shown.rows[0].id, Some(tree.root_id));

        let inside = enter(&tree, level, tree.root_id);
        let trail = breadcrumb(&tree, &usages, inside);
        assert_eq!(
            crumbs(&trail),
            [
                Crumb::Root,
                Crumb::Category(Category::Documents),
                Crumb::Dir(tree.root_id)
            ]
        );
        let deep = enter(&tree, inside, id(&tree, "big/deep"));
        assert_eq!(
            names(&breadcrumb(&tree, &usages, deep))[1..],
            [
                "Documents",
                name_of(&tree, tree.root_id).as_str(),
                "big",
                "deep"
            ]
        );
    }
}
