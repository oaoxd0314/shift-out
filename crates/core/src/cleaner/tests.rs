use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use tempfile::TempDir;

use super::*;
use crate::model::{
    FileIdentity, FileNode, JunkCategory, ManagedAction, Regenerability, ScanStatus,
};
use crate::platform::DiskUsage;

/// A home directory that does not exist, for tests where the home denylist is irrelevant.
const NO_HOME: &str = "/nonexistent/home";

/// "Trashes" by renaming into its own tempdir; never touches the real Trash.
struct TestPlatform {
    trash: TempDir,
    /// Every platform call, of any method.
    calls: RefCell<Vec<PathBuf>>,
    fail_on: Option<PathBuf>,
}

impl TestPlatform {
    fn new() -> Self {
        TestPlatform {
            trash: tempfile::tempdir().unwrap(),
            calls: RefCell::new(Vec::new()),
            fail_on: None,
        }
    }

    fn trashed(&self, name: &str) -> bool {
        self.trash.path().join(name).symlink_metadata().is_ok()
    }
}

impl Platform for TestPlatform {
    fn disk_usage(&self, _path: &Path) -> Result<DiskUsage, PlatformError> {
        unimplemented!()
    }

    fn file_identity(&self, path: &Path) -> Result<FileIdentity, PlatformError> {
        self.calls.borrow_mut().push(path.to_path_buf());
        lstat_identity(path).map_err(|source| PlatformError::Io {
            path: path.to_path_buf(),
            source,
        })
    }

    fn move_to_trash(&self, path: &Path) -> Result<(), PlatformError> {
        self.calls.borrow_mut().push(path.to_path_buf());
        if self.fail_on.as_deref() == Some(path) {
            return Err(PlatformError::Other("simulated trash failure".into()));
        }
        fs::rename(path, self.trash.path().join(path.file_name().unwrap())).map_err(|source| {
            PlatformError::Io {
                path: path.to_path_buf(),
                source,
            }
        })
    }

    fn reveal_in_file_manager(&self, _path: &Path) -> Result<(), PlatformError> {
        unimplemented!()
    }
}

fn lstat_identity(path: &Path) -> std::io::Result<FileIdentity> {
    let metadata = fs::symlink_metadata(path)?;
    Ok(FileIdentity {
        device_id: metadata.dev(),
        inode: metadata.ino(),
    })
}

fn lstat_kind(path: &Path) -> FileKind {
    let file_type = fs::symlink_metadata(path).unwrap().file_type();
    if file_type.is_symlink() {
        FileKind::Symlink
    } else if file_type.is_dir() {
        FileKind::Directory
    } else {
        FileKind::File
    }
}

/// A plan item describing what is on disk at `path` right now.
fn item_for(path: &Path) -> CleanupItem {
    CleanupItem {
        path: path.to_path_buf(),
        identity: Some(lstat_identity(path).unwrap()),
        kind: lstat_kind(path),
        strategy: CleanupStrategy::MoveToTrash,
        risk: RiskLevel::Low,
        bytes: 1,
    }
}

fn plan_of(items: Vec<CleanupItem>) -> CleanupPlan {
    CleanupPlan {
        id: 1,
        estimated_bytes: None,
        items,
        created_at: SystemTime::now(),
    }
}

fn outcomes(report: &CleanupReport) -> Vec<&ItemOutcome> {
    report.results.iter().map(|(_, outcome)| outcome).collect()
}

fn skip_reason(report: &CleanupReport) -> &str {
    match &report.results[0].1 {
        ItemOutcome::Skipped(reason) => reason,
        other => panic!("expected Skipped, got {other:?}"),
    }
}

fn node(id: u32, parent_id: Option<u32>, path: &Path, allocated_size: u64) -> FileNode {
    FileNode {
        id,
        parent_id,
        name: path.file_name().unwrap().to_os_string(),
        kind: lstat_kind(path),
        logical_size: allocated_size,
        allocated_size,
        modified_at: None,
        identity: Some(lstat_identity(path).unwrap()),
        scan_status: ScanStatus::Ok,
    }
}

