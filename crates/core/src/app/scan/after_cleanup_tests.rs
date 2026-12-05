//! The scan after a cleanup, worked out in memory, against what the scanner reports for the
//! same directory once the same paths are really gone. Everything happens in tempdirs.

use super::*;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use tempfile::TempDir;

use crate::model::{
    CleanupItem, CleanupStrategy, Disposal, FileIdentity, FileKind, NodeMeta, RiskLevel, ScanStatus,
};

/// Every file of the fake root, with its length.
const FILES: &[(&str, usize)] = &[
    ("leaf/one.bin", 3000),
    ("leaf/two.bin", 9000),
    ("deep/a/b/c/blob", 20_000),
    ("deep/a/b/c/more/blob", 7000),
    ("deep/a/b/keep.txt", 1200),
    ("deep/a/keep.txt", 800),
    ("pair/x/data", 5000),
    ("pair/y/data", 6000),
    ("pair/z/data", 4000),
    ("top/inner/file", 11_000),
    ("top.txt", 2500),
    ("other/keep.txt", 100),
];

/// Hard-linked files of `Env::with_links`: (the name that carries the bytes, the other
/// names, length). `OUTSIDE/` is a directory that is not under the scanned root.
const LINKED: &[(&str, &[&str], usize)] = &[
    // Three names in three folders.
    (
        "links/a/blob",
        &["links/b/blob", "deep/a/b/c/blob-link"],
        40_000,
    ),
    // Both names in one folder.
    ("all/one", &["all/two"], 15_000),
    // Two names in two folders.
    ("duo/first", &["leaf/second"], 21_000),
    // One name in the tree, one outside the root.
    ("links/b/out", &["OUTSIDE/kept"], 8000),
];

struct Env {
    root: TempDir,
    side: TempDir,
    paths: DataPaths,
}

impl Env {
    fn new() -> Env {
        let root = TempDir::new().unwrap();
        for (file, len) in FILES {
            let path = root.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, vec![7u8; *len]).unwrap();
        }
        let side = TempDir::new().unwrap();
        let paths = DataPaths {
            history_db: side.path().join("history.db"),
            rules_file: side.path().join("rules.local.toml"),
            scan_cache_dir: side.path().join("scan-cache"),
        };
        Env { root, side, paths }
    }

    fn root(&self) -> &Path {
        self.root.path()
    }

    /// A scan through the app layer: walked now, and saved.
    fn scan(&self) -> Scan {
        scan(
            &self.paths,
            self.root(),
            ScanSource::Fresh,
            &ScanOptions::default(),
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap()
    }

    /// What the scanner itself reports for the root right now.
    fn walk(&self) -> FileTree {
        let none = AtomicBool::new(false);
        scanner::scan(self.root(), &ScanOptions::default(), &none, &mut |_| {}).tree
    }

    /// The fake root with hard-linked files added to it: (first name, the other names). The
    /// first name is the one the scanner counts the file at: the shallowest, and among
    /// equally shallow ones the path that sorts first.
    fn with_links() -> Env {
        let env = Env::new();
        let root = env.root();
        let outside = env.side.path().join("outside");
        fs::create_dir(&outside).unwrap();
        for (first, others, len) in LINKED {
            let first = root.join(first);
            fs::create_dir_all(first.parent().unwrap()).unwrap();
            fs::write(&first, vec![9u8; *len]).unwrap();
            for other in *others {
                let other = match other.strip_prefix("OUTSIDE/") {
                    Some(name) => outside.join(name),
                    None => root.join(other),
                };
                fs::create_dir_all(other.parent().unwrap()).unwrap();
                fs::hard_link(&first, other).unwrap();
            }
        }
        env
    }

    /// Moves `rel` out of the fake root, as moving it to a Trash outside the root would.
    fn move_out(&self, rel: &str) {
        let path = self.root().join(rel);
        assert!(path.starts_with(self.root()) && path != self.root());
        let to = self
            .side
            .path()
            .join(format!("trashed-{}", rel.replace('/', "-")));
        fs::rename(path, to).unwrap();
    }

    /// Removes `rel` from the fake root for real, as a cleanup would. Only ever a path
    /// strictly inside this test's own tempdir.
    fn remove(&self, rel: &str) {
        let path = self.root().join(rel);
        assert!(path.starts_with(self.root()) && path != self.root());
        match fs::symlink_metadata(&path).unwrap().is_dir() {
            true => fs::remove_dir_all(&path).unwrap(),
            false => fs::remove_file(&path).unwrap(),
        }
    }
}

