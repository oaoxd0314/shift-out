use std::collections::BTreeMap;
use std::fs::{self, File, Permissions};
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::*;
use crate::model::NodeRef;

fn run(root: &Path) -> ScanResult {
    scan(
        root,
        &ScanOptions::default(),
        &AtomicBool::new(false),
        &mut |_| {},
    )
}

fn write(path: &Path, len: usize) {
    File::create(path)
        .unwrap()
        .write_all(&vec![7u8; len])
        .unwrap();
}

fn node<'a>(result: &'a ScanResult, path: &Path) -> NodeRef<'a> {
    let id = result
        .tree
        .find(path)
        .unwrap_or_else(|| panic!("missing {path:?}"));
    result.tree.node(id)
}

fn assert_invariants(tree: &FileTree) {
    for (i, n) in tree.nodes().enumerate() {
        assert_eq!(n.id() as usize, i);
        for child in tree.children(n.id()) {
            assert_eq!(tree.node(child).parent_id(), Some(n.id()));
            assert!(child > n.id(), "a child has a larger id than its parent");
        }
    }
    assert_eq!(tree.check_hard_links(), Ok(()));
}

/// The order the scanner promises, which depends on the content of the tree only: the
/// children of a directory are sorted by name and have consecutive ids, and directories are
/// read level by level, so the first children of the nodes ascend with the nodes.
fn assert_canonical_order(tree: &FileTree) {
    let mut next = 1;
    for node in tree.nodes() {
        let children = tree.children(node.id());
        for (position, child) in children.clone().enumerate() {
            assert_eq!(child, next + position as NodeId, "ids are level by level");
        }
        next += children.len() as NodeId;
        let names: Vec<_> = children.map(|c| tree.node(c).name()).collect();
        assert!(
            names.windows(2).all(|pair| pair[0] < pair[1]),
            "children of {:?} are sorted by name",
            tree.path_of(node.id())
        );
    }
    assert_eq!(next as usize, tree.node_count());
}

/// Kind and sizes of every node by its path below the root: what a scan says about a tree,
/// without the things that differ between two copies of it (ids of inodes, times).
fn sizes_by_path(tree: &FileTree) -> BTreeMap<PathBuf, (FileKind, u64, u64)> {
    let mut sizes = BTreeMap::new();
    for node in tree.nodes() {
        let path = tree.path_of(node.id());
        let below = path.strip_prefix(&tree.root_path).unwrap().to_path_buf();
        // A directory's own blocks depend on how it was filled; leave them out by taking
        // the sum of what is below it.
        let allocated = match node.kind() {
            FileKind::Directory => allocated_below(tree, node.id()),
            _ => node.allocated_size(),
        };
        sizes.insert(below, (node.kind(), node.logical_size(), allocated));
    }
    sizes
}

fn allocated_below(tree: &FileTree, dir: NodeId) -> u64 {
    tree.children(dir)
        .map(|child| match tree.node(child).kind() {
            FileKind::Directory => allocated_below(tree, child),
            _ => tree.node(child).allocated_size(),
        })
        .sum()
}

/// (link count, paths of the names below the root) of every multi-link file.
fn links_by_path(tree: &FileTree) -> Vec<(u64, Vec<PathBuf>)> {
    tree.hard_links
        .iter()
        .map(|file| {
            let names = file.names.iter().map(|&name| {
                let path = tree.path_of(name);
                path.strip_prefix(&tree.root_path).unwrap().to_path_buf()
            });
            (file.link_count, names.collect())
        })
        .collect()
}

#[test]
fn scanner_nested_dirs_aggregate() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir_all(root.join("a/b/c")).unwrap();
    write(&root.join("top.bin"), 1000);
    write(&root.join("a/one.bin"), 5000);
    write(&root.join("a/b/two.bin"), 20_000);
    write(&root.join("a/b/c/three.bin"), 300);

    let result = run(root);
    assert!(result.complete);
    assert!(result.errors.is_empty());
    assert_invariants(&result.tree);
    assert_eq!(result.tree.root_path, root);
    assert_eq!(result.tree.node_count(), 8);

    assert_eq!(node(&result, &root.join("a/b/c")).logical_size(), 300);
    assert_eq!(node(&result, &root.join("a/b")).logical_size(), 20_300);
    assert_eq!(node(&result, &root.join("a")).logical_size(), 25_300);
    let root_node = result.tree.node(result.tree.root_id);
    assert_eq!(root_node.kind(), FileKind::Directory);
    assert_eq!(root_node.logical_size(), 26_300);
    assert!(root_node.allocated_size() >= 26_300);

    let file = node(&result, &root.join("a/b/two.bin"));
    assert_eq!(file.kind(), FileKind::File);
    assert_eq!(file.logical_size(), 20_000);
    assert!(file.allocated_size() >= 20_000);
    assert!(file.identity().is_some());
    assert!(file.modified_at().is_some());
}

#[test]
fn scanner_empty_dir() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir(tmp.path().join("empty")).unwrap();

    let result = run(tmp.path());
    assert!(result.complete);
    assert_invariants(&result.tree);
    let empty = node(&result, &tmp.path().join("empty"));
    assert_eq!(empty.kind(), FileKind::Directory);
    assert_eq!(empty.logical_size(), 0);
    assert_eq!(empty.scan_status(), ScanStatus::Ok);
    assert!(result.tree.children(empty.id()).is_empty());
}

#[test]
fn scanner_symlink_not_followed() {
    let tmp = tempfile::tempdir().unwrap();
    let big = tmp.path().join("big");
    let scanned = tmp.path().join("scanned");
    fs::create_dir(&big).unwrap();
    fs::create_dir(&scanned).unwrap();
    write(&big.join("huge.bin"), 1_000_000);
    write(&scanned.join("small.bin"), 100);
    std::os::unix::fs::symlink(&big, scanned.join("link")).unwrap();

    let result = run(&scanned);
    assert!(result.complete);
    let link = node(&result, &scanned.join("link"));
    assert_eq!(link.kind(), FileKind::Symlink);
    assert!(result.tree.children(link.id()).is_empty());
    assert_eq!(
        link.logical_size(),
        fs::symlink_metadata(scanned.join("link")).unwrap().len()
    );
    assert_eq!(result.tree.node_count(), 3);
    let root = result.tree.node(result.tree.root_id);
    assert_eq!(root.logical_size(), 100 + link.logical_size());
    assert!(root.allocated_size() < 1_000_000);
}

