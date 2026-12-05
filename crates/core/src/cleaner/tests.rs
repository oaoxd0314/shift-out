use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use tempfile::TempDir;

use super::*;
use crate::model::{
    Disposal, FileIdentity, FileNode, JunkCategory, ManagedAction, Regenerability, ScanStatus,
};
use crate::platform::DiskUsage;

/// A home directory that does not exist, for tests where the home denylist is irrelevant.
const NO_HOME: &str = "/nonexistent/home";

/// "Trashes" and "deletes" by renaming into its own tempdir, one folder per disposal: it
/// never touches the real Trash and never deletes anything, whatever path it is given.
struct TestPlatform {
    taken: TempDir,
    /// Every platform call, of any method.
    calls: RefCell<Vec<PathBuf>>,
    /// Every call that removes: `move_to_trash` and `delete_permanently`.
    removals: RefCell<Vec<(Disposal, PathBuf)>>,
    fail_on: Option<PathBuf>,
}

impl TestPlatform {
    fn new() -> Self {
        let taken = tempfile::tempdir().unwrap();
        for disposal in BOTH {
            fs::create_dir(taken.path().join(folder(disposal))).unwrap();
        }
        TestPlatform {
            taken,
            calls: RefCell::new(Vec::new()),
            removals: RefCell::new(Vec::new()),
            fail_on: None,
        }
    }

    /// True when `name` was removed, and by this disposal.
    fn took(&self, disposal: Disposal, name: &str) -> bool {
        let at = |disposal| self.taken.path().join(folder(disposal)).join(name);
        let other = BOTH.into_iter().find(|other| *other != disposal).unwrap();
        at(disposal).symlink_metadata().is_ok() && at(other).symlink_metadata().is_err()
    }

    fn take(&self, disposal: Disposal, path: &Path) -> Result<(), PlatformError> {
        self.calls.borrow_mut().push(path.to_path_buf());
        self.removals
            .borrow_mut()
            .push((disposal, path.to_path_buf()));
        if self.fail_on.as_deref() == Some(path) {
            return Err(PlatformError::Other("simulated failure".into()));
        }
        let to = self.taken.path().join(folder(disposal));
        fs::rename(path, to.join(path.file_name().unwrap())).map_err(|source| PlatformError::Io {
            path: path.to_path_buf(),
            source,
        })
    }
}

const BOTH: [Disposal; 2] = [Disposal::Trash, Disposal::Delete];

fn folder(disposal: Disposal) -> &'static str {
    match disposal {
        Disposal::Trash => "trash",
        Disposal::Delete => "deleted",
    }
}

fn real(disposal: Disposal) -> RunMode {
    RunMode::Real(disposal)
}

fn dry(disposal: Disposal) -> RunMode {
    RunMode::DryRun(disposal)
}

/// The outcome of an item a real run removed.
fn done(disposal: Disposal) -> ItemOutcome {
    match disposal {
        Disposal::Trash => ItemOutcome::Trashed,
        Disposal::Delete => ItemOutcome::Deleted,
    }
}

/// The outcome of an item a dry run would remove.
fn would(disposal: Disposal) -> ItemOutcome {
    match disposal {
        Disposal::Trash => ItemOutcome::WouldTrash,
        Disposal::Delete => ItemOutcome::WouldDelete,
    }
}

/// Runs the test once per disposal, as `<name>::trash` and `<name>::delete`: every check of
/// the cleaner has to hold for both.
macro_rules! both_disposals {
    (fn $name:ident($disposal:ident: Disposal) $body:block) => {
        mod $name {
            use super::*;

            fn case($disposal: Disposal) $body

            #[test]
            fn trash() {
                case(Disposal::Trash)
            }

            #[test]
            fn delete() {
                case(Disposal::Delete)
            }
        }
    };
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
        self.take(Disposal::Trash, path)
    }

    fn delete_permanently(&self, path: &Path) -> Result<(), PlatformError> {
        self.take(Disposal::Delete, path)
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
        strategy: CleanupStrategy::Remove,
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
        cleanup_strategy: CleanupStrategy::Remove,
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
        hard_links: Default::default(),
    };
    (tree, dir, file)
}

both_disposals! {
fn cleaner_happy_path_removes_the_file(disposal: Disposal) {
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

    let report = execute(&plan, &platform, root.path(), Path::new(NO_HOME), real(disposal), &mut |_| {});

    assert_eq!(report.plan_id, plan.id);
    assert!(!report.dry_run);
    assert_eq!(outcomes(&report), [&done(disposal)]);
    assert!(!file.exists());
    assert!(platform.took(disposal, "blob"));
}
}

