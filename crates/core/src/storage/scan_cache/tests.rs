use std::time::Instant;

use super::*;

fn node(id: NodeId, parent_id: Option<NodeId>, name: &[u8], kind: FileKind) -> FileNode {
    FileNode {
        id,
        parent_id,
        name: OsString::from_vec(name.to_vec()),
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

const ROOT: &str = "/scan/root";

/// root(0) ─ sub(1) ─ deep(2) ─ a.txt(3)
///         │         └ <non-UTF-8>(4)
///         ├ denied(5)   PermissionDenied, no identity
///         ├ broken(6)   Error, no mtime
///         ├ link(7)     symlink, mtime before the epoch
///         └ sock(8)     Other, u64::MAX sizes
fn sample() -> CachedScan {
    let mut nodes = vec![
        node(0, None, b"root", FileKind::Directory),
        node(1, Some(0), b"sub", FileKind::Directory),
        node(2, Some(1), b"deep", FileKind::Directory),
        node(3, Some(2), b"a.txt", FileKind::File),
        node(4, Some(1), b"caf\xe9-\xff\xfe", FileKind::File),
        node(5, Some(0), b"denied", FileKind::Directory),
        node(6, Some(0), b"broken", FileKind::Directory),
        node(7, Some(0), b"link", FileKind::Symlink),
        node(8, Some(0), b"sock", FileKind::Other),
    ];
    nodes[5].scan_status = ScanStatus::PermissionDenied;
    nodes[5].identity = None;
    nodes[6].scan_status = ScanStatus::Error;
    nodes[6].modified_at = None;
    nodes[7].modified_at = Some(UNIX_EPOCH - Duration::new(86_400, 5));
    nodes[8].logical_size = u64::MAX;
    nodes[8].allocated_size = u64::MAX;
    nodes[8].identity = Some(FileIdentity {
        device_id: u64::MAX,
        inode: 0,
    });
    CachedScan {
        tree: FileTree {
            nodes,
            root_id: 0,
            root_path: PathBuf::from(ROOT),
            children_index: vec![
                vec![1, 5, 6, 7, 8],
                vec![2, 4],
                vec![3],
                vec![],
                vec![],
                vec![],
                vec![],
                vec![],
                vec![],
            ],
        },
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
    assert!(scan.tree.nodes[4].name.to_str().is_none());

    assert_eq!(loaded(&dir), Some(scan.clone()));

    // An empty scan of a root that could not be read, complete, no errors.
    let mut minimal = scan;
    minimal.tree.nodes.truncate(1);
    minimal.tree.children_index = vec![vec![]];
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
fn scan_cache_file_of_the_previous_version_is_none() {
    let (dir, path, bytes) = saved();
    // Version 1 was the same layout without the trailing checksum.
    let mut old = bytes[..bytes.len() - CHECKSUM_BYTES as usize].to_vec();
    old[8..12].copy_from_slice(&1u32.to_le_bytes());
    fs::write(&path, &old).unwrap();
    assert_eq!(loaded(&dir), None);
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
    assert_eq!(decoded.unwrap().0.tree.nodes[3].logical_size, 1002);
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
    let broken: [fn(&mut FileTree); 4] = [
        |tree| tree.nodes[3].id = 7,
        |tree| tree.nodes[1].parent_id = Some(2),
        |tree| tree.children_index[0] = vec![5, 1, 6, 7, 8],
        |tree| tree.root_id = 1,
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
    let mut nodes = vec![node(0, None, b"root", FileKind::Directory)];
    let mut children_index = vec![Vec::new()];
    for dir in 0..DIRS {
        let dir_id = nodes.len() as NodeId;
        let name = format!("com.example.cache-{dir:04}");
        nodes.push(node(dir_id, Some(0), name.as_bytes(), FileKind::Directory));
        children_index.push(Vec::new());
        children_index[0].push(dir_id);
        for file in 0..FILES_PER_DIR {
            let id = nodes.len() as NodeId;
            let name = format!(
                "{:016x}-{file:03}.blob",
                u64::from(id) * 0x9e37_79b9_7f4a_7c15
            );
            nodes.push(node(id, Some(dir_id), name.as_bytes(), FileKind::File));
            children_index.push(Vec::new());
            children_index[dir_id as usize].push(id);
        }
    }
    assert_eq!(nodes.len(), 1_000_001);
    let scan = CachedScan {
        tree: FileTree {
            nodes,
            root_id: 0,
            root_path: PathBuf::from(ROOT),
            children_index,
        },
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
        "scan cache, {} nodes: save {save_time:?}, load {load_time:?}, file {size} bytes ({:.1} bytes/node)",
        scan.tree.nodes.len(),
        size as f64 / scan.tree.nodes.len() as f64
    );
    assert!(back == scan);
}