#[test]
fn scanner_hard_link_counted_once() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("orig.bin"), 50_000);
    fs::hard_link(root.join("orig.bin"), root.join("alias.bin")).unwrap();

    let result = run(root);
    assert!(result.complete);
    assert_eq!(result.tree.node_count(), 3);
    let orig = node(&result, &root.join("orig.bin"));
    let alias = node(&result, &root.join("alias.bin"));
    assert_eq!(orig.identity(), alias.identity());
    // Both names are in one directory: the one that sorts first carries the bytes, although
    // the other one was created first.
    assert_eq!((alias.logical_size(), orig.logical_size()), (50_000, 0));
    assert!(alias.allocated_size() >= 50_000);
    assert_eq!(orig.allocated_size(), 0);

    let root_node = result.tree.node(result.tree.root_id);
    assert_eq!(root_node.logical_size(), 50_000);
    assert_eq!(
        root_node.allocated_size(),
        alias.allocated_size() + fs::metadata(root).unwrap().blocks() * 512
    );
    assert_eq!(
        links_by_path(&result.tree),
        [(
            2,
            vec![PathBuf::from("alias.bin"), PathBuf::from("orig.bin")]
        )]
    );
    assert_invariants(&result.tree);
}

/// One file with names in different directories, laid out by `build`, which decides the
/// order in which the directories and the names come into being.
fn linked_tree(build: fn(&Path)) -> (tempfile::TempDir, ScanResult) {
    let tmp = tempfile::tempdir().unwrap();
    build(tmp.path());
    let result = run(tmp.path());
    assert!(result.complete);
    assert_invariants(&result.tree);
    assert_canonical_order(&result.tree);
    (tmp, result)
}

#[test]
fn scanner_hard_link_attribution_does_not_depend_on_creation_order() {
    // The same content three times. The linked file has three names: one in `b`, one in
    // `z`, and one two levels down in `m/in`.
    fn plain_files(root: &Path) {
        write(&root.join("b/other.bin"), 700);
        write(&root.join("m/in/extra.bin"), 9000);
        write(&root.join("z/zz.bin"), 10);
    }
    let forward = |root: &Path| {
        for dir in ["b", "m/in", "z"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        write(&root.join("b/name-b"), 30_000);
        fs::hard_link(root.join("b/name-b"), root.join("m/in/name-deep")).unwrap();
        fs::hard_link(root.join("b/name-b"), root.join("z/name-z")).unwrap();
        plain_files(root);
    };
    let backward = |root: &Path| {
        for dir in ["z", "m/in", "b"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        plain_files(root);
        write(&root.join("z/name-z"), 30_000);
        fs::hard_link(root.join("z/name-z"), root.join("m/in/name-deep")).unwrap();
        fs::hard_link(root.join("z/name-z"), root.join("b/name-b")).unwrap();
    };
    let deep_first = |root: &Path| {
        fs::create_dir_all(root.join("m/in")).unwrap();
        write(&root.join("m/in/name-deep"), 30_000);
        // Many other entries are made before the remaining names, so the directories do not
        // list them in the same position.
        for filler in 0..40 {
            write(&root.join(format!("m/in/filler-{filler:02}")), 1);
        }
        for dir in ["z", "b"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        fs::hard_link(root.join("m/in/name-deep"), root.join("z/name-z")).unwrap();
        fs::hard_link(root.join("m/in/name-deep"), root.join("b/name-b")).unwrap();
        plain_files(root);
        for filler in 0..40 {
            fs::remove_file(root.join(format!("m/in/filler-{filler:02}"))).unwrap();
        }
    };

    let (_a, first) = linked_tree(forward);
    let (_b, second) = linked_tree(backward);
    let (_c, third) = linked_tree(deep_first);

    // `b/name-b` and `z/name-z` are equally shallow; `b/name-b` sorts first.
    let expected_links = [(
        3,
        vec![
            PathBuf::from("b/name-b"),
            PathBuf::from("z/name-z"),
            PathBuf::from("m/in/name-deep"),
        ],
    )];
    let sizes = sizes_by_path(&first.tree);
    assert_eq!(sizes[Path::new("b/name-b")].1, 30_000);
    assert_eq!(sizes[Path::new("z/name-z")], (FileKind::File, 0, 0));
    assert_eq!(sizes[Path::new("m/in/name-deep")], (FileKind::File, 0, 0));
    assert_eq!(sizes[Path::new("b")].1, 30_700);
    assert_eq!(sizes[Path::new("z")].1, 10);
    assert_eq!(sizes[Path::new("m")].1, 9000);
    assert_eq!(sizes[Path::new("")].1, 39_710);
    for other in [&second, &third] {
        assert_eq!(sizes_by_path(&other.tree), sizes);
        assert_eq!(links_by_path(&other.tree), expected_links);
        // The same content gives the same ids, node for node.
        assert_eq!(first.tree.node_count(), other.tree.node_count());
        // The root's own name is the tempdir's.
        for (ours, theirs) in first.tree.nodes().zip(other.tree.nodes()).skip(1) {
            assert_eq!(
                (
                    ours.name(),
                    ours.parent_id(),
                    ours.kind(),
                    ours.logical_size()
                ),
                (
                    theirs.name(),
                    theirs.parent_id(),
                    theirs.kind(),
                    theirs.logical_size()
                )
            );
        }
        for node in first.tree.nodes() {
            assert_eq!(
                first.tree.children(node.id()),
                other.tree.children(node.id())
            );
        }
    }
    assert_eq!(links_by_path(&first.tree), expected_links);

    // A second scan of an unchanged tree is the same tree in every field.
    for (tmp, result) in [(&_a, &first), (&_b, &second), (&_c, &third)] {
        assert_eq!(run(tmp.path()).tree, result.tree);
    }
}

#[test]
fn scanner_shallowest_name_carries_and_a_name_outside_the_root_is_counted_by_the_link_count() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("scanned");
    fs::create_dir_all(root.join("a/deep/er")).unwrap();
    fs::create_dir_all(root.join("zz")).unwrap();
    fs::create_dir_all(tmp.path().join("elsewhere")).unwrap();
    // `a/deep/er/first` sorts before `zz/last` as a path, and `zz/last` is shallower.
    write(&root.join("a/deep/er/first"), 8000);
    fs::hard_link(root.join("a/deep/er/first"), root.join("zz/last")).unwrap();
    fs::hard_link(
        root.join("a/deep/er/first"),
        tmp.path().join("elsewhere/third"),
    )
    .unwrap();
    // A file whose only other name is outside the root.
    write(&root.join("zz/solo"), 500);
    fs::hard_link(root.join("zz/solo"), tmp.path().join("elsewhere/solo")).unwrap();

    let result = run(&root);
    assert!(result.complete);
    assert_invariants(&result.tree);
    assert_canonical_order(&result.tree);
    assert_eq!(node(&result, &root.join("zz/last")).logical_size(), 8000);
    assert_eq!(
        node(&result, &root.join("a/deep/er/first")).logical_size(),
        0
    );
    assert_eq!(node(&result, &root.join("a")).logical_size(), 0);
    assert_eq!(node(&result, &root.join("zz/solo")).logical_size(), 500);
    assert_eq!(
        links_by_path(&result.tree),
        [
            (
                3,
                vec![PathBuf::from("zz/last"), PathBuf::from("a/deep/er/first")]
            ),
            (2, vec![PathBuf::from("zz/solo")]),
        ]
    );
}

#[test]
fn scanner_orders_a_directory_by_name_whatever_the_file_system_lists() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    // Names whose byte order differs from the order of creation and from case-insensitive
    // order; some are directories with children of their own.
    let names = [
        "zeta", "Alpha", "beta", "a.b", "a", "a-b", "B", "10", "9", "_x", "~y", "é", "aa",
    ];
    for (position, name) in names.iter().enumerate() {
        if position % 3 == 0 {
            fs::create_dir(root.join(name)).unwrap();
            for inner in ["q", "P", "r", "0"] {
                write(&root.join(name).join(inner), 10);
            }
        } else {
            write(&root.join(name), 10);
        }
    }
    let result = run(root);
    assert!(result.complete);
    assert_invariants(&result.tree);
    assert_canonical_order(&result.tree);
    let listed: Vec<_> = result
        .tree
        .children(result.tree.root_id)
        .map(|child| result.tree.node(child).name().to_str().unwrap())
        .collect();
    let mut sorted = names.to_vec();
    sorted.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    assert_eq!(listed, sorted);
}

#[test]
fn scanner_unreadable_dir_reported_and_siblings_scanned() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let locked = root.join("locked");
    fs::create_dir(&locked).unwrap();
    write(&locked.join("hidden.bin"), 10);
    fs::create_dir(root.join("open")).unwrap();
    write(&root.join("open/visible.bin"), 4321);
    fs::set_permissions(&locked, Permissions::from_mode(0o000)).unwrap();

    let result = run(root);
    fs::set_permissions(&locked, Permissions::from_mode(0o755)).unwrap();

    assert!(!result.complete);
    assert_eq!(result.errors.len(), 1);
    assert_eq!(result.errors[0].path, locked);
    assert_eq!(result.errors[0].kind, ScanStatus::PermissionDenied);
    assert!(!result.errors[0].message.is_empty());

    let locked_node = node(&result, &locked);
    assert_eq!(locked_node.scan_status(), ScanStatus::PermissionDenied);
    assert!(result.tree.children(locked_node.id()).is_empty());
    assert_eq!(
        node(&result, &root.join("open/visible.bin")).logical_size(),
        4321
    );
    assert_eq!(
        node(&result, &root.join("open")).scan_status(),
        ScanStatus::Ok
    );
    assert_invariants(&result.tree);
}