fn item(scan: &Scan, root: &Path, rel: &str) -> CleanupItem {
    let path = root.join(rel);
    let node = scan.tree.find(&path).map(|id| scan.tree.node(id));
    CleanupItem {
        identity: node.and_then(|node| node.identity()),
        kind: node.map_or(FileKind::Directory, |node| node.kind()),
        strategy: CleanupStrategy::Remove,
        risk: RiskLevel::Low,
        bytes: node.map_or(0, |node| node.allocated_size()),
        path,
    }
}

/// The report of a real run over `scan` with these outcomes.
fn report(scan: &Scan, root: &Path, results: &[(&str, ItemOutcome)]) -> CleanupReport {
    CleanupReport {
        plan_id: 1,
        dry_run: false,
        disposal: Disposal::Delete,
        results: results
            .iter()
            .map(|(rel, outcome)| (item(scan, root, rel), outcome.clone()))
            .collect(),
        started_at: SystemTime::now(),
    }
}

fn deleted(scan: &Scan, root: &Path, rels: &[&str]) -> CleanupReport {
    let results: Vec<_> = rels
        .iter()
        .map(|rel| (*rel, ItemOutcome::Deleted))
        .collect();
    report(scan, root, &results)
}

/// A directory that lost a child has a new modification time on disk; the updated scan keeps
/// the one it saw. That is the one stated difference, so it is left out of the comparison.
fn without_directory_times(tree: &FileTree) -> FileTree {
    tree.with_meta(|node| NodeMeta {
        modified_at: match node.kind() {
            FileKind::Directory => None,
            _ => node.modified_at(),
        },
        ..node.meta()
    })
}

fn size(tree: &FileTree, root: &Path, rel: &str) -> (u64, u64) {
    let node = tree.node(tree.find(&root.join(rel)).unwrap());
    (node.logical_size(), node.allocated_size())
}

/// Removes `rels` from the disk and from `before` in memory, and holds the result against a
/// walk of the disk: the same nodes with the same ids, names, kinds, sizes, identities and
/// child order. Also: the ids are dense, the tree is one `scan_cache::save` accepts, and it
/// reads back unchanged.
fn assert_matches_a_walk(env: &Env, before: &Scan, rels: &[&str]) -> Scan {
    let results: Vec<_> = rels
        .iter()
        .map(|rel| (*rel, ItemOutcome::Deleted))
        .collect();
    assert_outcomes_match_a_walk(env, before, &results)
}

/// [`assert_matches_a_walk`] with the outcome of each item: `Deleted` items are deleted from
/// the disk, `Trashed` ones are moved out of the scanned root.
fn assert_outcomes_match_a_walk(env: &Env, before: &Scan, results: &[(&str, ItemOutcome)]) -> Scan {
    let report = report(before, env.root(), results);
    let rels: Vec<&str> = results.iter().map(|(rel, _)| *rel).collect();
    let rels = &rels[..];
    for (rel, outcome) in results {
        match outcome {
            ItemOutcome::Trashed => env.move_out(rel),
            _ => env.remove(rel),
        }
    }
    let untouched = before.clone();
    let after = save_scan_after_cleanup(&env.paths, before, &report).expect("updated in memory");
    assert_eq!(*before, untouched, "the input is not changed");

    let walked = env.walk();
    assert_eq!(
        without_directory_times(&after.tree),
        without_directory_times(&walked)
    );
    // Stated on its own although the comparison above covers it: every ancestor's totals.
    for (id, node) in after.tree.nodes().enumerate() {
        assert_eq!(node.id() as usize, id);
        let fresh = walked.node(node.id());
        assert_eq!(after.tree.path_of(node.id()), walked.path_of(fresh.id()));
        assert_eq!(
            (node.logical_size(), node.allocated_size()),
            (fresh.logical_size(), fresh.allocated_size()),
            "{:?}",
            after.tree.path_of(node.id())
        );
    }
    for rel in rels {
        assert_eq!(after.tree.find(&env.root().join(rel)), None);
    }

    assert_eq!(after.cache_error, None);
    assert_eq!(after.scanned_at, before.scanned_at);
    assert_eq!(after.complete, before.complete);
    assert_eq!(after.from_saved, before.from_saved);
    let loaded = load_saved_scan(&env.paths, env.root()).expect("the updated scan is saved");
    assert_eq!(loaded.tree, after.tree);
    assert_eq!(loaded.errors, after.errors);
    assert_eq!(loaded.scanned_at, before.scanned_at);
    after
}