both_disposals! {
fn cleaner_dry_run_changes_nothing_and_says_what_it_would_do(disposal: Disposal) {
    let root = tempfile::tempdir().unwrap();
    let (tree, _dir, file) = tree_with_cache_dir(root.path());
    let platform = TestPlatform::new();

    let plan = plan(&tree, &[candidate(2, &file, None)]);
    let report = execute(&plan, &platform, root.path(), Path::new(NO_HOME), dry(disposal), &mut |_| {});

    assert!(report.dry_run);
    assert_eq!(outcomes(&report), [&would(disposal)]);
    assert_eq!(fs::read(&file).unwrap(), b"junk");
    assert!(platform.removals.borrow().is_empty());
}
}

both_disposals! {
fn cleaner_file_deleted_after_planning_is_skipped(disposal: Disposal) {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("gone");
    fs::write(&file, b"junk").unwrap();
    let plan = plan_of(vec![item_for(&file)]);
    fs::remove_file(&file).unwrap();
    let platform = TestPlatform::new();

    let report = execute(&plan, &platform, root.path(), Path::new(NO_HOME), real(disposal), &mut |_| {});

    assert_eq!(skip_reason(&report), "no longer exists");
    assert!(platform.removals.borrow().is_empty());
}
}

both_disposals! {
fn cleaner_file_replaced_at_same_path_is_skipped_and_new_file_survives(disposal: Disposal) {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("data");
    fs::write(&file, b"junk").unwrap();
    let plan = plan_of(vec![item_for(&file)]);
    // Create the replacement while the original still exists, so it cannot reuse the inode.
    let replacement = root.path().join("replacement");
    fs::write(&replacement, b"precious").unwrap();
    fs::rename(&replacement, &file).unwrap();
    let platform = TestPlatform::new();

    let report = execute(&plan, &platform, root.path(), Path::new(NO_HOME), real(disposal), &mut |_| {});

    assert!(skip_reason(&report).contains("identity changed"));
    assert_eq!(fs::read(&file).unwrap(), b"precious");
    assert!(platform.removals.borrow().is_empty());
}
}

both_disposals! {
fn cleaner_directory_replaced_by_symlink_to_outside_is_skipped_and_target_survives(disposal: Disposal) {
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

    let report = execute(&plan, &platform, root.path(), Path::new(NO_HOME), real(disposal), &mut |_| {});

    assert!(skip_reason(&report).contains("identity changed"));
    assert!(dir.symlink_metadata().unwrap().file_type().is_symlink());
    assert_eq!(fs::read(outside.path().join("precious")).unwrap(), b"keep");
    assert!(platform.removals.borrow().is_empty());
}
}

both_disposals! {
fn cleaner_kind_changed_with_matching_identity_is_skipped(disposal: Disposal) {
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
        real(disposal), &mut |_| {},
    );

    assert!(skip_reason(&report).contains("file type changed"));
    assert!(platform.removals.borrow().is_empty());
    assert!(link.symlink_metadata().is_ok());
    assert!(outside.path().exists());
}
}

both_disposals! {
fn cleaner_parent_replaced_by_symlink_leading_outside_is_skipped(disposal: Disposal) {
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

    let report = execute(&plan, &platform, root.path(), Path::new(NO_HOME), real(disposal), &mut |_| {});

    assert_eq!(skip_reason(&report), "path is outside the cleanup root");
    assert_eq!(fs::read(outside.path().join("victim")).unwrap(), b"keep");
    assert!(platform.calls.borrow().is_empty());
}
}

both_disposals! {
fn cleaner_path_with_parent_dir_component_is_skipped(disposal: Disposal) {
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
        real(disposal), &mut |_| {},
    );

    assert_eq!(skip_reason(&report), "path contains '..'");
    assert!(file.exists());
    assert!(platform.calls.borrow().is_empty());
}
}

both_disposals! {
fn cleaner_relative_path_is_skipped(disposal: Disposal) {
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
        real(disposal), &mut |_| {},
    );

    assert_eq!(skip_reason(&report), "path is not absolute");
    assert!(platform.calls.borrow().is_empty());
}
}

both_disposals! {
fn cleaner_item_outside_allowed_root_is_skipped(disposal: Disposal) {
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
        real(disposal), &mut |_| {},
    );

    assert_eq!(skip_reason(&report), "path is outside the cleanup root");
    assert!(file.exists());
    assert!(platform.calls.borrow().is_empty());
}
}