#[test]
fn scanner_cancel_before_start() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir_all(root.join("a/b")).unwrap();
    write(&root.join("a/b/f.bin"), 100);

    let mut calls = 0;
    let started = Instant::now();
    let result = scan(
        root,
        &ScanOptions::default(),
        &AtomicBool::new(true),
        &mut |_| calls += 1,
    );
    assert!(started.elapsed().as_millis() < 500);
    assert!(!result.complete);
    assert_eq!(result.tree.node_count(), 1);
    assert_eq!(result.tree.root_path, root);
    assert_invariants(&result.tree);
    assert_eq!(calls, 1);
}

#[test]
fn scanner_cancel_inside_a_large_directory_stops_before_the_rest() {
    const FILES: usize = 20_000;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for i in 0..FILES {
        write(&root.join(format!("f{i:05}")), 10);
    }

    // With a zero interval progress is reported after the first entry; cancelling from
    // there raises the flag while the directory is being read.
    let cancel = AtomicBool::new(false);
    // (Progress while the builder still waits for the directory reports the root alone.)
    let (result, _) = scan_with(
        root,
        &ScanOptions::default(),
        &cancel,
        &mut |progress| {
            if progress.scanned_entries > 1 {
                cancel.store(true, Ordering::Relaxed)
            }
        },
        Tuning {
            progress_interval: Duration::ZERO,
            ..Tuning::default()
        },
    );

    assert!(!result.complete);
    assert!(result.errors.is_empty());
    let visited = result.tree.node_count() - 1;
    assert!(
        (1..=CANCEL_INTERVAL).contains(&visited),
        "visited {visited} of {FILES}"
    );
    // What was read is a consistent tree: every node hangs off the root and is aggregated.
    assert_invariants(&result.tree);
    let root_node = result.tree.node(result.tree.root_id);
    assert_eq!(result.tree.children(result.tree.root_id).len(), visited);
    assert_eq!(root_node.logical_size(), 10 * visited as u64);
    assert_eq!(
        root_node.allocated_size(),
        result
            .tree
            .nodes()
            .skip(1)
            .map(|n| n.allocated_size())
            .sum::<u64>()
            + fs::metadata(root).unwrap().blocks() * 512
    );
}