#[test]
fn removing_one_leaf_folder_matches_a_walk_of_the_disk() {
    let env = Env::new();
    let before = env.scan();
    let (root_before, leaf) = (
        size(&before.tree, env.root(), ""),
        size(&before.tree, env.root(), "leaf"),
    );
    assert!(leaf.0 == 12_000 && leaf.1 > 0);

    let after = assert_matches_a_walk(&env, &before, &["leaf"]);

    let root_after = size(&after.tree, env.root(), "");
    assert_eq!(root_after, (root_before.0 - leaf.0, root_before.1 - leaf.1));
    assert_eq!(after.tree.node_count(), before.tree.node_count() - 3);
}

#[test]
fn removing_a_nested_folder_reduces_every_ancestor() {
    let env = Env::new();
    let before = env.scan();
    let gone = size(&before.tree, env.root(), "deep/a/b/c");
    assert_eq!(gone.0, 27_000);

    let after = assert_matches_a_walk(&env, &before, &["deep/a/b/c"]);

    for ancestor in ["deep/a/b", "deep/a", "deep", ""] {
        let was = size(&before.tree, env.root(), ancestor);
        assert_eq!(
            size(&after.tree, env.root(), ancestor),
            (was.0 - gone.0, was.1 - gone.1),
            "{ancestor}"
        );
    }
    // Nothing outside the removed subtree moved.
    for rel in ["leaf", "pair", "top", "other", "deep/a/b/keep.txt"] {
        assert_eq!(
            size(&after.tree, env.root(), rel),
            size(&before.tree, env.root(), rel)
        );
    }
}

#[test]
fn removing_several_items_with_two_in_one_parent_matches_a_walk_of_the_disk() {
    let env = Env::new();
    let before = env.scan();
    let (x, y) = (
        size(&before.tree, env.root(), "pair/x"),
        size(&before.tree, env.root(), "pair/y"),
    );
    let pair = size(&before.tree, env.root(), "pair");

    let after = assert_matches_a_walk(
        &env,
        &before,
        &["pair/x", "leaf", "pair/y", "deep/a/b/c/more", "top.txt"],
    );

    assert_eq!(
        size(&after.tree, env.root(), "pair"),
        (pair.0 - x.0 - y.0, pair.1 - x.1 - y.1)
    );
    assert_eq!(size(&after.tree, env.root(), "pair").0, 4000);
    assert!(after.tree.find(&env.root().join("pair/z/data")).is_some());
}

#[test]
fn removing_a_direct_child_of_the_root_matches_a_walk_of_the_disk() {
    let env = Env::new();
    let before = env.scan();
    let (root, top) = (
        size(&before.tree, env.root(), ""),
        size(&before.tree, env.root(), "top"),
    );

    let after = assert_matches_a_walk(&env, &before, &["top"]);

    assert_eq!(
        size(&after.tree, env.root(), ""),
        (root.0 - top.0, root.1 - top.1)
    );
    assert_eq!(after.tree.root_id, 0);
    assert_eq!(after.tree.root_path, before.tree.root_path);
}