both_disposals! {
fn cleaner_allowed_root_itself_and_its_ancestors_are_skipped(disposal: Disposal) {
    let outer = tempfile::tempdir().unwrap();
    let root = outer.path().join("root");
    fs::create_dir(&root).unwrap();
    let platform = TestPlatform::new();
    let plan = plan_of(vec![item_for(&root), item_for(outer.path())]);

    let report = execute(&plan, &platform, &root, Path::new(NO_HOME), real(disposal), &mut |_| {});

    for (_, outcome) in &report.results {
        assert_eq!(
            outcome,
            &ItemOutcome::Skipped("path is the cleanup root or one of its ancestors".into())
        );
    }
    assert!(root.exists());
    assert!(platform.calls.borrow().is_empty());
}
}

both_disposals! {
fn cleaner_protected_item_is_skipped(disposal: Disposal) {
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
        real(disposal), &mut |_| {},
    );

    assert_eq!(skip_reason(&report), "protected item");
    assert!(file.exists());
    assert!(platform.calls.borrow().is_empty());
}
}

both_disposals! {
fn cleaner_denylisted_path_is_skipped_without_calling_the_platform(disposal: Disposal) {
    let item = CleanupItem {
        path: PathBuf::from("/usr"),
        identity: Some(FileIdentity {
            device_id: 1,
            inode: 1,
        }),
        kind: FileKind::Directory,
        strategy: CleanupStrategy::Remove,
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
        dry(disposal), &mut |_| {},
    );

    assert_eq!(
        skip_reason(&report),
        "path is a protected system or home location"
    );
    assert!(platform.calls.borrow().is_empty());
}
}