fn candidate(node_id: u32, path: &Path, estimated: Option<u64>) -> JunkCandidate {
    JunkCandidate {
        node_id,
        path: path.to_path_buf(),
        rule_id: "test-rule".into(),
        rule_name: "Test rule".into(),
        category: JunkCategory::Cache,
        risk: RiskLevel::Low,
        reasons: vec![],
        side_effect: String::new(),
        regenerability: Regenerability::Regenerable,
        estimated_reclaimable_bytes: estimated,
        cleanup_strategy: CleanupStrategy::MoveToTrash,
    }
}

/// root/cache/ (dir, node 1) containing root/cache/blob (file, node 2).
fn tree_with_cache_dir(root: &Path) -> (FileTree, PathBuf, PathBuf) {
    let dir = root.join("cache");
    let file = dir.join("blob");
    fs::create_dir(&dir).unwrap();
    fs::write(&file, b"junk").unwrap();
    let tree = FileTree {
        nodes: vec![
            node(0, None, root, 4096),
            node(1, Some(0), &dir, 4096),
            node(2, Some(1), &file, 1024),
        ],
        root_id: 0,
        root_path: root.to_path_buf(),
        children_index: vec![vec![1], vec![2], vec![]],
    };
    (tree, dir, file)
}

#[test]
fn cleaner_happy_path_trashes_the_file() {
    let root = tempfile::tempdir().unwrap();
    let (tree, _dir, file) = tree_with_cache_dir(root.path());
    let platform = TestPlatform::new();

    let plan = plan(&tree, &[candidate(2, &file, None)]);
    assert_eq!(plan.items.len(), 1);
    assert_eq!(plan.items[0].path, file);
    assert_eq!(plan.items[0].identity, Some(lstat_identity(&file).unwrap()));
    assert_eq!(plan.items[0].kind, FileKind::File);
    assert_eq!(plan.items[0].bytes, 1024);
    assert_eq!(plan.estimated_bytes, Some(1024));

    let report = execute(&plan, &platform, root.path(), Path::new(NO_HOME), false);

    assert_eq!(report.plan_id, plan.id);
    assert!(!report.dry_run);
    assert_eq!(outcomes(&report), [&ItemOutcome::Trashed]);
    assert!(!file.exists());
    assert!(platform.trashed("blob"));
}

#[test]
fn cleaner_dry_run_changes_nothing_and_yields_would_trash() {
    let root = tempfile::tempdir().unwrap();
    let (tree, _dir, file) = tree_with_cache_dir(root.path());
    let platform = TestPlatform::new();

    let plan = plan(&tree, &[candidate(2, &file, None)]);
    let report = execute(&plan, &platform, root.path(), Path::new(NO_HOME), true);

    assert!(report.dry_run);
    assert_eq!(outcomes(&report), [&ItemOutcome::WouldTrash]);
    assert_eq!(fs::read(&file).unwrap(), b"junk");
    assert!(!platform.trashed("blob"));
}

#[test]
fn cleaner_file_deleted_after_planning_is_skipped() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("gone");
    fs::write(&file, b"junk").unwrap();
    let plan = plan_of(vec![item_for(&file)]);
    fs::remove_file(&file).unwrap();
    let platform = TestPlatform::new();

    let report = execute(&plan, &platform, root.path(), Path::new(NO_HOME), false);

    assert_eq!(skip_reason(&report), "no longer exists");
}