#[test]
fn an_item_inside_another_removed_item_is_counted_once() {
    let env = Env::new();
    let before = env.scan();
    // The report names a folder and something below it; either order.
    for rels in [
        ["deep/a/b", "deep/a/b/c/more"],
        ["deep/a/b/c/more", "deep/a/b"],
    ] {
        let report = deleted(&before, env.root(), &rels);
        let after = scan_after_cleanup(&before, &report).unwrap();
        let gone = size(&before.tree, env.root(), "deep/a/b");
        let root = size(&before.tree, env.root(), "");
        assert_eq!(
            size(&after.tree, env.root(), ""),
            (root.0 - gone.0, root.1 - gone.1)
        );
        assert_eq!(size(&after.tree, env.root(), "deep/a").0, 800);
    }
    env.remove("deep/a/b");
    assert_matches_a_walk(&env, &env.scan(), &["leaf"]);
}

#[test]
fn trashed_items_leave_the_tree_like_deleted_ones() {
    let env = Env::new();
    let before = env.scan();
    let results = [
        ("leaf", ItemOutcome::Trashed),
        ("top", ItemOutcome::Deleted),
    ];
    let mut report = report(&before, env.root(), &results);
    report.disposal = Disposal::Trash;
    let after = scan_after_cleanup(&before, &report).unwrap();
    assert_eq!(after.tree.find(&env.root().join("leaf")), None);
    assert_eq!(after.tree.find(&env.root().join("top")), None);
    assert_eq!(
        after.tree,
        scan_after_cleanup(&before, &deleted(&before, env.root(), &["leaf", "top"]))
            .unwrap()
            .tree
    );
}

#[test]
fn skipped_and_not_executed_items_change_nothing() {
    let env = Env::new();
    let before = env.scan();
    let results = [
        (
            "leaf",
            ItemOutcome::Skipped("changed since the scan".into()),
        ),
        ("top", ItemOutcome::NotExecuted("managed operation".into())),
        // Not outcomes of a real run; they remove nothing either.
        ("pair/x", ItemOutcome::WouldDelete),
        ("pair/y", ItemOutcome::WouldTrash),
        // Skipped because it is gone from the tree: nothing to look up.
        ("not/in/the/tree", ItemOutcome::Skipped("missing".into())),
    ];
    let after =
        save_scan_after_cleanup(&env.paths, &before, &report(&before, env.root(), &results))
            .expect("nothing was removed, so nothing has to be scanned");
    assert_eq!(after, before);
    assert_eq!(after.tree, env.walk());
    assert_eq!(
        load_saved_scan(&env.paths, env.root()).unwrap().tree,
        before.tree
    );
}

#[test]
fn a_failed_item_a_dry_run_and_an_unknown_path_each_require_a_fresh_scan() {
    let env = Env::new();
    let before = env.scan();
    let untouched = before.clone();
    forget_saved_scan(&env.paths, env.root());

    // One failed item among removed ones: it may be partly gone.
    let failed = [
        ("leaf", ItemOutcome::Deleted),
        ("top", ItemOutcome::Failed("partly deleted".into())),
    ];
    let failed = report(&before, env.root(), &failed);
    // The same removal reported by a dry run.
    let mut dry = deleted(&before, env.root(), &["leaf"]);
    dry.dry_run = true;
    // A removed path that is not in the tree, and one outside the root.
    let missing = deleted(&before, env.root(), &["leaf", "leaf/never-scanned"]);
    let mut outside = deleted(&before, env.root(), &["leaf"]);
    outside.results[0].0.path = env.side.path().join("elsewhere");
    // The root itself.
    let mut whole = deleted(&before, env.root(), &["leaf"]);
    whole.results[0].0.path = env.root().to_path_buf();
    // The path is in the tree, as something other than what was removed.
    let mut other = deleted(&before, env.root(), &["leaf"]);
    other.results[0].0.identity = before
        .tree
        .node(before.tree.find(&env.root().join("top")).unwrap())
        .identity();

    for (name, report) in [
        ("failed", &failed),
        ("dry run", &dry),
        ("missing", &missing),
        ("outside", &outside),
        ("root", &whole),
        ("another identity", &other),
    ] {
        assert_eq!(scan_after_cleanup(&before, report), None, "{name}");
        assert_eq!(
            save_scan_after_cleanup(&env.paths, &before, report),
            None,
            "{name}"
        );
        assert_eq!(before, untouched, "{name}");
        assert!(
            load_saved_scan(&env.paths, env.root()).is_none(),
            "{name}: nothing is saved"
        );
    }
}