both_disposals! {
fn cleaner_paths_under_system_locations_are_skipped_without_calling_the_platform(disposal: Disposal) {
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
        strategy: CleanupStrategy::Remove,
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
        dry(disposal), &mut |_| {},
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

both_disposals! {
fn cleaner_denylist_follows_home_argument_not_the_environment(disposal: Disposal) {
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
    let report = execute(&plan, &platform, &home, &home, real(disposal), &mut |_| {});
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
    let report = execute(&plan, &platform, &home, Path::new(NO_HOME), dry(disposal), &mut |_| {});
    assert_eq!(
        outcomes(&report),
        [&would(disposal), &would(disposal)]
    );
}
}

both_disposals! {
fn cleaner_home_library_children_are_still_allowed(disposal: Disposal) {
    let tmp = tempfile::tempdir().unwrap();
    let (home, _document, cache) = fake_home(tmp.path());
    let platform = TestPlatform::new();

    let report = execute(
        &plan_of(vec![item_for(&cache)]),
        &platform,
        &home,
        &home,
        real(disposal), &mut |_| {},
    );

    assert_eq!(outcomes(&report), [&done(disposal)]);
    assert!(!cache.exists());
    assert!(platform.took(disposal, "x"));
}
}

both_disposals! {
fn cleaner_home_denylist_holds_across_symlinked_spellings(disposal: Disposal) {
    let tmp = tempfile::tempdir().unwrap();
    let (real_home, real_document, _cache) = fake_home(&tmp.path().canonicalize().unwrap());
    let linked_home = tmp.path().join("home-link");
    symlink(&real_home, &linked_home).unwrap();
    let linked_document = linked_home.join("Documents").join("a").join("b");
    let platform = TestPlatform::new();
    let skipped = ItemOutcome::Skipped("path is a protected system or home location".into());

    // `home` given through the symlink, item path spelled with the real location.
    let plan = plan_of(vec![item_for(&real_document)]);
    let report = execute(&plan, &platform, &real_home, &linked_home, real(disposal), &mut |_| {});
    assert_eq!(outcomes(&report), [&skipped]);

    // `home` given as the real location, item path spelled through the symlink.
    let plan = plan_of(vec![item_for(&linked_document)]);
    let report = execute(&plan, &platform, &linked_home, &real_home, real(disposal), &mut |_| {});
    assert_eq!(outcomes(&report), [&skipped]);

    assert_eq!(fs::read(&real_document).unwrap(), b"precious");
    assert!(platform.calls.borrow().is_empty());
}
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

both_disposals! {
fn cleaner_one_failing_item_does_not_stop_the_others(disposal: Disposal) {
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

    let report = execute(&plan, &platform, root.path(), Path::new(NO_HOME), real(disposal), &mut |_| {});

    assert_eq!(
        outcomes(&report),
        [
            &done(disposal),
            &ItemOutcome::Failed("simulated failure".into()),
            &done(disposal),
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
        "one file_identity call + one removal call"
    );
}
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
        fn delete_permanently(&self, path: &Path) -> Result<(), PlatformError> {
            self.inner.delete_permanently(path)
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

    let report = execute(
        &plan,
        &platform,
        root.path(),
        Path::new(NO_HOME),
        real(Disposal::Trash),
        &mut |_| {},
    );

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
        fs::read_dir(platform.inner.taken.path().join("trash"))
            .unwrap()
            .count(),
        2
    );
}

both_disposals! {
fn cleaner_inspect_only_and_managed_are_not_executed(disposal: Disposal) {
    let root = tempfile::tempdir().unwrap();
    let strategies = [
        CleanupStrategy::InspectOnly,
        CleanupStrategy::ManagedOperation(ManagedAction::DockerPrune),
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
        real(disposal), &mut |_| {},
    );

    assert_eq!(report.results.len(), 2);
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
}

both_disposals! {
fn cleaner_item_without_identity_is_skipped(disposal: Disposal) {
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
        real(disposal), &mut |_| {},
    );

    assert!(skip_reason(&report).contains("cannot verify"));
    assert!(platform.removals.borrow().is_empty());
    assert!(file.exists());
}
}

// --- letter case: macOS volumes are case-insensitive by default ---

const DENIED_REASON: &str = "path is a protected system or home location";

/// The letter-case tests only mean something where another spelling names the same file.
/// On a case-sensitive volume they fail here, loudly, instead of passing without testing anything.
fn assert_case_insensitive_volume(dir: &Path) {
    fs::write(dir.join("CaseProbe"), b"").unwrap();
    assert!(
        dir.join("caseprobe").symlink_metadata().is_ok(),
        "the volume holding {dir:?} is case-sensitive: the cleaner's letter-case tests cannot \
         run here (they need a case-insensitive volume, the macOS default)"
    );
}

/// tmp/home holding every denylisted home folder and `Library`, each with a file inside.
/// Returns the canonical tmp and the folder names.
fn fake_home_with_every_denylisted_folder(tmp: &TempDir) -> (PathBuf, Vec<&'static str>) {
    let tmp = tmp.path().canonicalize().unwrap();
    assert_case_insensitive_volume(&tmp);
    let names: Vec<&str> = HOME_PREFIX_DENYLIST
        .iter()
        .chain(HOME_EXACT_DENYLIST)
        .copied()
        .collect();
    for name in &names {
        let dir = tmp.join("home").join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("keep.txt"), b"precious").unwrap();
    }
    (tmp, names)
}

/// A plan item for what is on disk at `real`, but with its path spelled as `spelled`.
fn item_spelled(spelled: &Path, real: &Path) -> CleanupItem {
    assert_ne!(spelled, real, "the spelling must differ from the real path");
    let item = item_for(real);
    assert_eq!(
        lstat_identity(spelled).unwrap(),
        item.identity.unwrap(),
        "{spelled:?} must name the same file as {real:?}"
    );
    CleanupItem {
        path: spelled.to_path_buf(),
        ..item
    }
}

/// Runs one item for real (not a dry run) and requires it to be refused before the platform
/// is asked anything.
fn assert_refused(disposal: Disposal, item: CleanupItem, allowed_root: &Path, home: &Path) {
    if let Err(leak) = refused(disposal, item, allowed_root, home) {
        panic!("{leak}");
    }
}

fn refused(
    disposal: Disposal,
    item: CleanupItem,
    allowed_root: &Path,
    home: &Path,
) -> Result<(), String> {
    let platform = TestPlatform::new();
    let path = item.path.clone();
    let report = execute(
        &plan_of(vec![item]),
        &platform,
        allowed_root,
        home,
        real(disposal),
        &mut |_| {},
    );
    let outcome = &report.results[0].1;
    let calls = platform.calls.borrow().len();
    if outcome == &ItemOutcome::Skipped(DENIED_REASON.into()) && calls == 0 {
        Ok(())
    } else {
        Err(format!("{path:?}: {outcome:?}, {calls} platform calls"))
    }
}

both_disposals! {
fn cleaner_denylisted_home_folder_spelled_in_another_case_is_skipped(disposal: Disposal) {
    let tmp = tempfile::tempdir().unwrap();
    let (tmp, names) = fake_home_with_every_denylisted_folder(&tmp);
    let home = tmp.join("home");

    // Every spelling is tried, so a failure lists all of the ones that got through.
    let mut leaks = Vec::new();
    for name in names {
        let lower = name.to_lowercase();
        let upper = name.to_uppercase();
        let mixed = format!("{}{}", &lower[..1], &upper[1..]);
        for spelling in [lower, upper, mixed] {
            let real = home.join(name);
            // Still there for the next spelling even if this one got it moved away.
            fs::create_dir_all(&real).unwrap();
            leaks.extend(refused(disposal, item_spelled(&home.join(&spelling), &real), &home, &home).err());
        }
        assert_eq!(
            fs::read(home.join(name).join("keep.txt")).ok(),
            Some(b"precious".to_vec())
        );
    }
    assert!(leaks.is_empty(), "not refused:\n{}", leaks.join("\n"));
}
}

#[test]
fn cleaner_denylist_comparison_ignores_letter_case() {
    let homes = [
        PathBuf::from("/Users/Someone"),
        PathBuf::from("/Volumes/Data/Homes/Ünï"),
    ];
    for path in [
        "/users",
        "/USERS",
        "/system",
        "/SYSTEM/Library/x",
        "/sYsTeM/library",
        "/USR",
        "/Usr/local/x",
        "/BIN",
        "/Bin/sh",
        "/SBIN",
        "/Sbin/x",
        "/applications",
        "/APPLICATIONS/Foo.app",
        "/aPPLICATIONS/foo.app/Contents",
        "/users/someone",
        "/USERS/SOMEONE",
        "/users/someone/library",
        "/Users/Someone/LIBRARY",
        "/users/SOMEONE/documents",
        "/Users/Someone/DOCUMENTS/a/b",
        "/USERS/someone/dEsKtOp/a",
        "/Users/Someone/downloads/a",
        "/Users/Someone/PICTURES",
        "/users/someone/movies/a",
        "/Users/someone/MUSIC/a",
        "/volumes/data/homes/üNÏ",
        "/Volumes/Data/Homes/ÜNÏ/documents/a",
        "/volumes/DATA/homes/ünï/Library",
    ] {
        assert!(is_denylisted(Path::new(path), &homes), "{path}");
        // The lexical check refuses it whatever the cleanup root is.
        assert_eq!(
            check_path(Path::new(path), Path::new("/nowhere"), &homes),
            Err(DENIED_REASON.to_string()),
            "{path}"
        );
    }
    for path in [
        "/users/someone/library/caches",
        "/USERS/SOMEONE/LIBRARY/CACHES/x",
        "/Users/Someone/.cache/x",
        "/users/someone/documentsold/x",
        "/library/caches/x",
        "/PRIVATE/var/folders/x",
        "/usrlocal/x",
        "/applications2/x",
        "/users/other/documents/a",
        "/volumes/data/homes/ünï/library/caches/x",
    ] {
        assert!(!is_denylisted(Path::new(path), &homes), "{path}");
    }
}

#[test]
fn cleaner_cleanup_root_spelled_in_another_case_is_skipped() {
    let root = Path::new("/Volumes/Data/Scan/Root");
    for path in [
        "/volumes/data/scan/root",
        "/VOLUMES/Data",
        "/Volumes/DATA/scan",
    ] {
        assert_eq!(
            check_path(Path::new(path), root, &[]),
            Err("path is the cleanup root or one of its ancestors".to_string()),
            "{path}"
        );
    }
    assert_eq!(
        check_path(Path::new("/volumes/data/scan/root/x"), root, &[]),
        Ok(())
    );
}

#[test]
fn cleaner_on_disk_name_is_found_by_identity_not_by_the_given_spelling() {
    let tmp = tempfile::tempdir().unwrap();
    let tmp = tmp.path().canonicalize().unwrap();
    assert_case_insensitive_volume(&tmp);
    let dir = tmp.join("dir");
    let other = tmp.join("other");
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir_all(&other).unwrap();
    fs::write(dir.join("MixedCase.bin"), b"x").unwrap();

    for spelled in ["MixedCase.bin", "mixedcase.bin", "MIXEDCASE.BIN"] {
        assert_eq!(
            on_disk_names(&dir, &dir.join(spelled)),
            Ok(vec!["MixedCase.bin".into()])
        );
    }

    // Every name of a hard-linked file is reported, so each one is checked.
    fs::hard_link(dir.join("MixedCase.bin"), dir.join("second-name")).unwrap();
    let mut names = on_disk_names(&dir, &dir.join("mixedcase.bin")).unwrap();
    names.sort();
    assert_eq!(names, ["MixedCase.bin", "second-name"]);

    // Not listed in the directory that was read: unknown, which the cleaner turns into a skip.
    assert_eq!(
        on_disk_names(&other, &dir.join("MixedCase.bin")),
        Err("on-disk name cannot be determined".to_string())
    );
    assert_eq!(
        on_disk_names(&dir, &dir.join("missing")),
        Err("no longer exists".to_string())
    );
}

both_disposals! {
fn cleaner_item_whose_on_disk_name_cannot_be_read_is_skipped(disposal: Disposal) {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let tmp = tmp.path().canonicalize().unwrap();
    let dir = tmp.join("locked");
    let file = dir.join("blob");
    fs::create_dir_all(&dir).unwrap();
    fs::write(&file, b"junk").unwrap();
    let item = item_for(&file);
    // Searchable but not listable: the file can be reached, its name on disk cannot be read.
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o300)).unwrap();
    let platform = TestPlatform::new();

    let report = execute(
        &plan_of(vec![item]),
        &platform,
        &tmp,
        Path::new(NO_HOME),
        real(disposal), &mut |_| {},
    );

    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        skip_reason(&report).starts_with("on-disk name cannot be determined"),
        "{:?}",
        report.results[0].1
    );
    assert!(platform.calls.borrow().is_empty());
    assert!(file.exists());
}
}

