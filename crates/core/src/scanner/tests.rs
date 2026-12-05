use std::collections::BTreeMap;
use std::fs::{self, File, Permissions};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::*;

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

fn node<'a>(result: &'a ScanResult, path: &Path) -> &'a FileNode {
    let id = result
        .tree
        .find(path)
        .unwrap_or_else(|| panic!("missing {path:?}"));
    result.tree.node(id)
}

fn assert_invariants(tree: &FileTree) {
    assert_eq!(tree.nodes.len(), tree.children_index.len());
    for (i, n) in tree.nodes.iter().enumerate() {
        assert_eq!(n.id as usize, i);
        for &child in tree.children(n.id) {
            assert_eq!(tree.node(child).parent_id, Some(n.id));
            assert!(child > n.id, "a child has a larger id than its parent");
        }
    }
    assert_eq!(tree.check_hard_links(), Ok(()));
}

/// The order the scanner promises, which depends on the content of the tree only: the
/// children of a directory are sorted by name and have consecutive ids, and directories are
/// read level by level, so the first children of the nodes ascend with the nodes.
fn assert_canonical_order(tree: &FileTree) {
    let mut next = 1;
    for node in &tree.nodes {
        let children = tree.children(node.id);
        for (position, &child) in children.iter().enumerate() {
            assert_eq!(child, next + position as NodeId, "ids are level by level");
        }
        next += children.len() as NodeId;
        let names: Vec<_> = children.iter().map(|&c| &tree.node(c).name).collect();
        assert!(
            names.windows(2).all(|pair| pair[0] < pair[1]),
            "children of {:?} are sorted by name",
            tree.path_of(node.id)
        );
    }
    assert_eq!(next as usize, tree.nodes.len());
}

/// Kind and sizes of every node by its path below the root: what a scan says about a tree,
/// without the things that differ between two copies of it (ids of inodes, times).
fn sizes_by_path(tree: &FileTree) -> BTreeMap<PathBuf, (FileKind, u64, u64)> {
    let mut sizes = BTreeMap::new();
    for node in &tree.nodes {
        let path = tree.path_of(node.id);
        let below = path.strip_prefix(&tree.root_path).unwrap().to_path_buf();
        // A directory's own blocks depend on how it was filled; leave them out by taking
        // the sum of what is below it.
        let allocated = match node.kind {
            FileKind::Directory => allocated_below(tree, node.id),
            _ => node.allocated_size,
        };
        sizes.insert(below, (node.kind, node.logical_size, allocated));
    }
    sizes
}