#[test]
fn errors_inside_removed_subtrees_are_dropped_and_the_rest_carries_over() {
    let env = Env::new();
    let mut before = env.scan();
    let error = |rel: &str| ScanError {
        path: env.root().join(rel),
        kind: ScanStatus::PermissionDenied,
        message: "denied".into(),
    };
    before.errors = vec![
        error("leaf"),
        error("leaf/locked"),
        error("deep/a/b/c/more/locked"),
        error("leafy"),
        error("other/locked"),
    ];
    before.complete = false;
    before.from_saved = true;
    before.scanned_at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);

    let report = deleted(&before, env.root(), &["leaf", "deep/a/b/c"]);
    let after = save_scan_after_cleanup(&env.paths, &before, &report).unwrap();

    // `leafy` only shares a prefix of the name with `leaf`: it is not inside it.
    assert_eq!(after.errors, [error("leafy"), error("other/locked")]);
    assert!(
        !after.complete,
        "a scan that missed something still missed it"
    );
    assert!(after.from_saved);
    assert_eq!(after.scanned_at, before.scanned_at);
    let loaded = load_saved_scan(&env.paths, env.root()).unwrap();
    assert_eq!(loaded.errors, after.errors);
    assert_eq!(
        (loaded.complete, loaded.scanned_at),
        (false, before.scanned_at)
    );
}

#[test]
fn a_failed_save_is_reported_and_the_updated_scan_is_still_returned() {
    let env = Env::new();
    let before = env.scan();
    let report = deleted(&before, env.root(), &["leaf"]);
    // A file where the cache directory should be.
    fs::remove_dir_all(&env.paths.scan_cache_dir).unwrap();
    fs::write(&env.paths.scan_cache_dir, b"in the way").unwrap();

    let after = save_scan_after_cleanup(&env.paths, &before, &report).unwrap();

    let error = after
        .cache_error
        .clone()
        .expect("the failed save is reported");
    assert!(error.starts_with("Could not save this scan"), "{error}");
    assert_eq!(
        after.tree,
        scan_after_cleanup(&before, &report).unwrap().tree
    );
}

#[test]
fn a_tree_that_is_not_scanner_shaped_requires_a_fresh_scan() {
    let env = Env::new();
    let mut before = env.scan();
    let report = deleted(&before, env.root(), &["leaf"]);
    // Totals smaller than their parts.
    let leaf = before.tree.find(&env.root().join("leaf")).unwrap();
    let root = before.tree.node(0).logical_size();
    let too_small = before.tree.node(leaf).allocated_size() - 1;
    before.tree.set_sizes(0, root, too_small);
    assert_eq!(scan_after_cleanup(&before, &report), None);
}

/// A tree of `count` nodes: `dirs` directories under the root, the rest files spread evenly.
fn synthetic(count: usize, dirs: usize) -> Scan {
    let node = |id: usize, kind, size: u64| {
        let meta = NodeMeta {
            logical_size: size,
            allocated_size: size,
            modified_at: Some(SystemTime::UNIX_EPOCH),
            identity: Some(FileIdentity {
                device_id: 1,
                inode: id as u64,
            }),
            ..NodeMeta::new(kind)
        };
        (format!("entry-{id:07}"), meta)
    };
    // How many of the `count - 1 - dirs` files directory `dir` (1-based) holds.
    let files = count - 1 - dirs;
    let files_in = |dir: usize| (files / dirs + usize::from(dir <= files % dirs)) as u64;
    let mut tree = FileTreeBuilder::with_capacity(PathBuf::from("/synthetic"), count, 0);
    let (name, meta) = node(0, FileKind::Directory, 4096 * files as u64);
    tree.push(None, name.as_ref(), meta);
    for dir in 1..=dirs {
        let (name, meta) = node(dir, FileKind::Directory, 4096 * files_in(dir));
        tree.push(Some(0), name.as_ref(), meta);
    }
    // The files of one directory follow one another, as the children of a node do.
    for dir in 1..=dirs {
        for _ in 0..files_in(dir) {
            let (name, meta) = node(tree.len(), FileKind::File, 4096);
            tree.push(Some(dir as NodeId), name.as_ref(), meta);
        }
    }
    assert_eq!(tree.len(), count);
    Scan {
        tree: tree.finish(),
        errors: Vec::new(),
        complete: true,
        scanned_at: SystemTime::UNIX_EPOCH,
        from_saved: false,
        cache_error: None,
    }
}