#[test]
fn cleaner_file_replaced_at_same_path_is_skipped_and_new_file_survives() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("data");
    fs::write(&file, b"junk").unwrap();
    let plan = plan_of(vec![item_for(&file)]);
    // Create the replacement while the original still exists, so it cannot reuse the inode.
    let replacement = root.path().join("replacement");
    fs::write(&replacement, b"precious").unwrap();
    fs::rename(&replacement, &file).unwrap();
    let platform = TestPlatform::new();

    let report = execute(&plan, &platform, root.path(), Path::new(NO_HOME), false);

    assert!(skip_reason(&report).contains("identity changed"));
    assert_eq!(fs::read(&file).unwrap(), b"precious");
    assert!(!platform.trashed("data"));
}

#[test]
fn cleaner_directory_replaced_by_symlink_to_outside_is_skipped_and_target_survives() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let dir = root.path().join("cache");
    fs::create_dir(&dir).unwrap();
    fs::write(outside.path().join("precious"), b"keep").unwrap();
    let plan = plan_of(vec![item_for(&dir)]);
    // Keep the original directory alive elsewhere so its inode is not reused by the symlink.
    fs::rename(&dir, root.path().join("moved-away")).unwrap();
    symlink(outside.path(), &dir).unwrap();
    let platform = TestPlatform::new();

    let report = execute(&plan, &platform, root.path(), Path::new(NO_HOME), false);

    assert!(skip_reason(&report).contains("identity changed"));
    assert!(dir.symlink_metadata().unwrap().file_type().is_symlink());
    assert_eq!(fs::read(outside.path().join("precious")).unwrap(), b"keep");
    assert!(!platform.trashed("cache"));
}

#[test]
fn cleaner_kind_changed_with_matching_identity_is_skipped() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let link = root.path().join("cache");
    symlink(outside.path(), &link).unwrap();
    // Stale plan: says "directory", but the same identity is a symlink on disk.
    let mut item = item_for(&link);
    item.kind = FileKind::Directory;
    let platform = TestPlatform::new();

    let report = execute(
        &plan_of(vec![item]),
        &platform,
        root.path(),
        Path::new(NO_HOME),
        false,
    );

    assert!(skip_reason(&report).contains("file type changed"));
    assert!(link.symlink_metadata().is_ok());
    assert!(outside.path().exists());
}

#[test]
fn cleaner_parent_replaced_by_symlink_leading_outside_is_skipped() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("victim"), b"keep").unwrap();
    // root/sub is now a symlink to the outside directory, so root/sub/victim resolves outside.
    let parent = root.path().join("sub");
    symlink(outside.path(), &parent).unwrap();
    let path = parent.join("victim");
    // Identity and kind match what is on disk: only the containment check can reject this.
    let plan = plan_of(vec![item_for(&path)]);
    let platform = TestPlatform::new();

    let report = execute(&plan, &platform, root.path(), Path::new(NO_HOME), false);

    assert_eq!(skip_reason(&report), "path is outside the cleanup root");
    assert_eq!(fs::read(outside.path().join("victim")).unwrap(), b"keep");
    assert!(platform.calls.borrow().is_empty());
}

#[test]
fn cleaner_path_with_parent_dir_component_is_skipped() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("sub")).unwrap();
    let file = root.path().join("file");
    fs::write(&file, b"junk").unwrap();
    let mut item = item_for(&file);
    item.path = root.path().join("sub").join("..").join("file");
    let platform = TestPlatform::new();

    let report = execute(
        &plan_of(vec![item]),
        &platform,
        root.path(),
        Path::new(NO_HOME),
        false,
    );

    assert_eq!(skip_reason(&report), "path contains '..'");
    assert!(file.exists());
    assert!(platform.calls.borrow().is_empty());
}

#[test]
fn cleaner_relative_path_is_skipped() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("file");
    fs::write(&file, b"junk").unwrap();
    let mut item = item_for(&file);
    item.path = PathBuf::from("file");
    let platform = TestPlatform::new();

    let report = execute(
        &plan_of(vec![item]),
        &platform,
        root.path(),
        Path::new(NO_HOME),
        false,
    );

    assert_eq!(skip_reason(&report), "path is not absolute");
    assert!(platform.calls.borrow().is_empty());
}