both_disposals! {
fn cleaner_home_itself_spelled_in_another_case_is_skipped(disposal: Disposal) {
    let tmp = tempfile::tempdir().unwrap();
    let (tmp, _names) = fake_home_with_every_denylisted_folder(&tmp);
    let home = tmp.join("home");

    for spelling in ["HOME", "Home", "hOmE"] {
        assert_refused(disposal, item_spelled(&tmp.join(spelling), &home), &tmp, &home);
        assert!(home.join("Documents/keep.txt").exists());
    }
}
}

both_disposals! {
fn cleaner_denylist_holds_when_an_intermediate_component_is_spelled_in_another_case(disposal: Disposal) {
    let tmp = tempfile::tempdir().unwrap();
    let (tmp, names) = fake_home_with_every_denylisted_folder(&tmp);
    let home = tmp.join("home");

    for name in names {
        let real = home.join(name);
        // Home in another case, the folder as it is on disk.
        assert_refused(disposal,
            item_spelled(&tmp.join("hOmE").join(name), &real),
            &tmp,
            &home,
        );
        // Home and the folder both in another case.
        assert_refused(disposal,
            item_spelled(&tmp.join("HOME").join(name.to_lowercase()), &real),
            &tmp,
            &home,
        );
        // Something inside the folder, reached through another spelling of the folder.
        if HOME_PREFIX_DENYLIST.contains(&name) {
            let inside = real.join("keep.txt");
            for spelled in [
                home.join(name.to_uppercase()).join("keep.txt"),
                home.join(name.to_lowercase()).join("KEEP.TXT"),
                tmp.join("Home").join(name.to_lowercase()).join("keep.txt"),
            ] {
                assert_refused(disposal, item_spelled(&spelled, &inside), &tmp, &home);
            }
        }
        assert_eq!(fs::read(real.join("keep.txt")).unwrap(), b"precious");
    }
}
}

