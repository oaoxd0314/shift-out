use std::time::Instant;

use super::*;

/// What node `id` holds, unless a test says otherwise.
fn meta(id: NodeId, kind: FileKind) -> NodeMeta {
    NodeMeta {
        kind,
        logical_size: 1000 + u64::from(id),
        allocated_size: 4096 * (u64::from(id) + 1),
        modified_at: Some(UNIX_EPOCH + Duration::new(1_700_000_000 + u64::from(id), 123_456_789)),
        identity: Some(FileIdentity {
            device_id: 16_777_234,
            inode: 9_000_000_000 + u64::from(id),
        }),
        scan_status: ScanStatus::Ok,
    }
}

/// The tree of these nodes, pushed in this order under `ROOT`.
fn tree_of(nodes: &[(Option<NodeId>, &[u8], NodeMeta)]) -> FileTree {
    let mut tree = FileTreeBuilder::new(PathBuf::from(ROOT));
    for (parent, name, meta) in nodes {
        tree.push(*parent, OsStr::from_bytes(name), *meta);
    }
    tree.finish()
}

const ROOT: &str = "/scan/root";

/// root(0) ─ sub(1) ─ hard(9)    second name of a.txt, 0 bytes; the file has 3 links
///         │         └ lone(10)  a file with 2 links whose other name is not in the tree
///         ├ deep(2)     an empty directory
///         ├ a.txt(3)
///         ├ <non-UTF-8>(4)
///         ├ denied(5)   PermissionDenied, no identity
///         ├ broken(6)   Error, no mtime
///         ├ link(7)     symlink, mtime before the epoch
///         └ sock(8)     Other, u64::MAX sizes, on another device
fn sample() -> CachedScan {
    let shape: [(Option<NodeId>, &[u8], FileKind); 11] = [
        (None, b"root", FileKind::Directory),
        (Some(0), b"sub", FileKind::Directory),
        (Some(0), b"deep", FileKind::Directory),
        (Some(0), b"a.txt", FileKind::File),
        (Some(0), b"caf\xe9-\xff\xfe", FileKind::File),
        (Some(0), b"denied", FileKind::Directory),
        (Some(0), b"broken", FileKind::Directory),
        (Some(0), b"link", FileKind::Symlink),
        (Some(0), b"sock", FileKind::Other),
        (Some(1), b"hard", FileKind::File),
        (Some(1), b"lone", FileKind::File),
    ];
    let mut nodes: Vec<(Option<NodeId>, &[u8], NodeMeta)> = (0..)
        .zip(shape)
        .map(|(id, (parent, name, kind))| (parent, name, meta(id, kind)))
        .collect();
    nodes[9].2.identity = nodes[3].2.identity;
    nodes[9].2.logical_size = 0;
    nodes[9].2.allocated_size = 0;
    let mut hard_links = HardLinks::default();
    hard_links.push(3, &[3, 9]);
    hard_links.push(2, &[10]);
    nodes[5].2.scan_status = ScanStatus::PermissionDenied;
    nodes[5].2.identity = None;
    nodes[6].2.scan_status = ScanStatus::Error;
    nodes[6].2.modified_at = None;
    nodes[7].2.modified_at = Some(UNIX_EPOCH - Duration::new(86_400, 5));
    nodes[8].2.logical_size = u64::MAX;
    nodes[8].2.allocated_size = u64::MAX;
    nodes[8].2.identity = Some(FileIdentity {
        device_id: u64::MAX,
        inode: 0,
    });
    let mut tree = tree_of(&nodes);
    tree.hard_links = hard_links;
    CachedScan {
        tree,
        errors: vec![
            ScanError {
                path: PathBuf::from("/scan/root/denied"),
                kind: ScanStatus::PermissionDenied,
                message: "Permission denied (os error 13)".into(),
            },
            ScanError {
                path: PathBuf::from(OsString::from_vec(b"/scan/root/bro\xffken".to_vec())),
                kind: ScanStatus::Error,
                message: "讀取失敗".into(),
            },
        ],
        complete: false,
        scanned_at: UNIX_EPOCH + Duration::new(1_780_000_000, 987_654_321),
    }
}

fn saved() -> (tempfile::TempDir, PathBuf, Vec<u8>) {
    let dir = tempfile::tempdir().unwrap();
    save(dir.path(), &sample()).unwrap();
    let path = file_path(dir.path(), Path::new(ROOT));
    let bytes = fs::read(&path).unwrap();
    (dir, path, bytes)
}