#[test]
fn cleaner_item_outside_allowed_root_is_skipped() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let file = outside.path().join("elsewhere");
    fs::write(&file, b"keep").unwrap();
    let platform = TestPlatform::new();

    let report = execute(
        &plan_of(vec![item_for(&file)]),
        &platform,
        root.path(),
        Path::new(NO_HOME),
        false,
    );

    assert_eq!(skip_reason(&report), "path is outside the cleanup root");
    assert!(file.exists());
    assert!(platform.calls.borrow().is_empty());
}

#[test]
fn cleaner_allowed_root_itself_and_its_ancestors_are_skipped() {
    let outer = tempfile::tempdir().unwrap();
    let root = outer.path().join("root");
    fs::create_dir(&root).unwrap();
    let platform = TestPlatform::new();
    let plan = plan_of(vec![item_for(&root), item_for(outer.path())]);

    let report = execute(&plan, &platform, &root, Path::new(NO_HOME), false);

    for (_, outcome) in &report.results {
        assert_eq!(
            outcome,
            &ItemOutcome::Skipped("path is the cleanup root or one of its ancestors".into())
        );
    }
    assert!(root.exists());
    assert!(platform.calls.borrow().is_empty());
}

#[test]
fn cleaner_protected_item_is_skipped() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("keychain");
    fs::write(&file, b"keep").unwrap();
    let mut item = item_for(&file);
    item.risk = RiskLevel::Protected;
    let platform = TestPlatform::new();

    let report = execute(
        &plan_of(vec![item]),
        &platform,
        root.path(),
        Path::new(NO_HOME),
        false,
    );

    assert_eq!(skip_reason(&report), "protected item");
    assert!(file.exists());
    assert!(platform.calls.borrow().is_empty());
}

#[test]
fn cleaner_denylisted_path_is_skipped_without_calling_the_platform() {
    let item = CleanupItem {
        path: PathBuf::from("/usr"),
        identity: Some(FileIdentity {
            device_id: 1,
            inode: 1,
        }),
        kind: FileKind::Directory,
        strategy: CleanupStrategy::MoveToTrash,
        risk: RiskLevel::Low,
        bytes: 1,
    };
    let platform = TestPlatform::new();

    // Dry run on purpose: even a regression here must not be able to touch /usr.
    let report = execute(
        &plan_of(vec![item]),
        &platform,
        Path::new("/"),
        Path::new(NO_HOME),
        true,
    );

    assert_eq!(
        skip_reason(&report),
        "path is a protected system or home location"
    );
    assert!(platform.calls.borrow().is_empty());
}

#[test]
fn cleaner_paths_under_system_locations_are_skipped_without_calling_the_platform() {
    let items: Vec<CleanupItem> = [
        "/usr/local/x",
        "/System/Library/x",
        "/Applications/Foo.app",
        "/bin/sh",
        "/sbin/x",
    ]
    .iter()
    .map(|path| CleanupItem {
        path: PathBuf::from(path),
        identity: Some(FileIdentity {
            device_id: 1,
            inode: 1,
        }),
        kind: FileKind::Directory,
        strategy: CleanupStrategy::MoveToTrash,
        risk: RiskLevel::Low,
        bytes: 1,
    })
    .collect();
    let platform = TestPlatform::new();

    // Dry run on purpose: even a regression here must not be able to touch these.
    let report = execute(
        &plan_of(items),
        &platform,
        Path::new("/"),
        Path::new(NO_HOME),
        true,
    );

    assert_eq!(report.results.len(), 5);
    for (item, outcome) in &report.results {
        assert_eq!(
            outcome,
            &ItemOutcome::Skipped("path is a protected system or home location".into()),
            "{:?}",
            item.path
        );
    }
    assert!(platform.calls.borrow().is_empty());
}