#[test]
fn scanner_directory_on_another_device_is_listed_but_not_entered() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir_all(root.join("local")).unwrap();
    fs::create_dir_all(root.join("mount/inner")).unwrap();
    write(&root.join("local/a.bin"), 100);
    write(&root.join("mount/inner/b.bin"), 200);

    // Pretends `mount` is the mount point of another volume.
    fn fake_device(name: &std::ffi::OsStr, device: u64) -> u64 {
        if name == "mount" { device + 1 } else { device }
    }
    let scan_as = |cross_volumes| {
        let opts = ScanOptions {
            cross_volumes,
            ..ScanOptions::default()
        };
        let tuning = Tuning {
            device_of: fake_device,
            ..Tuning::default()
        };
        scan_with(root, &opts, &AtomicBool::new(false), &mut |_| {}, tuning).0
    };

    let stay = scan_as(false);
    assert!(stay.complete);
    assert_invariants(&stay.tree);
    let mount = node(&stay, &root.join("mount"));
    assert_eq!(mount.kind(), FileKind::Directory);
    assert_eq!(mount.logical_size(), 0);
    assert!(stay.tree.children(mount.id()).is_empty());
    assert!(stay.tree.find(&root.join("mount/inner")).is_none());
    assert_eq!(node(&stay, &root.join("local")).logical_size(), 100);
    assert_eq!(stay.tree.node(stay.tree.root_id).logical_size(), 100);

    let cross = scan_as(true);
    assert!(cross.complete);
    assert_invariants(&cross.tree);
    assert_eq!(
        node(&cross, &root.join("mount/inner/b.bin")).logical_size(),
        200
    );
    assert_eq!(cross.tree.node(cross.tree.root_id).logical_size(), 300);
}

#[test]
fn scanner_missing_root_is_error() {
    let tmp = tempfile::tempdir().unwrap();
    let result = run(&tmp.path().join("nope"));
    assert!(!result.complete);
    assert_eq!(result.errors.len(), 1);
    assert_eq!(result.tree.node_count(), 1);
    assert_eq!(result.tree.node(0).scan_status(), ScanStatus::Error);
    assert_invariants(&result.tree);
}

#[test]
fn scanner_allocated_matches_du() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir_all(root.join("sub/deep")).unwrap();
    File::create(root.join("empty")).unwrap();
    write(&root.join("one_byte"), 1);
    write(&root.join("sub/multi_block.bin"), 300_000);
    write(&root.join("sub/deep/odd.bin"), 12_345);
    // Sparse: 16 MiB logical, almost nothing allocated.
    File::create(root.join("sub/sparse.bin"))
        .unwrap()
        .set_len(16 * 1024 * 1024)
        .unwrap();
    fs::hard_link(
        root.join("sub/multi_block.bin"),
        root.join("sub/deep/link.bin"),
    )
    .unwrap();

    let result = run(root);
    assert!(result.complete);
    let root_node = result.tree.node(result.tree.root_id);

    let out = Command::new("du").arg("-sk").arg(root).output().unwrap();
    assert!(out.status.success());
    let du_kib: u64 = String::from_utf8(out.stdout)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap();

    println!(
        "scanner allocated_size = {} bytes, du -sk x1024 = {} bytes, logical_size = {} bytes",
        root_node.allocated_size(),
        du_kib * 1024,
        root_node.logical_size()
    );
    // du -sk rounds the 512-byte block total up to whole KiB; apply the same rounding.
    assert_eq!(root_node.allocated_size().div_ceil(1024), du_kib);
    assert!(root_node.logical_size() > 16 * 1024 * 1024);
    assert!(root_node.allocated_size() < 16 * 1024 * 1024);
}

// --- several reader threads ---

fn run_threads(root: &Path, threads: usize) -> ScanResult {
    let opts = ScanOptions {
        threads,
        ..ScanOptions::default()
    };
    scan(root, &opts, &AtomicBool::new(false), &mut |_| {})
}

/// A tree with every kind of thing the scanner treats differently: wide and deep
/// directories, empty ones, one large directory, hard links across directories and to
/// outside the root, symlinks, and directories that cannot be read. Returns the directories
/// whose permissions `unlock` has to restore.
fn varied_tree(root: &Path) -> Vec<PathBuf> {
    for a in 0..12 {
        for b in 0..6 {
            let dir = root.join(format!("wide-{a:02}/sub-{b}"));
            fs::create_dir_all(&dir).unwrap();
            for file in 0..(a + b) % 7 {
                write(&dir.join(format!("f{file}")), 100 * (file + 1));
            }
        }
    }
    let mut deep = root.join("deep");
    for level in 0..14 {
        deep.push(format!("level-{level}"));
        fs::create_dir_all(&deep).unwrap();
        write(&deep.join("file"), 3000 + level);
        fs::create_dir(deep.join("empty")).unwrap();
    }
    let large = root.join("large");
    fs::create_dir(&large).unwrap();
    for file in 0..1500 {
        File::create(large.join(format!("entry-{file:04}"))).unwrap();
    }
    // Hard links: across directories, within one, and to a name the scan does not see.
    write(&root.join("wide-03/sub-1/linked"), 12_000);
    fs::hard_link(
        root.join("wide-03/sub-1/linked"),
        root.join("wide-09/sub-4/linked-too"),
    )
    .unwrap();
    fs::hard_link(root.join("wide-03/sub-1/linked"), deep.join("linked-deep")).unwrap();
    fs::hard_link(large.join("entry-0007"), large.join("entry-0007-again")).unwrap();
    std::os::unix::fs::symlink(root.join("large"), root.join("wide-00/to-large")).unwrap();
    std::os::unix::fs::symlink("nowhere", root.join("dangling")).unwrap();

    let locked = vec![
        root.join("wide-02/sub-3"),
        root.join("wide-07"),
        root.join("deep/level-0/level-1/level-2/empty"),
        root.join("locked-top"),
    ];
    fs::create_dir(root.join("locked-top")).unwrap();
    write(&root.join("locked-top/hidden"), 10);
    for dir in &locked {
        fs::set_permissions(dir, Permissions::from_mode(0o000)).unwrap();
    }
    locked
}

fn unlock(locked: &[PathBuf]) {
    for dir in locked {
        fs::set_permissions(dir, Permissions::from_mode(0o755)).unwrap();
    }
}