fn loaded(dir: &tempfile::TempDir) -> Option<CachedScan> {
    load(dir.path(), Path::new(ROOT)).unwrap()
}

#[test]
fn scan_cache_round_trips_every_field() {
    let (dir, _, _) = saved();
    let scan = sample();
    assert!(scan.tree.node(4).name().to_str().is_none());

    assert_eq!(scan.tree.hard_links.len(), 2);
    assert_eq!(loaded(&dir), Some(scan.clone()));
    let back = loaded(&dir).unwrap().tree.hard_links;
    let files: Vec<(u64, Vec<NodeId>)> = back
        .iter()
        .map(|file| (file.link_count, file.names.to_vec()))
        .collect();
    assert_eq!(files, [(3, vec![3, 9]), (2, vec![10])]);

    // An empty scan of a root that could not be read, complete, no errors.
    let mut minimal = scan;
    minimal.tree = tree_of(&[(None, b"root", meta(0, FileKind::Directory))]);
    minimal.errors.clear();
    minimal.complete = true;
    minimal.scanned_at = UNIX_EPOCH;
    save(dir.path(), &minimal).unwrap();
    assert_eq!(loaded(&dir), Some(minimal));
}

#[test]
fn scan_cache_keeps_one_file_per_root_and_overwrites_it() {
    let (dir, path, _) = saved();
    let mut other = sample();
    other.tree.root_path = PathBuf::from("/scan/other");
    save(dir.path(), &other).unwrap();
    let mut newer = sample();
    newer.scanned_at += Duration::from_secs(60);
    save(dir.path(), &newer).unwrap();

    // Two roots, two files, and no temp file left behind.
    let mut names: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    names.sort();
    let mut expected = vec![path, file_path(dir.path(), Path::new("/scan/other"))];
    expected.sort();
    assert_eq!(names, expected);
    assert_eq!(loaded(&dir), Some(newer));
    assert_eq!(
        load(dir.path(), Path::new("/scan/other")).unwrap(),
        Some(other)
    );
}

#[test]
fn scan_cache_missing_file_or_directory_is_none() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(loaded(&dir), None);
    assert_eq!(
        load(&dir.path().join("absent"), Path::new(ROOT)).unwrap(),
        None
    );
}

#[test]
fn scan_cache_wrong_magic_or_version_is_none() {
    let (dir, path, bytes) = saved();

    let mut wrong_magic = bytes.clone();
    wrong_magic[0] ^= 0xff;
    fs::write(&path, &wrong_magic).unwrap();
    assert_eq!(loaded(&dir), None);

    let mut wrong_version = bytes.clone();
    wrong_version[8..12].copy_from_slice(&(VERSION + 1).to_le_bytes());
    fs::write(&path, &wrong_version).unwrap();
    assert_eq!(loaded(&dir), None);

    fs::write(&path, &bytes).unwrap();
    assert!(loaded(&dir).is_some());
}

#[test]
fn scan_cache_file_of_an_earlier_version_is_none() {
    let (dir, path, bytes) = saved();
    // Version 1 has no trailing checksum.
    let mut old = bytes[..bytes.len() - CHECKSUM_BYTES as usize].to_vec();
    old[8..12].copy_from_slice(&1u32.to_le_bytes());
    fs::write(&path, &old).unwrap();
    assert_eq!(loaded(&dir), None);

    // Version 2 has no hard-link table. A file that says version 2 is not read at all, even
    // when everything else about it, the checksum included, is in order.
    for version in [2u32, VERSION - 1] {
        let mut old = bytes[..bytes.len() - CHECKSUM_BYTES as usize].to_vec();
        old[8..12].copy_from_slice(&version.to_le_bytes());
        let checksum = fnv1a(FNV_OFFSET, &old);
        old.extend_from_slice(&checksum.to_le_bytes());
        fs::write(&path, &old).unwrap();
        assert_eq!(loaded(&dir), None, "version {version}");
    }
    // The same rewrite with the current version loads: only the version made the difference.
    let mut current = bytes[..bytes.len() - CHECKSUM_BYTES as usize].to_vec();
    let checksum = fnv1a(FNV_OFFSET, &current);
    current.extend_from_slice(&checksum.to_le_bytes());
    assert_eq!(current, bytes);
    fs::write(&path, &current).unwrap();
    assert_eq!(loaded(&dir), Some(sample()));
}