both_disposals! {
fn cleaner_denylist_holds_for_spellings_that_lowercasing_does_not_equate(disposal: Disposal) {
    let tmp = tempfile::tempdir().unwrap();
    let (tmp, _names) = fake_home_with_every_denylisted_folder(&tmp);
    let home = tmp.join("home");
    // The file system equates the long s (U+017F) with `s` and the Kelvin sign (U+212A) with
    // `k`; `to_lowercase` leaves the long s alone. The on-disk name settles it.
    for (spelling, name) in [
        ("De\u{17f}ktop", "Desktop"),
        ("Mu\u{17f}ic", "Music"),
        ("Picture\u{17f}", "Pictures"),
        ("Des\u{212a}top", "Desktop"),
    ] {
        let spelled = home.join(spelling);
        assert!(
            spelled.symlink_metadata().is_ok(),
            "this volume does not equate {spelling} with {name}: this test cannot run here"
        );
        assert_refused(disposal, item_spelled(&spelled, &home.join(name)), &home, &home);
        assert_refused(disposal,
            item_spelled(&spelled.join("keep.txt"), &home.join(name).join("keep.txt")),
            &home,
            &home,
        );
    }
}
}

both_disposals! {
fn cleaner_legitimate_item_spelled_in_another_case_is_still_removed(disposal: Disposal) {
    let tmp = tempfile::tempdir().unwrap();
    let (tmp, _names) = fake_home_with_every_denylisted_folder(&tmp);
    let home = tmp.join("home");
    let real = home.join("Library").join("Caches").join("blob");
    fs::create_dir_all(real.parent().unwrap()).unwrap();

    for spelled in [
        home.join("Library").join("Caches").join("BLOB"),
        home.join("library").join("caches").join("blob"),
        tmp.join("HOME").join("LIBRARY").join("CACHES").join("Blob"),
    ] {
        fs::write(&real, b"junk").unwrap();
        let item = item_spelled(&spelled, &real);

        let platform = TestPlatform::new();
        let dry = execute(&plan_of(vec![item.clone()]), &platform, &tmp, &home, dry(disposal), &mut |_| {});
        assert_eq!(outcomes(&dry), [&would(disposal)], "{spelled:?}");
        assert!(real.exists());

        let platform = TestPlatform::new();
        let report = execute(&plan_of(vec![item]), &platform, &tmp, &home, RunMode::Real(disposal), &mut |_| {});
        assert_eq!(outcomes(&report), [&done(disposal)], "{spelled:?}");
        assert!(!real.exists());
        // The platform is asked about the path exactly as the plan spells it.
        assert_eq!(*platform.calls.borrow(), [spelled.clone(), spelled.clone()]);
    }
}
}