#[test]
fn scanner_tree_is_identical_for_every_thread_count_and_every_run() {
    let tmp = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let locked = varied_tree(root);
    fs::hard_link(root.join("large/entry-0100"), outside.path().join("kept")).unwrap();

    let reference = run_threads(root, 1);
    let mut scans = 1;
    let mut different = Vec::new();
    for round in 0..6 {
        for threads in [1, 2, 3, 4, 8, 16] {
            let result = run_threads(root, threads);
            scans += 1;
            if result.tree != reference.tree
                || result.errors != reference.errors
                || result.complete != reference.complete
            {
                different.push((round, threads));
            }
        }
    }
    // Also with the readers kept on a short leash, which changes who waits for whom.
    for (read_ahead_dirs, read_ahead_entries) in [(1, 1), (2, 10), (3, 1 << 20), (64, 1)] {
        let tuning = Tuning {
            read_ahead_dirs,
            read_ahead_entries,
            ..Tuning::default()
        };
        let opts = ScanOptions {
            threads: 8,
            ..ScanOptions::default()
        };
        let (result, _) = scan_with(root, &opts, &AtomicBool::new(false), &mut |_| {}, tuning);
        scans += 1;
        if result.tree != reference.tree || result.errors != reference.errors {
            different.push((read_ahead_dirs, read_ahead_entries));
        }
    }
    unlock(&locked);

    assert_eq!(different, [], "scans that differ from the first one");
    assert_eq!(scans, 41);
    assert_invariants(&reference.tree);
    assert_canonical_order(&reference.tree);
    // The tree has what was put there.
    assert!(!reference.complete);
    assert!(reference.tree.node_count() > 1500 + 72 + 28);
    assert_eq!(
        links_by_path(&reference.tree),
        [
            (
                2,
                vec![PathBuf::from("large/entry-0007"), {
                    PathBuf::from("large/entry-0007-again")
                }]
            ),
            (2, vec![PathBuf::from("large/entry-0100")]),
            (
                3,
                vec![
                    PathBuf::from("wide-03/sub-1/linked"),
                    PathBuf::from("wide-09/sub-4/linked-too"),
                    PathBuf::from(
                        "deep/level-0/level-1/level-2/level-3/level-4/level-5/level-6/level-7/\
                     level-8/level-9/level-10/level-11/level-12/level-13/linked-deep"
                    ),
                ]
            ),
        ]
    );
}

#[test]
fn scanner_unreadable_directories_are_reported_the_same_with_any_number_of_threads() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let locked = varied_tree(root);
    let results: Vec<ScanResult> = [1, 4, 8]
        .iter()
        .map(|&threads| run_threads(root, threads))
        .collect();
    unlock(&locked);

    let mut expected = locked.clone();
    expected.sort();
    for result in &results {
        assert!(!result.complete);
        let mut reported: Vec<_> = result.errors.iter().map(|e| e.path.clone()).collect();
        reported.sort();
        assert_eq!(reported, expected);
        for error in &result.errors {
            assert_eq!(error.kind, ScanStatus::PermissionDenied);
            let dir = node(result, &error.path);
            assert_eq!(dir.scan_status(), ScanStatus::PermissionDenied);
            assert!(result.tree.children(dir.id()).is_empty());
        }
        // Everything else was read: siblings of the locked directories and what is below
        // their parents.
        assert_eq!(
            node(result, &root.join("wide-02/sub-4")).scan_status(),
            ScanStatus::Ok
        );
        assert!(result.tree.find(&root.join("wide-02/sub-4/f0")).is_some());
        assert!(
            result
                .tree
                .find(&root.join("deep/level-0/level-1/level-2/level-3/file"))
                .is_some()
        );
        assert_eq!(
            result.errors, results[0].errors,
            "the same order every time"
        );
        assert_invariants(&result.tree);
    }
}

#[test]
fn scanner_directories_that_vanish_during_the_scan_are_left_out_without_an_error() {
    // Read on its own: a directory that is gone is an empty listing, not a failure.
    let gone = tempfile::tempdir().unwrap().path().join("gone");
    let listing = read_directory(&gone, &AtomicBool::new(false));
    assert!(listing.entries.is_empty() && listing.failure.is_none());
    assert!(listing.entry_errors.is_empty() && !listing.cancelled);

    // And while eight readers are at work: half of the directories are deleted under them.
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for dir in 0..300 {
        let path = root.join(format!("dir-{dir:03}/inner"));
        fs::create_dir_all(&path).unwrap();
        for file in 0..20 {
            File::create(path.join(format!("f{file:02}"))).unwrap();
        }
    }
    let result = std::thread::scope(|scope| {
        scope.spawn(|| {
            for dir in (0..300).step_by(2) {
                fs::remove_dir_all(root.join(format!("dir-{dir:03}"))).unwrap();
            }
        });
        run_threads(root, 8)
    });
    // Whatever was seen of the deleted half, nothing is an error and the tree holds up.
    assert_eq!(result.errors, []);
    assert!(result.complete);
    assert_invariants(&result.tree);
    assert_canonical_order(&result.tree);
    for dir in (1..300).step_by(2) {
        let inner = node(&result, &root.join(format!("dir-{dir:03}/inner")));
        assert_eq!(result.tree.children(inner.id()).len(), 20);
    }
    let total: u64 = result
        .tree
        .nodes()
        .skip(1)
        .filter(|n| n.kind() != FileKind::Directory)
        .map(|n| n.allocated_size())
        .sum();
    assert_eq!(total, 0, "only empty files");
}

/// `dirs` directories of `files` empty files each.
fn many_small_dirs(root: &Path, dirs: usize, files: usize) {
    for dir in 0..dirs {
        let path = root.join(format!("dir-{dir:04}"));
        fs::create_dir(&path).unwrap();
        for file in 0..files {
            File::create(path.join(format!("f{file:03}"))).unwrap();
        }
    }
}

#[test]
fn scanner_cancel_from_another_thread_returns_promptly_with_a_consistent_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    many_small_dirs(root, 400, 150);
    let total = 1 + 400 + 400 * 150;
    let uncancelled = Instant::now();
    assert_eq!(run_threads(root, 8).tree.node_count(), total);
    let full_scan = uncancelled.elapsed();

    for threads in [1, 2, 8] {
        let cancel = AtomicBool::new(false);
        let opts = ScanOptions {
            threads,
            ..ScanOptions::default()
        };
        let mut progress_threads = Vec::new();
        let (result, cancelled_at) = std::thread::scope(|scope| {
            let canceller = scope.spawn(|| {
                // Long enough for the scan to be under way, far shorter than a whole scan.
                std::thread::sleep(full_scan / 8);
                cancel.store(true, Ordering::Relaxed);
                Instant::now()
            });
            let result = scan(root, &opts, &cancel, &mut |_| {
                progress_threads.push(std::thread::current().id())
            });
            (result, canceller.join().unwrap())
        });
        // `scan` has returned, so its scope has ended: every reader thread is joined. The
        // time between the flag and the return covers the readers' last entries as well.
        let after_cancel = cancelled_at.elapsed();
        assert!(!result.complete, "{threads} threads");
        assert!(
            after_cancel < Duration::from_millis(500),
            "{threads} threads: returned {after_cancel:?} after the cancel"
        );
        let visited = result.tree.node_count();
        assert!(visited < total, "{threads} threads: {visited} of {total}");
        // What was built is a whole tree: every node hangs off the root, totals add up.
        assert_invariants(&result.tree);
        assert_canonical_order(&result.tree);
        assert!(result.errors.is_empty());
        let root_node = result.tree.node(result.tree.root_id);
        assert_eq!(root_node.logical_size(), 0);
        assert_eq!(
            root_node.allocated_size(),
            result
                .tree
                .nodes()
                .filter(|n| n.kind() == FileKind::Directory)
                .map(|n| fs::metadata(result.tree.path_of(n.id())).unwrap().blocks() * 512)
                .sum::<u64>()
        );
        // Progress is only ever reported on the thread that called `scan`.
        assert!(!progress_threads.is_empty());
        assert!(
            progress_threads
                .iter()
                .all(|&id| id == std::thread::current().id())
        );
    }
}