#[test]
fn cleaner_denylist_rules_exact_and_prefix() {
    let homes = [PathBuf::from("/Users/someone")];
    let root = Path::new("/nowhere");
    let denied = |path: &str| check_path(Path::new(path), root, &homes).is_err();

    for path in [
        "/",
        "/Users",
        "/System",
        "/System/Library/x",
        "/usr",
        "/usr/local/x",
        "/bin",
        "/bin/sh",
        "/sbin",
        "/sbin/x",
        "/Applications",
        "/Applications/Foo.app",
        "/Users/someone",
        "/Users/someone/Library",
        "/Users/someone/Documents",
        "/Users/someone/Documents/a/b",
        "/Users/someone/Desktop/a",
        "/Users/someone/Downloads/a",
        "/Users/someone/Pictures/a",
        "/Users/someone/Movies/a",
        "/Users/someone/Music/a",
    ] {
        assert!(denied(path), "{path} must be denied");
    }
    for path in [
        "/Users/someone/Library/Caches",
        "/Users/someone/Library/Caches/x",
        "/Users/someone/.cache/x",
        "/Users/someone/DocumentsOld/x",
        "/Library/Caches/x",
        "/private/var/folders/x",
        "/usrlocal/x",
        // Someone else's home: the denylist follows the `home` argument only.
        "/Users/other/Documents/a",
    ] {
        assert!(!denied(path), "{path} must be allowed");
    }
}

/// tmp/home with Documents/a/b and Library/Caches/x inside.
fn fake_home(tmp: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let home = tmp.join("home");
    let document = home.join("Documents").join("a").join("b");
    let cache = home.join("Library").join("Caches").join("x");
    fs::create_dir_all(document.parent().unwrap()).unwrap();
    fs::create_dir_all(cache.parent().unwrap()).unwrap();
    fs::write(&document, b"precious").unwrap();
    fs::write(&cache, b"junk").unwrap();
    (home, document, cache)
}

#[test]
fn cleaner_denylist_follows_home_argument_not_the_environment() {
    let tmp = tempfile::tempdir().unwrap();
    let (home, document, _cache) = fake_home(tmp.path());
    // The process's $HOME is something else entirely (or unset).
    assert_ne!(
        std::env::var_os("HOME"),
        Some(home.clone().into_os_string())
    );
    let plan = plan_of(vec![item_for(&document), item_for(&home.join("Library"))]);

    // With `home` passed, home/Documents/a/b and home/Library are refused.
    let platform = TestPlatform::new();
    let report = execute(&plan, &platform, &home, &home, false);
    for (item, outcome) in &report.results {
        assert_eq!(
            outcome,
            &ItemOutcome::Skipped("path is a protected system or home location".into()),
            "{:?}",
            item.path
        );
    }
    assert!(platform.calls.borrow().is_empty());
    assert_eq!(fs::read(&document).unwrap(), b"precious");

    // The very same items are not denylisted when `home` is a different directory, which
    // shows the list comes from the argument and from nothing else.
    let report = execute(&plan, &platform, &home, Path::new(NO_HOME), true);
    assert_eq!(
        outcomes(&report),
        [&ItemOutcome::WouldTrash, &ItemOutcome::WouldTrash]
    );
}

#[test]
fn cleaner_home_library_children_are_still_allowed() {
    let tmp = tempfile::tempdir().unwrap();
    let (home, _document, cache) = fake_home(tmp.path());
    let platform = TestPlatform::new();

    let report = execute(
        &plan_of(vec![item_for(&cache)]),
        &platform,
        &home,
        &home,
        false,
    );

    assert_eq!(outcomes(&report), [&ItemOutcome::Trashed]);
    assert!(!cache.exists());
    assert!(platform.trashed("x"));
}