#[test]
fn synthetic_tree_updates_like_a_scanned_one() {
    let before = synthetic(10_001, 100);
    let rels = ["entry-0000001", "entry-0000050", "entry-0000100"];
    let after =
        scan_after_cleanup(&before, &deleted(&before, Path::new("/synthetic"), &rels)).unwrap();
    // 3 directories of 99 files each.
    assert_eq!(after.tree.node_count(), 10_001 - 3 * 100);
    assert_eq!(after.tree.node(0).allocated_size(), 4096 * (9900 - 3 * 99));
    let dir = TempDir::new().unwrap();
    let cached = CachedScan {
        tree: after.tree,
        errors: Vec::new(),
        complete: true,
        scanned_at: SystemTime::UNIX_EPOCH,
    };
    scan_cache::save(dir.path(), &cached).unwrap();
    let loaded = scan_cache::load(dir.path(), Path::new("/synthetic")).unwrap();
    assert_eq!(loaded, Some(cached));
}

/// Cost on a tree of a million nodes. Run in a release build:
/// `cargo test --release -p shift-out-core -- --ignored app_timing_of_the_update --nocapture`
#[test]
#[ignore = "timing; run in a release build"]
fn app_timing_of_the_update_on_a_million_nodes() {
    // The root, 1000 directories and 999 files in each.
    const NODES: usize = 1_000_001;
    let before = synthetic(NODES, 1000);
    let rels: Vec<String> = (1..=10).map(|n| format!("entry-{:07}", n * 97)).collect();
    let rels: Vec<&str> = rels.iter().map(String::as_str).collect();
    let report = deleted(&before, Path::new("/synthetic"), &rels);

    let mut times = Vec::new();
    let mut after = None;
    for _ in 0..5 {
        let started = Instant::now();
        after = scan_after_cleanup(&before, &report);
        times.push(started.elapsed());
    }
    times.sort();
    let after = after.unwrap();
    // With the save, as the clients call it.
    let dir = TempDir::new().unwrap();
    let paths = DataPaths {
        history_db: dir.path().join("history.db"),
        rules_file: dir.path().join("rules.local.toml"),
        scan_cache_dir: dir.path().join("scan-cache"),
    };
    let started = Instant::now();
    let saved = save_scan_after_cleanup(&paths, &before, &report).unwrap();
    let with_save = started.elapsed();
    assert_eq!(saved.cache_error, None);
    println!("save_scan_after_cleanup (update and save to disk): {with_save:?}");
    // 10 directories of 999 files each.
    assert_eq!(after.tree.node_count(), NODES - 10 * 1000);
    let extra = NODES * (std::mem::size_of::<NodeId>() + 1);
    println!(
        "scan_after_cleanup, {NODES} nodes, 10 subtrees removed: median {:?}, min {:?}, max {:?}",
        times[2], times[0], times[4]
    );
    println!(
        "memory: the result is a second tree ({} nodes, {} bytes); working memory on top of it \
         is {} bytes ({} per node)",
        after.tree.node_count(),
        after.tree.heap_bytes(),
        extra,
        std::mem::size_of::<NodeId>() + 1
    );
}