#[test]
fn scanner_cancel_inside_a_large_directory_with_any_number_of_threads() {
    const FILES: usize = 6000;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for i in 0..FILES {
        File::create(root.join(format!("f{i:05}"))).unwrap();
    }
    for threads in [1, 4, 16] {
        let cancel = AtomicBool::new(false);
        let opts = ScanOptions {
            threads,
            ..ScanOptions::default()
        };
        let tuning = Tuning {
            progress_interval: Duration::ZERO,
            ..Tuning::default()
        };
        let mut on_progress = |progress: ScanProgress| {
            if progress.scanned_entries > 1 {
                cancel.store(true, Ordering::Relaxed)
            }
        };
        let (result, _) = scan_with(root, &opts, &cancel, &mut on_progress, tuning);
        assert!(!result.complete);
        let visited = result.tree.node_count() - 1;
        assert!(
            (1..=CANCEL_INTERVAL).contains(&visited),
            "{threads} threads: visited {visited} of {FILES}"
        );
        assert_invariants(&result.tree);
        // The part that was built is the start of the sorted directory.
        let first = result.tree.children(result.tree.root_id).start;
        assert_eq!(result.tree.node(first).name(), "f00000");
    }
}

#[test]
fn scanner_reads_ahead_of_the_builder_only_within_its_bounds() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    const FILES: usize = 30;
    many_small_dirs(root, 300, FILES);
    let opts = ScanOptions {
        threads: 8,
        ..ScanOptions::default()
    };
    let scan_tuned = |tuning| scan_with(root, &opts, &AtomicBool::new(false), &mut |_| {}, tuning);

    let (reference, ahead) = scan_tuned(Tuning::default());
    assert!(reference.complete);
    assert_eq!(reference.tree.node_count(), 1 + 300 + 300 * FILES);
    assert!(ahead.dirs <= READ_AHEAD_DIRS, "{ahead:?}");
    assert!(
        ahead.dirs > 1,
        "several directories are read ahead: {ahead:?}"
    );

    for (dirs, entries) in [(1, 1 << 20), (4, 1 << 20), (4, 64), (300, 100)] {
        let (result, ahead) = scan_tuned(Tuning {
            read_ahead_dirs: dirs,
            read_ahead_entries: entries,
            ..Tuning::default()
        });
        assert_eq!(result.tree, reference.tree);
        // Never more directories out than allowed. Entries: none is handed out at or above
        // the limit, so what waits is below the limit plus the directories then on their
        // way, the root's 300 entries being the largest of them.
        assert!(ahead.dirs <= dirs, "limit {dirs}: {ahead:?}");
        let most = (entries - 1) + dirs.min(300) * FILES;
        assert!(
            ahead.entries <= most.max(300),
            "limit {entries} entries, {dirs} dirs: {ahead:?}"
        );
        // Where a directory's link count tells its size in advance (APFS), the limit holds
        // without counting the directories handed out: what waits is below the limit plus
        // the directory the builder needs next and the one that crossed the limit.
        if cfg!(target_os = "macos") {
            let most = (entries - 1) + 2 * FILES;
            assert!(
                ahead.entries <= most.max(300),
                "limit {entries} entries: {ahead:?}"
            );
        }
    }
}

#[test]
fn scanner_default_thread_count_is_the_number_of_cores_up_to_sixteen() {
    let cores = std::thread::available_parallelism().unwrap().get();
    assert_eq!(default_threads(), cores.min(16));
    // 0 means the default, and a count far above the number of cores is still a scan.
    let tmp = tempfile::tempdir().unwrap();
    many_small_dirs(tmp.path(), 20, 5);
    let reference = run_threads(tmp.path(), 0);
    assert_eq!(reference.tree.node_count(), 1 + 20 + 100);
    assert_eq!(run_threads(tmp.path(), 64).tree, reference.tree);
    // A root that is a file has nothing to read.
    let file = tmp.path().join("dir-0000/f000");
    let single = run_threads(&file, 4);
    assert!(single.complete);
    assert_eq!(single.tree.node_count(), 1);
}

#[test]
fn scanner_progress_names_a_directory_of_the_tree_and_reads_the_clock_once_per_256_entries() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    many_small_dirs(root, 40, 100);
    fs::create_dir_all(root.join("dir-0007/a/b/c")).unwrap();
    write(&root.join("dir-0007/a/b/c/file"), 5000);
    let opts = ScanOptions {
        threads: 4,
        ..ScanOptions::default()
    };
    // With no interval to wait for, every look at the clock is a report.
    let tuning = Tuning {
        progress_interval: Duration::ZERO,
        ..Tuning::default()
    };
    let mut reports = Vec::new();
    let mut on_progress = |progress: ScanProgress| reports.push(progress);
    let (result, _) = scan_with(
        root,
        &opts,
        &AtomicBool::new(false),
        &mut on_progress,
        tuning,
    );
    assert!(result.complete);
    let entries = result.tree.node_count();
    assert_eq!(entries, 1 + 40 + 40 * 100 + 4);

    for pair in reports.windows(2) {
        assert!(pair[0].scanned_entries <= pair[1].scanned_entries);
        assert!(pair[0].scanned_bytes <= pair[1].scanned_bytes);
    }
    for report in &reports {
        let dir = result.tree.find(&report.current_dir);
        let dir = dir.unwrap_or_else(|| panic!("{:?} is not in the tree", report.current_dir));
        assert_eq!(result.tree.node(dir).kind(), FileKind::Directory);
    }
    let last = reports.last().unwrap();
    assert_eq!(last.scanned_entries, entries as u64);
    assert_eq!(
        last.scanned_bytes,
        result.tree.node(result.tree.root_id).allocated_size()
    );
    // The deepest directory is the last one built, so the closing report names it.
    assert_eq!(last.current_dir, root.join("dir-0007/a/b/c"));

    // While building: one report for the first entry and one per 256 entries after it. Then
    // the closing one. A report made while waiting for a reader repeats the count before it
    // (or is the root alone, before anything is built), so counting the distinct counts
    // above 1 leaves those out.
    let mut counts: Vec<u64> = reports.iter().map(|r| r.scanned_entries).collect();
    counts.dedup();
    counts.retain(|&count| count > 1);
    let while_building = (entries - 1).div_ceil(CLOCK_INTERVAL as usize);
    assert_eq!(
        counts.len(),
        while_building + 1,
        "{counts:?} for {entries} entries"
    );
    assert_eq!(counts[0], 2);
    assert_eq!(counts[1], 2 + u64::from(CLOCK_INTERVAL));
}