/// The bytes of `scan` as `save` writes them, with a valid checksum.
fn encoded(scan: &CachedScan) -> Vec<u8> {
    let mut bytes = Vec::new();
    encode(&mut bytes, scan).unwrap();
    let checksum = fnv1a(FNV_OFFSET, &bytes);
    bytes.extend_from_slice(&checksum.to_le_bytes());
    bytes
}

#[test]
fn scan_cache_hard_link_table_that_does_not_fit_the_nodes_is_none() {
    let (dir, path, bytes) = saved();
    assert_eq!(encoded(&sample()), bytes);

    // Each of these is a well-formed file with a correct checksum; only the table is wrong.
    type Break = (&'static str, fn(&mut FileTree));
    let broken: [Break; 8] = [
        ("a name that is no node", |tree| {
            tree.hard_links = HardLinks::default();
            tree.hard_links.push(3, &[3, 99]);
        }),
        ("names of two different files", |tree| {
            tree.hard_links = HardLinks::default();
            tree.hard_links.push(3, &[3, 10]);
        }),
        ("a directory as a name", |tree| {
            tree.hard_links = HardLinks::default();
            tree.hard_links.push(2, &[2]);
        }),
        ("a second name that has bytes", |tree| {
            tree.set_sizes(9, 0, 4096);
        }),
        ("a link count of 1", |tree| {
            tree.hard_links = HardLinks::default();
            tree.hard_links.push(1, &[10]);
        }),
        ("names out of order", |tree| {
            tree.hard_links = HardLinks::default();
            tree.hard_links.push(3, &[9, 3]);
        }),
        ("files out of order", |tree| {
            tree.hard_links = HardLinks::default();
            tree.hard_links.push(2, &[10]);
            tree.hard_links.push(3, &[3, 9]);
        }),
        ("a node named twice", |tree| {
            tree.hard_links = HardLinks::default();
            tree.hard_links.push(3, &[3, 9]);
            tree.hard_links.push(3, &[9]);
        }),
    ];
    for (what, break_it) in broken {
        let mut scan = sample();
        break_it(&mut scan.tree);
        assert!(scan.tree.check_hard_links().is_err(), "{what}");
        // `save` refuses it, and a file that holds it is not loaded.
        assert!(
            matches!(save(dir.path(), &scan), Err(StorageError::Corrupt(_))),
            "{what}"
        );
        fs::write(&path, encoded(&scan)).unwrap();
        assert_eq!(loaded(&dir), None, "{what}");
    }

    // A table that claims more files or names than the file can hold is not allocated for.
    let mut scan = sample();
    scan.tree.hard_links = HardLinks::default();
    let empty_table = encoded(&scan);
    let at = empty_table.len() - encoded_tail(&scan).len() - 1;
    assert_eq!(empty_table[at], 0, "the table's file count");
    for claim in [u64::from(u32::MAX), u64::MAX] {
        let mut huge = empty_table[..at].to_vec();
        put_uint(&mut huge, claim).unwrap();
        huge.extend_from_slice(&empty_table[at + 1..empty_table.len() - 8]);
        let checksum = fnv1a(FNV_OFFSET, &huge);
        huge.extend_from_slice(&checksum.to_le_bytes());
        fs::write(&path, &huge).unwrap();
        assert_eq!(loaded(&dir), None, "claimed {claim} files");
    }

    fs::write(&path, &bytes).unwrap();
    assert_eq!(loaded(&dir), Some(sample()));
}

/// What `encode` writes after the hard-link table: the errors, the end marker, and here the
/// checksum's 8 bytes.
fn encoded_tail(scan: &CachedScan) -> Vec<u8> {
    let mut tail = Vec::new();
    put_uint(&mut tail, scan.errors.len() as u64).unwrap();
    for error in &scan.errors {
        put_bytes(&mut tail, error.path.as_os_str().as_bytes()).unwrap();
        tail.push(status_code(error.kind));
        put_bytes(&mut tail, error.message.as_bytes()).unwrap();
    }
    tail.extend_from_slice(&END);
    tail.extend_from_slice(&[0u8; 8]);
    tail
}

#[test]
fn scan_cache_any_single_changed_byte_is_none() {
    let (dir, path, bytes) = saved();
    for at in 0..bytes.len() {
        for flip in [0x01u8, 0x80, 0xff] {
            let mut corrupt = bytes.clone();
            corrupt[at] ^= flip;
            fs::write(&path, &corrupt).unwrap();
            assert_eq!(loaded(&dir), None, "byte {at} xor {flip:#04x}");
        }
    }
    fs::write(&path, &bytes).unwrap();
    assert!(loaded(&dir).is_some());
}

#[test]
fn scan_cache_changed_size_with_a_consistent_structure_is_none() {
    let (dir, path, bytes) = saved();
    // Node 3 is ...[name length 5]"a.txt"[flags][logical = 1003 as LEB128: eb 07]...
    let at = bytes
        .windows(6)
        .position(|window| window == b"\x05a.txt")
        .unwrap()
        + 7;
    assert_eq!(bytes[at..at + 2], [0xeb, 0x07]);
    let mut corrupt = bytes.clone();
    corrupt[at] = 0xea;
    fs::write(&path, &corrupt).unwrap();
    assert_eq!(loaded(&dir), None);

    // Without the checksum the same file decodes: only the checksum catches this.
    let decoded = decode(&mut &corrupt[..], corrupt.len() as u64, Path::new(ROOT));
    assert_eq!(decoded.unwrap().0.tree.node(3).logical_size(), 1002);
}

#[test]
fn scan_cache_prune_removes_caches_of_missing_roots_and_stray_temp_files_only() {
    let dir = tempfile::tempdir().unwrap();
    let roots = tempfile::tempdir().unwrap();
    let scan_of = |root: &Path| {
        let mut scan = sample();
        scan.tree.root_path = root.to_path_buf();
        scan
    };
    let present = roots.path().join("present");
    let gone = roots.path().join("gone");
    fs::create_dir(&present).unwrap();
    save(dir.path(), &scan_of(&present)).unwrap();
    save(dir.path(), &scan_of(&gone)).unwrap();
    let kept = file_path(dir.path(), &present);
    let valid = fs::read(&kept).unwrap();

    // A temp file a crashed save left behind: a prefix of a real cache.
    let stray_tmp = dir.path().join("0123456789abcdef.scan.4242.tmp");
    fs::write(&stray_tmp, &valid[..valid.len() / 2]).unwrap();
    // A cache of another format version.
    let old_version = dir.path().join("00000000000000aa.scan");
    let mut old = valid.clone();
    old[8..12].copy_from_slice(&1u32.to_le_bytes());
    fs::write(&old_version, &old).unwrap();

    // Things that are not ours, or that cannot be identified, whatever they are called.
    let foreign_scan = dir.path().join("foreign.scan");
    let foreign_tmp = dir.path().join("foreign.tmp");
    let empty_tmp = dir.path().join("empty.tmp");
    let unrelated = dir.path().join("history.db");
    let magic_without_suffix = dir.path().join("notes.txt");
    let truncated = dir.path().join("00000000000000bb.scan");
    let subdir = dir.path().join("nested.scan");
    fs::write(&foreign_scan, b"not a cache at all").unwrap();
    fs::write(&foreign_tmp, b"someone else's temp file").unwrap();
    fs::write(&empty_tmp, b"").unwrap();
    fs::write(&unrelated, b"SQLite format 3\0").unwrap();
    fs::write(&magic_without_suffix, &valid).unwrap();
    fs::write(&truncated, &valid[..14]).unwrap();
    fs::create_dir(&subdir).unwrap();
    // A symlink named like a cache, pointing at a cache whose root is gone.
    let outside = roots.path().join("outside.scan");
    fs::copy(file_path(dir.path(), &gone), &outside).unwrap();
    let link = dir.path().join("00000000000000cc.scan");
    std::os::unix::fs::symlink(&outside, &link).unwrap();

    assert_eq!(prune(dir.path()).unwrap(), 3);

    assert!(!file_path(dir.path(), &gone).exists());
    assert!(!stray_tmp.exists());
    assert!(!old_version.exists());
    assert_eq!(load(dir.path(), &present).unwrap(), Some(scan_of(&present)));
    for left in [
        &foreign_scan,
        &foreign_tmp,
        &empty_tmp,
        &unrelated,
        &magic_without_suffix,
        &truncated,
        &subdir,
        &outside,
    ] {
        assert!(left.exists(), "{left:?} must be left alone");
    }
    assert!(link.symlink_metadata().is_ok());
    assert_eq!(prune(dir.path()).unwrap(), 0);
    assert_eq!(prune(&dir.path().join("absent")).unwrap(), 0);
}

#[test]
fn scan_cache_truncated_at_any_length_is_none() {
    let (dir, path, bytes) = saved();
    for len in 0..bytes.len() {
        fs::write(&path, &bytes[..len]).unwrap();
        assert_eq!(loaded(&dir), None, "truncated to {len} bytes");
    }
    let mut trailing = bytes.clone();
    trailing.push(0);
    fs::write(&path, &trailing).unwrap();
    assert_eq!(loaded(&dir), None);
}

#[test]
fn scan_cache_corrupted_parent_id_is_none() {
    let (dir, path, bytes) = saved();
    // Node 1 is encoded as [parent + 1 = 1][name length 3]"sub"...
    let at = bytes
        .windows(5)
        .position(|window| window == b"\x01\x03sub")
        .unwrap();
    // 200 is far past the node count; 2 would make node 1 its own parent; 0 a second root.
    for parent in [200u8, 2, 0] {
        let mut corrupt = bytes.clone();
        corrupt[at] = parent;
        fs::write(&path, &corrupt).unwrap();
        assert_eq!(loaded(&dir), None, "parent byte {parent}");
    }
}

#[test]
fn scan_cache_children_that_are_not_consecutive_are_none() {
    let (dir, path, bytes) = saved();
    // Node 10 is encoded as [parent + 1 = 2][name length 4]"lone"...: a child of node 1, right
    // after node 9, the other child of node 1.
    let at = bytes
        .windows(6)
        .position(|window| window == b"\x02\x04lone")
        .unwrap();
    let with_parent = |parent: u8| {
        let mut changed = bytes[..bytes.len() - CHECKSUM_BYTES as usize].to_vec();
        changed[at] = parent + 1;
        let checksum = fnv1a(FNV_OFFSET, &changed);
        changed.extend_from_slice(&checksum.to_le_bytes());
        changed
    };
    // As a child of node 0 it comes after node 9, which is not a child of node 0, while the
    // other children of node 0 are the nodes 1 to 8: a well-formed file with a correct
    // checksum, and a parent that exists and comes first, but not a tree.
    let apart = with_parent(0);
    fs::write(&path, &apart).unwrap();
    assert_eq!(loaded(&dir), None);
    let why = decode(&mut &apart[..], apart.len() as u64, Path::new(ROOT)).unwrap_err();
    assert_eq!(
        why.to_string(),
        "the children of a node are not consecutive"
    );

    // As the first child of node 9 it is in its place: the same rewrite loads.
    fs::write(&path, with_parent(9)).unwrap();
    let moved = loaded(&dir).unwrap().tree;
    assert_eq!(moved.children(9), 10..11);
    assert_eq!(moved.children(1), 9..10);
    assert_eq!(moved.children(0), 1..9);
}

#[test]
fn scan_cache_never_panics_or_over_allocates_on_garbage() {
    let (dir, path, bytes) = saved();
    // Every single-byte corruption either fails cleanly or decodes to some consistent tree.
    for at in 0..bytes.len() {
        for flip in [0x01u8, 0x80, 0xff] {
            let mut corrupt = bytes.clone();
            corrupt[at] ^= flip;
            fs::write(&path, &corrupt).unwrap();
            if let Some(scan) = loaded(&dir) {
                assert_eq!(check_tree(&scan.tree), Ok(()));
                assert_eq!(scan.tree.root_path, Path::new(ROOT));
            }
        }
    }

    // A header that claims four billion nodes in a file of a few bytes.
    let mut huge = Vec::new();
    huge.extend_from_slice(&MAGIC);
    huge.extend_from_slice(&VERSION.to_le_bytes());
    huge.extend_from_slice(&[1, 0, 0, 0]);
    put_bytes(&mut huge, ROOT.as_bytes()).unwrap();
    put_uint(&mut huge, u64::from(u32::MAX)).unwrap();
    fs::write(&path, &huge).unwrap();
    assert_eq!(loaded(&dir), None);

    // A name that claims to be longer than any name can be.
    let mut long_name = huge.clone();
    long_name.truncate(huge.len() - 5);
    put_uint(&mut long_name, 1).unwrap();
    put_uint(&mut long_name, 0).unwrap();
    put_uint(&mut long_name, u64::MAX).unwrap();
    fs::write(&path, &long_name).unwrap();
    assert_eq!(loaded(&dir), None);
}

#[test]
fn scan_cache_of_another_root_is_none() {
    let (dir, path, _) = saved();
    // The right file name with the content of a different root.
    let elsewhere = Path::new("/scan/elsewhere");
    fs::rename(&path, file_path(dir.path(), elsewhere)).unwrap();
    assert_eq!(load(dir.path(), elsewhere).unwrap(), None);
}

#[test]
fn scan_cache_file_is_private_even_when_replacing_a_readable_one() {
    let (dir, path, _) = saved();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    fs::set_permissions(&path, Permissions::from_mode(0o644)).unwrap();
    save(dir.path(), &sample()).unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn scan_cache_remove_deletes_the_file_and_is_a_no_op_when_absent() {
    let (dir, path, _) = saved();
    remove(dir.path(), Path::new(ROOT)).unwrap();
    assert!(!path.exists());
    assert_eq!(loaded(&dir), None);

    remove(dir.path(), Path::new(ROOT)).unwrap();
    remove(&dir.path().join("absent"), Path::new(ROOT)).unwrap();
}

#[test]
fn scan_cache_refuses_to_save_a_tree_it_could_not_read_back() {
    let dir = tempfile::tempdir().unwrap();
    // A tree whose nodes do not hang together cannot be made (`FileTreeBuilder`), so what is
    // left to refuse is what a tree's public fields can be set to.
    let broken: [fn(&mut FileTree); 2] = [
        |tree| tree.root_id = 1,
        |tree| tree.hard_links.push(2, &[2]),
    ];
    for break_it in broken {
        let mut scan = sample();
        break_it(&mut scan.tree);
        assert!(matches!(
            save(dir.path(), &scan),
            Err(StorageError::Corrupt(_))
        ));
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

/// Run once for the numbers:
/// `cargo test -p shift-out-core --release -- --ignored --nocapture scan_cache_million`
#[test]
#[ignore = "slow; prints save/load timings for 1,000,000 nodes"]
fn scan_cache_million_nodes_save_and_load() {
    const DIRS: u32 = 1000;
    const FILES_PER_DIR: u32 = 999;
    const NODES: usize = 1 + (DIRS + DIRS * FILES_PER_DIR) as usize;
    let mut tree = FileTreeBuilder::with_capacity(PathBuf::from(ROOT), NODES, 0);
    tree.push(None, OsStr::new("root"), meta(0, FileKind::Directory));
    for dir in 0..DIRS {
        let name = format!("com.example.cache-{dir:04}");
        tree.push(Some(0), name.as_ref(), meta(1 + dir, FileKind::Directory));
    }
    // The files of one directory follow one another, as the children of a node do.
    for dir_id in 1..=DIRS {
        for file in 0..FILES_PER_DIR {
            let id = tree.len() as NodeId;
            let name = format!(
                "{:016x}-{file:03}.blob",
                u64::from(id) * 0x9e37_79b9_7f4a_7c15
            );
            tree.push(Some(dir_id), name.as_ref(), meta(id, FileKind::File));
        }
    }
    assert_eq!(tree.len(), 1_000_001);
    let scan = CachedScan {
        tree: tree.finish(),
        errors: Vec::new(),
        complete: true,
        scanned_at: SystemTime::now(),
    };
    let dir = tempfile::tempdir().unwrap();

    let start = Instant::now();
    save(dir.path(), &scan).unwrap();
    let save_time = start.elapsed();
    let size = fs::metadata(file_path(dir.path(), Path::new(ROOT)))
        .unwrap()
        .len();
    let start = Instant::now();
    let back = loaded(&dir).unwrap();
    let load_time = start.elapsed();

    eprintln!(
        "scan cache, {} nodes: save {save_time:?}, load {load_time:?}, file {size} bytes ({:.1} \
         bytes/node); the loaded tree holds {} bytes of memory",
        scan.tree.node_count(),
        size as f64 / scan.tree.node_count() as f64,
        back.tree.heap_bytes()
    );
    assert!(back == scan);
}