#[test]
fn cleaner_home_denylist_holds_across_symlinked_spellings() {
    let tmp = tempfile::tempdir().unwrap();
    let (real_home, real_document, _cache) = fake_home(&tmp.path().canonicalize().unwrap());
    let linked_home = tmp.path().join("home-link");
    symlink(&real_home, &linked_home).unwrap();
    let linked_document = linked_home.join("Documents").join("a").join("b");
    let platform = TestPlatform::new();
    let skipped = ItemOutcome::Skipped("path is a protected system or home location".into());

    // `home` given through the symlink, item path spelled with the real location.
    let plan = plan_of(vec![item_for(&real_document)]);
    let report = execute(&plan, &platform, &real_home, &linked_home, false);
    assert_eq!(outcomes(&report), [&skipped]);

    // `home` given as the real location, item path spelled through the symlink.
    let plan = plan_of(vec![item_for(&linked_document)]);
    let report = execute(&plan, &platform, &linked_home, &real_home, false);
    assert_eq!(outcomes(&report), [&skipped]);

    assert_eq!(fs::read(&real_document).unwrap(), b"precious");
    assert!(platform.calls.borrow().is_empty());
}

#[test]
fn cleaner_plan_keeps_only_the_ancestor_when_parent_and_child_are_selected() {
    let root = tempfile::tempdir().unwrap();
    let (tree, dir, file) = tree_with_cache_dir(root.path());

    // Child first, to show the result does not depend on selection order.
    let plan = plan(
        &tree,
        &[candidate(2, &file, None), candidate(1, &dir, Some(5000))],
    );

    assert_eq!(plan.items.len(), 1);
    assert_eq!(plan.items[0].path, dir);
    assert_eq!(plan.items[0].kind, FileKind::Directory);
    assert_eq!(plan.items[0].bytes, 5000);
    assert_eq!(plan.estimated_bytes, Some(5000));
}

#[test]
fn cleaner_plan_ids_are_unique_per_call() {
    let root = tempfile::tempdir().unwrap();
    let (tree, _dir, file) = tree_with_cache_dir(root.path());
    let selected = [candidate(2, &file, None)];

    assert_ne!(plan(&tree, &selected).id, plan(&tree, &selected).id);
}

#[test]
fn cleaner_one_failing_item_does_not_stop_the_others() {
    let root = tempfile::tempdir().unwrap();
    let paths: Vec<PathBuf> = ["a", "b", "c"]
        .iter()
        .map(|name| {
            let path = root.path().join(name);
            fs::write(&path, b"junk").unwrap();
            path
        })
        .collect();
    let mut platform = TestPlatform::new();
    platform.fail_on = Some(paths[1].clone());
    let plan = plan_of(paths.iter().map(|path| item_for(path)).collect());

    let report = execute(&plan, &platform, root.path(), Path::new(NO_HOME), false);

    assert_eq!(
        outcomes(&report),
        [
            &ItemOutcome::Trashed,
            &ItemOutcome::Failed("simulated trash failure".into()),
            &ItemOutcome::Trashed,
        ]
    );
    assert!(!paths[0].exists());
    assert!(paths[1].exists());
    assert!(!paths[2].exists());
    // The failing item was attempted exactly once: no retry.
    let attempts = platform
        .calls
        .borrow()
        .iter()
        .filter(|p| **p == paths[1])
        .count();
    assert_eq!(
        attempts, 2,
        "one file_identity call + one move_to_trash call"
    );
}