// --- progress ---

both_disposals! {
fn cleaner_progress_reports_every_item_in_order_whatever_its_outcome(disposal: Disposal) {
    let root = tempfile::tempdir().unwrap();
    let paths: Vec<PathBuf> = ["a", "b", "c", "d"]
        .iter()
        .map(|name| {
            let path = root.path().join(name);
            fs::write(&path, b"junk").unwrap();
            path
        })
        .collect();
    let mut items: Vec<CleanupItem> = paths.iter().map(|path| item_for(path)).collect();
    for (item, bytes) in items.iter_mut().zip([10, 200, 3000, 40_000]) {
        item.bytes = bytes;
    }
    // b is skipped, c fails, a and d are removed.
    items[1].risk = RiskLevel::Protected;
    let mut platform = TestPlatform::new();
    platform.fail_on = Some(paths[2].clone());
    let plan = plan_of(items);

    for mode in [dry(disposal), real(disposal)] {
        let mut seen: Vec<CleanupProgress> = Vec::new();
        let report = execute(
            &plan,
            &platform,
            root.path(),
            Path::new(NO_HOME),
            mode,
            &mut |progress| {
                // Called before the item is touched.
                if let Some(current) = &progress.current {
                    assert!(current.exists(), "{current:?}");
                }
                seen.push(progress)
            },
        );

        let expected: Vec<CleanupProgress> = [
            (0, Some(&paths[0]), 0),
            (1, Some(&paths[1]), 10),
            (2, Some(&paths[2]), 210),
            (3, Some(&paths[3]), 3210),
            (4, None, 43_210),
        ]
        .into_iter()
        .map(|(done, current, bytes_done)| CleanupProgress {
            done,
            total: 4,
            current: current.cloned(),
            bytes_done,
            bytes_total: 43_210,
        })
        .collect();
        assert_eq!(seen, expected);
        assert!(seen.windows(2).all(|pair| pair[0].done < pair[1].done));
        let last = seen.last().unwrap();
        assert_eq!((last.done, last.bytes_done), (last.total, last.bytes_total));
        if !mode.is_dry_run() {
            assert_eq!(
                outcomes(&report),
                [
                    &done(disposal),
                    &ItemOutcome::Skipped("protected item".into()),
                    &ItemOutcome::Failed("simulated failure".into()),
                    &done(disposal),
                ]
            );
        }
    }
}
}

#[test]
fn cleaner_progress_of_an_empty_plan_is_one_closing_call() {
    let root = tempfile::tempdir().unwrap();
    let platform = TestPlatform::new();
    let mut seen = Vec::new();
    execute(
        &plan_of(Vec::new()),
        &platform,
        root.path(),
        Path::new(NO_HOME),
        real(Disposal::Delete),
        &mut |progress| seen.push(progress),
    );
    assert_eq!(
        seen,
        [CleanupProgress {
            done: 0,
            total: 0,
            current: None,
            bytes_done: 0,
            bytes_total: 0,
        }]
    );
}

