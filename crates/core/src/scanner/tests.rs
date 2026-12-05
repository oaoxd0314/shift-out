use std::fs::{self, File, Metadata, Permissions};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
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
        }
    }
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
    let mut logical = [orig.logical_size, alias.logical_size];
    logical.sort();
    assert_eq!(logical, [0, 50_000]);
    assert_eq!(orig.allocated_size.min(alias.allocated_size), 0);

    let root_node = result.tree.node(result.tree.root_id);
    assert_eq!(root_node.logical_size, 50_000);
    assert_eq!(
        root_node.allocated_size,
        orig.allocated_size.max(alias.allocated_size)
    );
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
        |_, meta| meta.dev(),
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
    fn fake_device(path: &Path, meta: &Metadata) -> u64 {
        if path.ends_with("mount") {
            meta.dev() + 1
        } else {
            meta.dev()
        }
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

#[test]
#[ignore = "manual: scans the real ~/Library/Caches"]
fn scanner_manual_library_caches() {
    let root = Path::new(&std::env::var("HOME").unwrap()).join("Library/Caches");
    let mut progress_calls = 0u64;
    let started = Instant::now();
    let result = scan(
        &root,
        &ScanOptions::default(),
        &AtomicBool::new(false),
        &mut |_| progress_calls += 1,
    );
    let elapsed = started.elapsed();
    let root_node = result.tree.node(result.tree.root_id);
    println!(
        "entries={} elapsed={:?} errors={} complete={} allocated={} logical={} progress_calls={}",
        result.tree.nodes.len(),
        elapsed,
        result.errors.len(),
        result.complete,
        root_node.allocated_size,
        root_node.logical_size,
        progress_calls
    );
    assert_invariants(&result.tree);
}

/// Run once for the numbers:
/// `cargo test -p shift-out-core --release -- --ignored --nocapture scanner_manual_timing`
#[test]
#[ignore = "slow; prints scan timings for 200,201 entries"]
fn scanner_manual_timing() {
    let tmp = tempfile::tempdir().unwrap();
    for dir in 0..200 {
        let dir_path = tmp.path().join(format!("dir-{dir:03}"));
        fs::create_dir(&dir_path).unwrap();
        for file in 0..1000 {
            File::create(dir_path.join(format!("file-{file:04}"))).unwrap();
        }
    }
    let mut times = Vec::new();
    for _ in 0..7 {
        let started = Instant::now();
        let result = run(tmp.path());
        times.push(started.elapsed());
        assert!(result.complete);
        assert_eq!(result.tree.nodes.len(), 200_201);
    }
    times.sort();
    eprintln!(
        "scan of 200,201 entries, 7 runs: min {:?}, median {:?}, max {:?}",
        times[0], times[3], times[6]
    );
}