/// (link count, names below the root) of every multi-link file of `tree`.
fn links(tree: &FileTree) -> Vec<(u64, Vec<String>)> {
    tree.hard_links
        .iter()
        .map(|file| {
            let names = file.names.iter().map(|&name| {
                let path = tree.path_of(name);
                let below = path.strip_prefix(&tree.root_path).unwrap();
                below.to_str().unwrap().to_string()
            });
            (file.link_count, names.collect())
        })
        .collect()
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

#[test]
fn the_scan_of_the_linked_root_counts_each_file_at_its_first_name() {
    let env = Env::with_links();
    let scan = env.scan();
    assert_eq!(scan.tree.check_hard_links(), Ok(()));
    for (first, others, len) in LINKED {
        assert_eq!(
            size(&scan.tree, env.root(), first).0,
            *len as u64,
            "{first}"
        );
        for other in others.iter().filter(|other| !other.starts_with("OUTSIDE/")) {
            assert_eq!(size(&scan.tree, env.root(), other), (0, 0), "{other}");
        }
    }
    // Ordered by the id of the first name: level by level, then by path.
    assert_eq!(
        links(&scan.tree),
        [
            (2, names(&["all/one", "all/two"])),
            (2, names(&["duo/first", "leaf/second"])),
            (
                3,
                names(&["links/a/blob", "links/b/blob", "deep/a/b/c/blob-link"])
            ),
            (2, names(&["links/b/out"])),
        ]
    );
}

#[test]
fn removing_a_folder_that_holds_all_links_of_a_file_matches_a_walk_of_the_disk() {
    let env = Env::with_links();
    let before = env.scan();
    let (root, all) = (
        size(&before.tree, env.root(), ""),
        size(&before.tree, env.root(), "all"),
    );
    assert_eq!(all.0, 15_000);

    let after = assert_matches_a_walk(&env, &before, &["all"]);

    assert_eq!(
        size(&after.tree, env.root(), ""),
        (root.0 - all.0, root.1 - all.1)
    );
    assert_eq!(links(&after.tree).len(), 3);
    assert!(
        !links(&after.tree)
            .iter()
            .any(|(_, names)| names[0] == "all/one")
    );
}

#[test]
fn removing_the_folder_with_the_carrying_name_moves_the_bytes_to_the_next_name() {
    let env = Env::with_links();
    let before = env.scan();
    let blob = size(&before.tree, env.root(), "links/a/blob");
    assert_eq!(blob.0, 40_000);
    let (root, links_dir, b) = (
        size(&before.tree, env.root(), ""),
        size(&before.tree, env.root(), "links"),
        size(&before.tree, env.root(), "links/b"),
    );
    let a = size(&before.tree, env.root(), "links/a");

    let after = assert_matches_a_walk(&env, &before, &["links/a"]);

    // The file is still on disk under two names; `links/b/blob` carries it now.
    assert_eq!(size(&after.tree, env.root(), "links/b/blob"), blob);
    assert_eq!(
        size(&after.tree, env.root(), "deep/a/b/c/blob-link"),
        (0, 0)
    );
    assert_eq!(
        size(&after.tree, env.root(), "links/b"),
        (b.0 + blob.0, b.1 + blob.1)
    );
    // `links` lost the folder and kept the file; so did the root.
    assert_eq!(
        size(&after.tree, env.root(), "links"),
        (links_dir.0 - a.0 + blob.0, links_dir.1 - a.1 + blob.1)
    );
    assert_eq!(
        size(&after.tree, env.root(), ""),
        (root.0 - a.0 + blob.0, root.1 - a.1 + blob.1)
    );
    assert!(
        links(&after.tree).contains(&(2, names(&["links/b/blob", "deep/a/b/c/blob-link"]))),
        "{:?}",
        links(&after.tree)
    );
}

#[test]
fn removing_a_folder_with_a_name_that_does_not_carry_changes_no_bytes_of_the_file() {
    let env = Env::with_links();
    let before = env.scan();
    let blob = size(&before.tree, env.root(), "links/a/blob");
    let (root, b) = (
        size(&before.tree, env.root(), ""),
        size(&before.tree, env.root(), "links/b"),
    );

    // `links/b` holds a second name of `blob`, and the only name in the tree of `out`.
    let after = assert_matches_a_walk(&env, &before, &["links/b"]);

    assert_eq!(size(&after.tree, env.root(), "links/a/blob"), blob);
    assert_eq!(
        size(&after.tree, env.root(), ""),
        (root.0 - b.0, root.1 - b.1)
    );
    assert_eq!(
        links(&after.tree),
        [
            (2, names(&["all/one", "all/two"])),
            (2, names(&["duo/first", "leaf/second"])),
            (2, names(&["links/a/blob", "deep/a/b/c/blob-link"])),
        ]
    );
}

#[test]
fn a_file_left_with_one_link_is_an_ordinary_file_again() {
    let env = Env::with_links();
    let before = env.scan();
    let first = size(&before.tree, env.root(), "duo/first");
    assert_eq!(first.0, 21_000);
    let leaf = size(&before.tree, env.root(), "leaf");

    // The carrying name goes: the other name takes the bytes and the file has one link.
    let after = assert_matches_a_walk(&env, &before, &["duo"]);
    assert_eq!(size(&after.tree, env.root(), "leaf/second"), first);
    assert_eq!(
        size(&after.tree, env.root(), "leaf"),
        (leaf.0 + first.0, leaf.1 + first.1)
    );
    assert!(
        !links(&after.tree)
            .iter()
            .any(|(_, names)| names.contains(&"leaf/second".to_string()))
    );

    // The other way round, on a new root: the name that does not carry goes.
    let env = Env::with_links();
    let before = env.scan();
    let after = assert_matches_a_walk(&env, &before, &["leaf"]);
    assert_eq!(size(&after.tree, env.root(), "duo/first"), first);
    assert_eq!(links(&after.tree).len(), 3);
}

#[test]
fn removing_two_of_three_names_in_one_cleanup_leaves_the_bytes_at_the_third() {
    let env = Env::with_links();
    let before = env.scan();
    let blob = size(&before.tree, env.root(), "links/a/blob");
    let deep = size(&before.tree, env.root(), "deep");

    let after = assert_matches_a_walk(&env, &before, &["links", "all", "top.txt"]);

    assert_eq!(size(&after.tree, env.root(), "deep/a/b/c/blob-link"), blob);
    for ancestor in ["deep/a/b/c", "deep/a/b", "deep/a", "deep"] {
        let was = size(&before.tree, env.root(), ancestor);
        assert_eq!(
            size(&after.tree, env.root(), ancestor),
            (was.0 + blob.0, was.1 + blob.1),
            "{ancestor}"
        );
    }
    assert_eq!(size(&after.tree, env.root(), "deep").0, deep.0 + 40_000);
    // One link is left, so the file is not in the table; `duo` is untouched.
    assert_eq!(
        links(&after.tree),
        [(2, names(&["duo/first", "leaf/second"]))]
    );
}

#[test]
fn a_name_moved_to_the_trash_is_still_a_link_of_the_file() {
    let env = Env::with_links();
    let before = env.scan();
    let first = size(&before.tree, env.root(), "duo/first");
    let blob = size(&before.tree, env.root(), "links/a/blob");

    // `duo` is moved out of the root, `links/a` is deleted. The file of `duo` keeps both
    // links, one of them where the scan does not look.
    let results = [
        ("duo", ItemOutcome::Trashed),
        ("links/a", ItemOutcome::Deleted),
    ];
    let after = assert_outcomes_match_a_walk(&env, &before, &results);

    assert_eq!(size(&after.tree, env.root(), "leaf/second"), first);
    assert_eq!(size(&after.tree, env.root(), "links/b/blob"), blob);
    assert_eq!(
        links(&after.tree),
        [
            (2, names(&["all/one", "all/two"])),
            (2, names(&["leaf/second"])),
            (2, names(&["links/b/blob", "deep/a/b/c/blob-link"])),
            (2, names(&["links/b/out"])),
        ]
    );
}