// --- the real deletion, through `MacOs`, inside a tempdir ---

/// Runs `plan` with the real platform. Every item has to be inside `root`, a directory made
/// by `tempfile`, before anything is executed.
fn execute_for_real(plan: &CleanupPlan, root: &TempDir, mode: RunMode) -> CleanupReport {
    use crate::platform::macos::MacOs;

    let real_root = root.path().canonicalize().unwrap();
    for item in &plan.items {
        assert!(
            item.path.starts_with(&real_root) && item.path != real_root,
            "{:?} is not inside the test's own tempdir",
            item.path
        );
    }
    execute(
        plan,
        &MacOs,
        &real_root,
        Path::new(NO_HOME),
        mode,
        &mut |_| {},
    )
}

#[test]
fn cleaner_real_delete_removes_the_item_for_good_and_a_dry_run_removes_nothing() {
    let root = tempfile::tempdir().unwrap();
    let real_root = root.path().canonicalize().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("precious"), b"keep").unwrap();
    let dir = real_root.join("cache");
    fs::create_dir_all(dir.join("sub")).unwrap();
    fs::write(dir.join("sub/blob"), b"junk").unwrap();
    symlink(outside.path(), dir.join("link-out")).unwrap();
    let file = real_root.join("file.bin");
    fs::write(&file, b"junk").unwrap();
    let kept = real_root.join("kept.txt");
    fs::write(&kept, b"keep").unwrap();
    let plan = plan_of(vec![item_for(&dir), item_for(&file)]);

    let dry = execute_for_real(&plan, &root, dry(Disposal::Delete));
    assert!(dry.dry_run);
    assert_eq!(dry.disposal, Disposal::Delete);
    assert_eq!(
        outcomes(&dry),
        [&ItemOutcome::WouldDelete, &ItemOutcome::WouldDelete]
    );
    assert_eq!(fs::read(dir.join("sub/blob")).unwrap(), b"junk");
    assert_eq!(fs::read(&file).unwrap(), b"junk");

    let report = execute_for_real(&plan, &root, real(Disposal::Delete));
    assert!(!report.dry_run);
    assert_eq!(report.disposal, Disposal::Delete);
    assert_eq!(
        outcomes(&report),
        [&ItemOutcome::Deleted, &ItemOutcome::Deleted]
    );
    assert!(dir.symlink_metadata().is_err());
    assert!(file.symlink_metadata().is_err());
    assert_eq!(fs::read(&kept).unwrap(), b"keep");
    assert_eq!(fs::read(outside.path().join("precious")).unwrap(), b"keep");
    assert_eq!(fs::read_dir(&real_root).unwrap().count(), 1);
}

#[test]
fn cleaner_partly_deleted_item_is_failed_with_that_text_and_the_next_item_is_deleted() {
    use std::os::unix::ffi::OsStrExt;

    let root = tempfile::tempdir().unwrap();
    let real_root = root.path().canonicalize().unwrap();
    let dir = real_root.join("cache");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("free"), b"junk").unwrap();
    let locked = dir.join("locked");
    fs::write(&locked, b"locked").unwrap();
    let next = real_root.join("next");
    fs::write(&next, b"junk").unwrap();
    let plan = plan_of(vec![item_for(&dir), item_for(&next)]);
    let set_flags = |flags: u32| {
        let path = std::ffi::CString::new(locked.as_os_str().as_bytes()).unwrap();
        // SAFETY: `path` is a NUL-terminated string.
        assert_eq!(unsafe { libc::chflags(path.as_ptr(), flags) }, 0);
    };

    set_flags(libc::UF_IMMUTABLE);
    let report = execute_for_real(&plan, &root, real(Disposal::Delete));
    set_flags(0);

    match &report.results[0].1 {
        ItemOutcome::Failed(reason) => {
            assert!(reason.contains("partly removed"), "{reason}");
            assert!(reason.contains("locked"), "{reason}");
        }
        other => panic!("expected Failed, got {other:?}"),
    }
    assert_eq!(report.results[1].1, ItemOutcome::Deleted);
    assert_eq!(fs::read(&locked).unwrap(), b"locked");
    assert!(!dir.join("free").exists());
    assert!(!next.exists());
}