/// APFS refuses to create a name that is not valid UTF-8, so the two halves of this case are
/// shown separately: a plan item with such a path, and an existing item for which the
/// platform answers with the refusal `MacOs::move_to_trash` gives a non-UTF-8 path.
#[test]
fn cleaner_non_utf8_path_fails_only_its_own_item() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    use crate::platform::macos::MacOs;

    struct Refusing {
        inner: TestPlatform,
        refused: PathBuf,
        non_utf8: PathBuf,
    }
    impl Platform for Refusing {
        fn disk_usage(&self, path: &Path) -> Result<DiskUsage, PlatformError> {
            self.inner.disk_usage(path)
        }
        fn file_identity(&self, path: &Path) -> Result<FileIdentity, PlatformError> {
            self.inner.file_identity(path)
        }
        fn move_to_trash(&self, path: &Path) -> Result<(), PlatformError> {
            if path == self.refused {
                // The real guard: it returns before any file system call.
                return MacOs.move_to_trash(&self.non_utf8);
            }
            self.inner.move_to_trash(path)
        }
        fn reveal_in_file_manager(&self, path: &Path) -> Result<(), PlatformError> {
            self.inner.reveal_in_file_manager(path)
        }
    }

    let root = tempfile::tempdir().unwrap();
    let paths: Vec<PathBuf> = ["a", "b", "c", "caf%E9"]
        .iter()
        .map(|name| {
            let path = root.path().join(name);
            fs::write(&path, b"junk").unwrap();
            path
        })
        .collect();
    let non_utf8 = root.path().join(OsString::from_vec(b"caf\xe9".to_vec()));
    let mut ghost = item_for(&paths[0]);
    ghost.path = non_utf8.clone();
    let plan = plan_of(vec![
        item_for(&paths[0]),
        ghost,
        item_for(&paths[1]),
        item_for(&paths[2]),
    ]);
    let platform = Refusing {
        inner: TestPlatform::new(),
        refused: paths[1].clone(),
        non_utf8,
    };

    let report = execute(&plan, &platform, root.path(), Path::new(NO_HOME), false);

    let results = outcomes(&report);
    assert_eq!(results[0], &ItemOutcome::Trashed);
    assert!(matches!(results[1], ItemOutcome::Skipped(reason) if !reason.is_empty()));
    assert!(
        matches!(results[2], ItemOutcome::Failed(reason) if reason.contains("not valid UTF-8"))
    );
    assert_eq!(results[3], &ItemOutcome::Trashed);
    // Only the two trashed items moved; the percent-encoded look-alike is untouched.
    assert!(!paths[0].exists());
    assert!(paths[1].exists());
    assert!(!paths[2].exists());
    assert_eq!(fs::read(&paths[3]).unwrap(), b"junk");
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 2);
    assert_eq!(
        fs::read_dir(platform.inner.trash.path()).unwrap().count(),
        2
    );
}

#[test]
fn cleaner_inspect_only_managed_and_permanent_delete_are_not_executed() {
    let root = tempfile::tempdir().unwrap();
    let strategies = [
        CleanupStrategy::InspectOnly,
        CleanupStrategy::ManagedOperation(ManagedAction::DockerPrune),
        CleanupStrategy::PermanentDelete,
    ];
    let items: Vec<CleanupItem> = strategies
        .iter()
        .enumerate()
        .map(|(index, strategy)| {
            let path = root.path().join(format!("item{index}"));
            fs::write(&path, b"keep").unwrap();
            let mut item = item_for(&path);
            item.strategy = *strategy;
            item
        })
        .collect();
    let platform = TestPlatform::new();

    let report = execute(
        &plan_of(items.clone()),
        &platform,
        root.path(),
        Path::new(NO_HOME),
        false,
    );

    assert_eq!(report.results.len(), 3);
    for (item, outcome) in &report.results {
        assert!(
            matches!(outcome, ItemOutcome::NotExecuted(reason) if !reason.is_empty()),
            "{:?} gave {outcome:?}",
            item.strategy
        );
        assert!(item.path.exists());
    }
    assert!(platform.calls.borrow().is_empty());
}

#[test]
fn cleaner_item_without_identity_is_skipped() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("unverifiable");
    fs::write(&file, b"keep").unwrap();
    let mut item = item_for(&file);
    item.identity = None;
    let platform = TestPlatform::new();

    let report = execute(
        &plan_of(vec![item]),
        &platform,
        root.path(),
        Path::new(NO_HOME),
        false,
    );

    assert!(skip_reason(&report).contains("cannot verify"));
    assert!(file.exists());
}