fn allocated_below(tree: &FileTree, dir: NodeId) -> u64 {
    tree.children(dir)
        .iter()
        .map(|&child| match tree.node(child).kind {
            FileKind::Directory => allocated_below(tree, child),
            _ => tree.node(child).allocated_size,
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
    assert_eq!(result.tree.nodes.len(), 8);

    assert_eq!(node(&result, &root.join("a/b/c")).logical_size, 300);
    assert_eq!(node(&result, &root.join("a/b")).logical_size, 20_300);
    assert_eq!(node(&result, &root.join("a")).logical_size, 25_300);
    let root_node = result.tree.node(result.tree.root_id);
    assert_eq!(root_node.kind, FileKind::Directory);
    assert_eq!(root_node.logical_size, 26_300);
    assert!(root_node.allocated_size >= 26_300);

    let file = node(&result, &root.join("a/b/two.bin"));
    assert_eq!(file.kind, FileKind::File);
    assert_eq!(file.logical_size, 20_000);
    assert!(file.allocated_size >= 20_000);
    assert!(file.identity.is_some());
    assert!(file.modified_at.is_some());
}

#[test]
fn scanner_empty_dir() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir(tmp.path().join("empty")).unwrap();

    let result = run(tmp.path());
    assert!(result.complete);
    assert_invariants(&result.tree);
    let empty = node(&result, &tmp.path().join("empty"));
    assert_eq!(empty.kind, FileKind::Directory);
    assert_eq!(empty.logical_size, 0);
    assert_eq!(empty.scan_status, ScanStatus::Ok);
    assert!(result.tree.children(empty.id).is_empty());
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
    assert_eq!(link.kind, FileKind::Symlink);
    assert!(result.tree.children(link.id).is_empty());
    assert_eq!(
        link.logical_size,
        fs::symlink_metadata(scanned.join("link")).unwrap().len()
    );
    assert_eq!(result.tree.nodes.len(), 3);
    let root = result.tree.node(result.tree.root_id);
    assert_eq!(root.logical_size, 100 + link.logical_size);
    assert!(root.allocated_size < 1_000_000);
}

#[test]
fn scanner_hard_link_counted_once() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("orig.bin"), 50_000);
    fs::hard_link(root.join("orig.bin"), root.join("alias.bin")).unwrap();

    let result = run(root);
    assert!(result.complete);
    assert_eq!(result.tree.nodes.len(), 3);
    let orig = node(&result, &root.join("orig.bin"));
    let alias = node(&result, &root.join("alias.bin"));
    assert_eq!(orig.identity, alias.identity);
    // Both names are in one directory: the one that sorts first carries the bytes, although
    // the other one was created first.
    assert_eq!((alias.logical_size, orig.logical_size), (50_000, 0));
    assert!(alias.allocated_size >= 50_000);
    assert_eq!(orig.allocated_size, 0);

    let root_node = result.tree.node(result.tree.root_id);
    assert_eq!(root_node.logical_size, 50_000);
    assert_eq!(
        root_node.allocated_size,
        alias.allocated_size + fs::metadata(root).unwrap().blocks() * 512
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
        assert_eq!(first.tree.nodes.len(), other.tree.nodes.len());
        // The root's own name is the tempdir's.
        for (ours, theirs) in first.tree.nodes.iter().zip(&other.tree.nodes).skip(1) {
            assert_eq!(
                (&ours.name, ours.parent_id, ours.kind, ours.logical_size),
                (
                    &theirs.name,
                    theirs.parent_id,
                    theirs.kind,
                    theirs.logical_size
                )
            );
        }
        assert_eq!(first.tree.children_index, other.tree.children_index);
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
    assert_eq!(node(&result, &root.join("zz/last")).logical_size, 8000);
    assert_eq!(node(&result, &root.join("a/deep/er/first")).logical_size, 0);
    assert_eq!(node(&result, &root.join("a")).logical_size, 0);
    assert_eq!(node(&result, &root.join("zz/solo")).logical_size, 500);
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
        .iter()
        .map(|&child| result.tree.node(child).name.to_str().unwrap())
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
    assert_eq!(locked_node.scan_status, ScanStatus::PermissionDenied);
    assert!(result.tree.children(locked_node.id).is_empty());
    assert_eq!(
        node(&result, &root.join("open/visible.bin")).logical_size,
        4321
    );
    assert_eq!(
        node(&result, &root.join("open")).scan_status,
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
    assert_eq!(result.tree.nodes.len(), 1);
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
    let result = scan_with(
        root,
        &ScanOptions::default(),
        &cancel,
        &mut |_| cancel.store(true, Ordering::Relaxed),
        Duration::ZERO,
        |_, device| device,
    );

    assert!(!result.complete);
    assert!(result.errors.is_empty());
    let visited = result.tree.nodes.len() - 1;
    assert!(
        (1..=CANCEL_INTERVAL).contains(&visited),
        "visited {visited} of {FILES}"
    );
    // What was read is a consistent tree: every node hangs off the root and is aggregated.
    assert_invariants(&result.tree);
    let root_node = result.tree.node(result.tree.root_id);
    assert_eq!(result.tree.children(result.tree.root_id).len(), visited);
    assert_eq!(root_node.logical_size, 10 * visited as u64);
    assert_eq!(
        root_node.allocated_size,
        result.tree.nodes[1..]
            .iter()
            .map(|n| n.allocated_size)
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
        scan_with(
            root,
            &ScanOptions { cross_volumes },
            &AtomicBool::new(false),
            &mut |_| {},
            PROGRESS_INTERVAL,
            fake_device,
        )
    };

    let stay = scan_as(false);
    assert!(stay.complete);
    assert_invariants(&stay.tree);
    let mount = node(&stay, &root.join("mount"));
    assert_eq!(mount.kind, FileKind::Directory);
    assert_eq!(mount.logical_size, 0);
    assert!(stay.tree.children(mount.id).is_empty());
    assert!(stay.tree.find(&root.join("mount/inner")).is_none());
    assert_eq!(node(&stay, &root.join("local")).logical_size, 100);
    assert_eq!(stay.tree.node(stay.tree.root_id).logical_size, 100);

    let cross = scan_as(true);
    assert!(cross.complete);
    assert_invariants(&cross.tree);
    assert_eq!(
        node(&cross, &root.join("mount/inner/b.bin")).logical_size,
        200
    );
    assert_eq!(cross.tree.node(cross.tree.root_id).logical_size, 300);
}

#[test]
fn scanner_missing_root_is_error() {
    let tmp = tempfile::tempdir().unwrap();
    let result = run(&tmp.path().join("nope"));
    assert!(!result.complete);
    assert_eq!(result.errors.len(), 1);
    assert_eq!(result.tree.nodes.len(), 1);
    assert_eq!(result.tree.nodes[0].scan_status, ScanStatus::Error);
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
        root_node.allocated_size,
        du_kib * 1024,
        root_node.logical_size
    );
    // du -sk rounds the 512-byte block total up to whole KiB; apply the same rounding.
    assert_eq!(root_node.allocated_size.div_ceil(1024), du_kib);
    assert!(root_node.logical_size > 16 * 1024 * 1024);
    assert!(root_node.allocated_size < 16 * 1024 * 1024);
}