/// What the file system says of one entry, asked here with `lstat` and `read_dir`, not by
/// the scanner.
struct OnDisk {
    meta: fs::Metadata,
    /// The names in a directory, sorted byte by byte; `None` when it cannot be listed.
    children: Option<Vec<OsString>>,
}

/// Every entry at and below `root`, by its path.
fn on_disk(root: &Path) -> BTreeMap<PathBuf, OnDisk> {
    let mut found = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(path) = pending.pop() {
        let meta = fs::symlink_metadata(&path).unwrap();
        let children = match fs::read_dir(&path) {
            _ if !meta.is_dir() => Some(Vec::new()),
            Err(_) => None,
            Ok(entries) => {
                let mut names: Vec<OsString> =
                    entries.map(|entry| entry.unwrap().file_name()).collect();
                names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
                pending.extend(names.iter().map(|name| path.join(name)));
                Some(names)
            }
        };
        found.insert(path, OnDisk { meta, children });
    }
    found
}

/// The order of node ids: by depth, then by path, component by component.
fn id_order(path: &Path) -> (usize, &Path) {
    (path.components().count(), path)
}

/// The names of every file with more than one link, in id order, by (device, inode).
fn names_of_linked_files(disk: &BTreeMap<PathBuf, OnDisk>) -> BTreeMap<(u64, u64), Vec<&Path>> {
    let mut linked: BTreeMap<(u64, u64), Vec<&Path>> = BTreeMap::new();
    for (path, entry) in disk {
        if !entry.meta.is_dir() && entry.meta.nlink() > 1 {
            let file = (entry.meta.dev(), entry.meta.ino());
            linked.entry(file).or_default().push(path);
        }
    }
    for names in linked.values_mut() {
        names.sort_by_key(|path| id_order(path));
    }
    linked
}

/// (logical, allocated) the tree should show for `path`: a directory holds its own blocks
/// and what is below it, a file with several names is counted at its first name in id order.
fn sizes_on_disk(disk: &BTreeMap<PathBuf, OnDisk>, path: &Path) -> (u64, u64) {
    let entry = &disk[path];
    let (size, allocated) = (entry.meta.size(), entry.meta.blocks() * 512);
    if entry.meta.is_dir() {
        let below = entry.children.iter().flatten();
        let below = below.map(|name| sizes_on_disk(disk, &path.join(name)));
        return below.fold((0, allocated), |sum, child| {
            (sum.0 + child.0, sum.1 + child.1)
        });
    }
    if entry.meta.nlink() > 1 {
        let names = &names_of_linked_files(disk)[&(entry.meta.dev(), entry.meta.ino())];
        if names[0] != path {
            return (0, 0);
        }
    }
    (size, allocated)
}

/// A scan of a tree with every kind of entry, held against what `lstat` and `read_dir` say
/// of the same tree: every accessor of every node, the children of every directory, the
/// table of hard links, and the same again after a round trip through the scan cache.
#[test]
fn scanner_every_accessor_matches_lstat_and_the_directory_listings() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir_all(root.join("nested/b/c/d")).unwrap();
    write(&root.join("nested/top.bin"), 5000);
    write(&root.join("nested/b/mid.bin"), 70_000);
    write(&root.join("nested/b/c/d/deep.txt"), 1);
    fs::create_dir(root.join("empty")).unwrap();
    File::create(root.join("zero")).unwrap();
    write(&root.join("caf\u{e9} \u{65e5}\u{672c} name.txt"), 300);
    std::os::unix::fs::symlink("nested/top.bin", root.join("link-to-file")).unwrap();
    std::os::unix::fs::symlink("nested", root.join("link-to-dir")).unwrap();
    std::os::unix::fs::symlink("nowhere/at/all", root.join("link-dangling")).unwrap();
    // One file with three names at two depths, and one whose other name is outside the root.
    fs::create_dir(root.join("links")).unwrap();
    write(&root.join("links/one"), 9000);
    fs::hard_link(root.join("links/one"), root.join("links/two")).unwrap();
    fs::hard_link(root.join("links/one"), root.join("nested/b/c/three")).unwrap();
    let outside = tempfile::tempdir().unwrap();
    write(&outside.path().join("elsewhere"), 2000);
    fs::hard_link(outside.path().join("elsewhere"), root.join("half-here")).unwrap();
    // A modification time before 1970, with a fraction of a second.
    let old = SystemTime::UNIX_EPOCH - Duration::new(1_000_000, 250_000_000);
    write(&root.join("old.txt"), 10);
    let old_file = File::options()
        .write(true)
        .open(root.join("old.txt"))
        .unwrap();
    old_file.set_modified(old).unwrap();
    drop(old_file);
    // Something that is neither a file, a directory nor a symlink.
    let fifo = Command::new("mkfifo").arg(root.join("pipe")).status();
    let fifo = fifo.is_ok_and(|status| status.success());
    // A name that is not UTF-8, where the file system takes one (APFS does not).
    let raw_name = File::create(root.join(OsStr::from_bytes(b"raw-\xff\xfe-name"))).is_ok();
    // A directory that cannot be listed.
    let locked = root.join("locked");
    fs::create_dir(&locked).unwrap();
    write(&locked.join("hidden.bin"), 10);
    fs::set_permissions(&locked, Permissions::from_mode(0o000)).unwrap();

    let result = run(root);
    let disk = on_disk(root);
    fs::set_permissions(&locked, Permissions::from_mode(0o755)).unwrap();

    let tree = &result.tree;
    assert_invariants(tree);
    assert_canonical_order(tree);
    assert_eq!(tree.node_count(), disk.len());
    assert_eq!(tree.nodes().len(), disk.len());
    assert_eq!(tree.root_path, root);
    assert_eq!(disk.len(), 21 + usize::from(fifo) + usize::from(raw_name));
    let mut kinds = std::collections::HashSet::new();
    for (index, node) in tree.nodes().enumerate() {
        let id = node.id();
        assert_eq!(id as usize, index);
        assert_eq!(tree.node(id), node);
        assert_eq!(tree.get(id), Some(node));
        let path = tree.path_of(id);
        let entry = disk
            .get(&path)
            .unwrap_or_else(|| panic!("{path:?} is not on disk"));
        assert_eq!(tree.find(&path), Some(id), "{path:?}");
        match node.parent_id() {
            None => {
                assert_eq!(id, tree.root_id);
                assert_eq!(node.name(), root.file_name().unwrap());
            }
            Some(parent) => {
                assert!(parent < id);
                assert_eq!(tree.path_of(parent), path.parent().unwrap());
                assert_eq!(node.name(), path.file_name().unwrap());
                assert!(tree.children(parent).contains(&id));
            }
        }
        let file_type = entry.meta.file_type();
        let kind = if file_type.is_symlink() {
            FileKind::Symlink
        } else if file_type.is_dir() {
            FileKind::Directory
        } else if file_type.is_file() {
            FileKind::File
        } else {
            FileKind::Other
        };
        kinds.insert(kind);
        let identity = FileIdentity {
            device_id: entry.meta.dev(),
            inode: entry.meta.ino(),
        };
        let status = match entry.children {
            Some(_) => ScanStatus::Ok,
            None => ScanStatus::PermissionDenied,
        };
        let (logical, allocated) = sizes_on_disk(&disk, &path);
        assert_eq!(node.kind(), kind, "{path:?}");
        assert_eq!(node.identity(), Some(identity), "{path:?}");
        assert_eq!(node.modified_at(), entry.meta.modified().ok(), "{path:?}");
        assert_eq!(node.scan_status(), status, "{path:?}");
        assert_eq!(node.logical_size(), logical, "{path:?}");
        assert_eq!(node.allocated_size(), allocated, "{path:?}");
        let meta = NodeMeta {
            kind,
            logical_size: logical,
            allocated_size: allocated,
            modified_at: entry.meta.modified().ok(),
            identity: Some(identity),
            scan_status: status,
        };
        assert_eq!(node.meta(), meta, "{path:?}");
        // The children are the directory's listing, in byte order, and nothing else.
        let children = tree.children(id);
        let names: Vec<&OsStr> = children.clone().map(|c| tree.node(c).name()).collect();
        let listed = entry.children.clone().unwrap_or_default();
        assert_eq!(names, listed, "{path:?}");
        assert_eq!(children.len(), listed.len());
        assert_eq!(children.is_empty(), listed.is_empty());
        for child in children {
            assert_eq!(tree.node(child).parent_id(), Some(id));
        }
    }
    assert!(kinds.contains(&FileKind::File) && kinds.contains(&FileKind::Directory));
    assert!(kinds.contains(&FileKind::Symlink));
    assert_eq!(kinds.contains(&FileKind::Other), fifo);
    assert_eq!(
        node(&result, &root.join("old.txt")).modified_at(),
        Some(old)
    );
    assert!(
        tree.children(node(&result, &root.join("empty")).id())
            .is_empty()
    );
    assert!(tree.children(node(&result, &locked).id()).is_empty());
    assert_eq!(tree.find(&locked.join("hidden.bin")), None);
    assert_eq!(tree.find(&root.join("link-to-dir/top.bin")), None);

    // The hard links: each file's link count and its names, the files in id order.
    let mut linked: Vec<(u64, Vec<PathBuf>)> = names_of_linked_files(&disk)
        .values()
        .map(|names| {
            let below = |path: &&Path| path.strip_prefix(root).unwrap().to_path_buf();
            (
                disk[names[0]].meta.nlink(),
                names.iter().map(below).collect(),
            )
        })
        .collect();
    linked.sort_by(|a, b| id_order(&a.1[0]).cmp(&id_order(&b.1[0])));
    assert_eq!(links_by_path(tree), linked);
    let three_names = ["links/one", "links/two", "nested/b/c/three"].map(PathBuf::from);
    assert_eq!(
        linked,
        [
            (2, vec![PathBuf::from("half-here")]),
            (3, three_names.to_vec())
        ]
    );

    assert!(!result.complete);
    assert_eq!(result.errors.len(), 1);
    assert_eq!(result.errors[0].path, locked);

    // The tree holds what its nodes need and nothing else: 56 bytes a node, the names, the
    // root path, one device entry (16 bytes), and 12 bytes a linked file plus 4 a name.
    let below_root = disk.keys().filter(|path| path.as_path() != root);
    let names: usize = below_root.map(|path| path.file_name().unwrap().len()).sum();
    let root_name = root.file_name().unwrap().len();
    assert_eq!(
        tree.heap_bytes(),
        56 * disk.len() + names + root_name + tree.root_path.capacity() + 16 + 2 * 12 + 4 * 4
    );

    // Saved and loaded, it is the same tree, node for node.
    let cache = tempfile::tempdir().unwrap();
    let cached = crate::storage::scan_cache::CachedScan {
        tree: result.tree.clone(),
        errors: result.errors.clone(),
        complete: result.complete,
        scanned_at: SystemTime::UNIX_EPOCH,
    };
    crate::storage::scan_cache::save(cache.path(), &cached).unwrap();
    let loaded = crate::storage::scan_cache::load(cache.path(), root);
    let loaded = loaded.unwrap().expect("the saved scan loads");
    assert_eq!(loaded, cached);
    assert_eq!(
        loaded.tree.heap_bytes() - loaded.tree.root_path.capacity(),
        result.tree.heap_bytes() - result.tree.root_path.capacity()
    );
    for (ours, theirs) in result.tree.nodes().zip(loaded.tree.nodes()) {
        assert_eq!(ours, theirs);
        let id = ours.id();
        assert_eq!(result.tree.children(id), loaded.tree.children(id));
        assert_eq!(result.tree.path_of(id), loaded.tree.path_of(id));
    }
}
