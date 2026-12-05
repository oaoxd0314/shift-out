//! Scanning with the saved scan (scan cache) handled in one place: a finished scan is saved,
//! a client may ask for the saved one instead of scanning, a real cleanup removes it, and
//! after the cleanup the scan is brought up to date in memory and saved again.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use super::paths::DataPaths;
use crate::model::{
    CleanupReport, FileNode, FileTree, HardLinks, ItemOutcome, NodeId, ScanError, ScanProgress,
};
use crate::scanner::{self, ScanOptions};
use crate::storage::scan_cache::{self, CachedScan};

/// Where a scan may come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanSource {
    /// Always walk the disk.
    Fresh,
    /// The saved scan of this root if there is one, otherwise walk the disk.
    PreferSaved,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scan {
    pub tree: FileTree,
    pub errors: Vec<ScanError>,
    /// False when something under the root could not be read.
    pub complete: bool,
    /// When the disk was walked; earlier than this run for a saved scan.
    pub scanned_at: SystemTime,
    /// True when this is a saved scan, not one walked by this call.
    pub from_saved: bool,
    /// Set when the scan could not be saved. The scan itself is still good.
    pub cache_error: Option<String>,
}

/// The saved scan of `root`, if a usable one exists. Reads a large file.
pub fn load_saved_scan(paths: &DataPaths, root: &Path) -> Option<Scan> {
    let cached = scan_cache::load(&paths.scan_cache_dir, root).ok()??;
    Some(Scan {
        tree: cached.tree,
        errors: cached.errors,
        complete: cached.complete,
        scanned_at: cached.scanned_at,
        from_saved: true,
        cache_error: None,
    })
}

/// Scans `root`, or with `PreferSaved` returns its saved scan without walking the disk. A scan
/// that ran to the end is saved, replacing the saved scan of the same root. `None` when
/// `cancel` was set: a cancelled scan is neither returned nor saved.
pub fn scan(
    paths: &DataPaths,
    root: &Path,
    source: ScanSource,
    opts: &ScanOptions,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(ScanProgress),
) -> Option<Scan> {
    if source == ScanSource::PreferSaved
        && let Some(saved) = load_saved_scan(paths, root)
    {
        return Some(saved);
    }
    let result = scanner::scan(root, opts, cancel, on_progress);
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    Some(save(
        paths,
        Scan {
            tree: result.tree,
            errors: result.errors,
            complete: result.complete,
            scanned_at: SystemTime::now(),
            from_saved: false,
            cache_error: None,
        },
    ))
}

/// Saves `scan` as the saved scan of its root and hands it back, with `cache_error` set when
/// that failed.
fn save(paths: &DataPaths, scan: Scan) -> Scan {
    let cached = CachedScan {
        tree: scan.tree,
        errors: scan.errors,
        complete: scan.complete,
        scanned_at: scan.scanned_at,
    };
    let cache_error = scan_cache::save(&paths.scan_cache_dir, &cached)
        .err()
        .map(|err| format!("Could not save this scan for the next launch: {err}"));
    Scan {
        tree: cached.tree,
        errors: cached.errors,
        complete: cached.complete,
        scanned_at: cached.scanned_at,
        from_saved: scan.from_saved,
        cache_error,
    }
}

/// `scan` as it is after the real cleanup that `report` describes, worked out in memory: the
/// disk is not read. `scan` must be the scan the cleanup was planned on.
///
/// Every item that was deleted or moved to the Trash leaves the tree with its whole subtree,
/// and its sizes are subtracted from every ancestor up to the root. Items that were skipped
/// or not executed stay as they are. The result has the shape the scanner produces (ids are
/// positions, parents come before their children, siblings keep their order), so the rest of
/// the system takes it like any scan. `scanned_at`, `complete` and `from_saved` carry over:
/// everything that was not removed is still as old as the scan. Errors about paths inside a
/// removed subtree are dropped.
///
/// `None` means a fresh scan is required, because the state of the disk cannot be known
/// without looking: the report is a dry run, an item failed (it may be partly removed), or a
/// removed item is not a node of this tree below its root with the identity the report
/// names. Nothing is guessed in those cases, and `scan` is never changed.
///
/// Files with several hard links follow the scanner's rule, so the result is what a walk of
/// the disk reports: a name inside a removed subtree leaves the file's entry in
/// `FileTree::hard_links`, and when it was the name that carried the file's bytes, the
/// remaining name with the smallest id takes them over, in its own node and in every
/// ancestor. The file's link count goes down by its deleted names; a name moved to the Trash
/// is still a link, so it does not. A file left with a single link leaves the table.
///
/// Known inaccuracies, until the next scan that walks the disk:
/// - Items moved to the Trash leave the tree. When the Trash folder itself is inside the
///   scanned root, a walk of the disk would find them there; the updated scan does not.
/// - A directory that lost a child keeps the modification time and the own block count the
///   scan saw.
///
/// One pass over the tree: time and extra memory are linear in its size, whatever the number
/// of removed items.
pub fn scan_after_cleanup(scan: &Scan, report: &CleanupReport) -> Option<Scan> {
    if report.dry_run {
        return None;
    }
    let tree = &scan.tree;
    let count = tree.nodes.len();
    // How each node leaves the tree; `STAYS` for the others. Filled for the reported items
    // here and for everything below them in the pass that follows.
    const STAYS: u8 = 0;
    const DELETED: u8 = 1;
    const TRASHED: u8 = 2;
    let mut leaves = vec![STAYS; count];
    let mut removed_paths = Vec::new();
    for (item, outcome) in &report.results {
        match outcome {
            ItemOutcome::Failed(_) => return None,
            ItemOutcome::Deleted | ItemOutcome::Trashed => {
                let id = tree.find(&item.path)?;
                let known = tree.node(id).identity;
                let same = item.identity.is_none() || known.is_none() || item.identity == known;
                if id == tree.root_id || !same {
                    return None;
                }
                let deleted = matches!(outcome, ItemOutcome::Deleted);
                leaves[id as usize] = if deleted { DELETED } else { TRASHED };
                removed_paths.push(item.path.as_path());
            }
            ItemOutcome::Skipped(_)
            | ItemOutcome::NotExecuted(_)
            | ItemOutcome::WouldDelete
            | ItemOutcome::WouldTrash => {}
        }
    }

    // New id of every node that stays; `GONE` for a removed item and everything below it.
    const GONE: NodeId = NodeId::MAX;
    let mut new_id = vec![GONE; count];
    // The removed items that are not inside another removed item.
    let mut tops = Vec::new();
    let mut kept: usize = 0;
    for (index, node) in tree.nodes.iter().enumerate() {
        let inherited = match node.parent_id {
            // A parent that does not come first is not the scanner's shape.
            Some(parent) if parent as usize >= index => return None,
            Some(parent) => leaves[parent as usize],
            None => STAYS,
        };
        if inherited != STAYS {
            // Inside a removed item. An item of its own keeps its own outcome.
            if leaves[index] == STAYS {
                leaves[index] = inherited;
            }
            continue;
        }
        if leaves[index] != STAYS {
            tops.push(index);
            continue;
        }
        new_id[index] = kept as NodeId;
        kept += 1;
    }

    let mut nodes: Vec<FileNode> = Vec::with_capacity(kept);
    let mut children_index = Vec::with_capacity(kept);
    for (index, node) in tree.nodes.iter().enumerate() {
        if new_id[index] == GONE {
            continue;
        }
        let mut node = node.clone();
        node.id = new_id[index];
        node.parent_id = node.parent_id.map(|parent| new_id[parent as usize]);
        nodes.push(node);
        let children = tree.children_index.get(index)?;
        children_index.push(
            children
                .iter()
                .map(|&child| new_id[child as usize])
                .filter(|&child| child != GONE)
                .collect(),
        );
    }
    for top in tops {
        let gone = &tree.nodes[top];
        let mut ancestor = gone.parent_id;
        while let Some(old) = ancestor {
            let node = &mut nodes[new_id[old as usize] as usize];
            // Totals that do not hold their own parts are not something to guess from.
            node.logical_size = node.logical_size.checked_sub(gone.logical_size)?;
            node.allocated_size = node.allocated_size.checked_sub(gone.allocated_size)?;
            ancestor = tree.nodes[old as usize].parent_id;
        }
    }

    // Hard links: the names that stay, and for a file that lost its carrying name the bytes
    // move to the first name that stays.
    let mut files: Vec<(u64, usize, usize)> = Vec::new();
    let mut names: Vec<NodeId> = Vec::new();
    for file in tree.hard_links.iter() {
        let start = names.len();
        let mut deleted = 0;
        for &name in file.names {
            match new_id.get(name as usize).copied()? {
                GONE if leaves[name as usize] == DELETED => deleted += 1,
                GONE => {}
                kept => names.push(kept),
            }
        }
        let staying = names.len() - start;
        if staying == 0 {
            continue;
        }
        let carrier = file.names[0] as usize;
        if new_id[carrier] == GONE {
            let (logical, allocated) = {
                let was = &tree.nodes[carrier];
                (was.logical_size, was.allocated_size)
            };
            let mut heir = Some(names[start]);
            while let Some(id) = heir {
                let node = &mut nodes[id as usize];
                node.logical_size = node.logical_size.checked_add(logical)?;
                node.allocated_size = node.allocated_size.checked_add(allocated)?;
                heir = node.parent_id;
            }
        }
        let link_count = file.link_count.saturating_sub(deleted).max(staying as u64);
        if link_count < 2 {
            names.truncate(start);
        } else {
            files.push((link_count, start, staying));
        }
    }
    // A file whose bytes moved may have a first name that is out of order now.
    files.sort_by_key(|&(_, start, _)| names[start]);
    let mut hard_links = HardLinks::default();
    for (link_count, start, staying) in files {
        hard_links.push(link_count, &names[start..start + staying]);
    }

    let errors = scan.errors.iter().filter(|error| {
        let inside = |removed: &&Path| error.path.starts_with(removed);
        !removed_paths.iter().any(inside)
    });
    Some(Scan {
        tree: FileTree {
            nodes,
            root_id: new_id[tree.root_id as usize],
            root_path: tree.root_path.clone(),
            children_index,
            hard_links,
        },
        errors: errors.cloned().collect(),
        complete: scan.complete,
        scanned_at: scan.scanned_at,
        from_saved: scan.from_saved,
        cache_error: None,
    })
}

/// What both clients call after a real cleanup: [`scan_after_cleanup`], and the result is
/// saved as the saved scan of its root, which the cleanup run forgot when it started. A
/// failed save is reported in `cache_error`, like the one of a scan; the updated scan is
/// still returned. `None`, with nothing saved, when a fresh scan is required.
pub fn save_scan_after_cleanup(
    paths: &DataPaths,
    scan: &Scan,
    report: &CleanupReport,
) -> Option<Scan> {
    Some(save(paths, scan_after_cleanup(scan, report)?))
}

/// Call with the report of every cleanup. After a real run the saved scan of `root` describes
/// the disk before the cleanup, so it is removed; a dry run keeps it. Returns a message when
/// the removal failed.
pub fn forget_saved_scan_after(
    report: &CleanupReport,
    paths: &DataPaths,
    root: &Path,
) -> Option<String> {
    if report.dry_run {
        return None;
    }
    forget_saved_scan(paths, root)
}

/// Removes the saved scan of `root`; nothing saved is not an error. For a client that runs
/// the real cleanup somewhere it cannot watch: called before the run starts, a run that is
/// cut short cannot leave a saved scan that describes the disk before it. Returns a message
/// when the removal failed.
pub fn forget_saved_scan(paths: &DataPaths, root: &Path) -> Option<String> {
    scan_cache::remove(&paths.scan_cache_dir, root)
        .err()
        .map(|err| format!("Could not delete the saved scan: {err}"))
}

/// Housekeeping of the saved scans: deletes those whose scanned directory no longer exists,
/// those of another format version and temp files an interrupted save left behind. Returns
/// how many files were deleted; a failure counts as none, because nothing depends on this.
/// Only the configured directory is touched. Not to be called while this process may be
/// saving a scan: call it before the first scan can start.
pub fn prune_saved_scans(paths: &DataPaths) -> usize {
    scan_cache::prune(&paths.scan_cache_dir).unwrap_or(0)
}

#[cfg(test)]
mod after_cleanup_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    use std::path::PathBuf;

    use tempfile::TempDir;

    use crate::app::rules::Rules;
    use crate::app::selection::{Filter, select};
    use crate::cleaner::{self, RunMode};
    use crate::model::{Disposal, FileIdentity, ItemOutcome, JunkCandidate};
    use crate::platform::{DiskUsage, Platform, PlatformError};

    const CACHE_A: &str = "Library/Caches/com.example.a";
    const CACHE_B: &str = "Library/Caches/com.example.b";
    const DRY: RunMode = RunMode::DryRun(Disposal::Trash);
    const REAL: RunMode = RunMode::Real(Disposal::Trash);

    /// Moves "trashed" items into a tempdir and remembers them. Never the real Trash.
    struct FakePlatform {
        trash: PathBuf,
        trashed: RefCell<Vec<PathBuf>>,
    }

    impl Platform for FakePlatform {
        fn disk_usage(&self, _path: &Path) -> Result<DiskUsage, PlatformError> {
            Ok(DiskUsage {
                total_bytes: 1_000_000_000,
                free_bytes: 400_000_000,
                available_bytes: 300_000_000,
            })
        }

        fn file_identity(&self, path: &Path) -> Result<FileIdentity, PlatformError> {
            let meta = fs::symlink_metadata(path).map_err(|source| PlatformError::Io {
                path: path.to_path_buf(),
                source,
            })?;
            Ok(FileIdentity {
                device_id: meta.dev(),
                inode: meta.ino(),
            })
        }

        fn move_to_trash(&self, path: &Path) -> Result<(), PlatformError> {
            let n = self.trashed.borrow().len();
            let name = path.file_name().unwrap().to_string_lossy();
            fs::rename(path, self.trash.join(format!("{n}-{name}"))).map_err(|source| {
                PlatformError::Io {
                    path: path.to_path_buf(),
                    source,
                }
            })?;
            self.trashed.borrow_mut().push(path.to_path_buf());
            Ok(())
        }

        fn delete_permanently(&self, _path: &Path) -> Result<(), PlatformError> {
            unimplemented!("these tests move to the fake Trash")
        }

        fn reveal_in_file_manager(&self, _path: &Path) -> Result<(), PlatformError> {
            Ok(())
        }
    }

    /// Fake home, fake Trash and the app's data directory, each in a tempdir.
    struct Env {
        home: TempDir,
        side: TempDir,
        paths: DataPaths,
        platform: FakePlatform,
    }

    impl Env {
        fn new() -> Env {
            let home = TempDir::new().unwrap();
            for dir in [CACHE_A, CACHE_B] {
                fs::create_dir_all(home.path().join(dir)).unwrap();
                fs::write(home.path().join(dir).join("data.bin"), vec![7u8; 4096]).unwrap();
            }
            let side = TempDir::new().unwrap();
            let trash = side.path().join("trash");
            fs::create_dir(&trash).unwrap();
            let paths = DataPaths {
                history_db: side.path().join("history.db"),
                rules_file: side.path().join("rules.local.toml"),
                scan_cache_dir: side.path().join("scan-cache"),
            };
            Env {
                home,
                side,
                paths,
                platform: FakePlatform {
                    trash,
                    trashed: RefCell::new(Vec::new()),
                },
            }
        }

        fn home(&self) -> &Path {
            self.home.path()
        }

        fn scan(&self, source: ScanSource) -> Option<Scan> {
            self.scan_root(self.home(), source, &AtomicBool::new(false))
        }

        fn scan_root(&self, root: &Path, source: ScanSource, cancel: &AtomicBool) -> Option<Scan> {
            scan(
                &self.paths,
                root,
                source,
                &ScanOptions::default(),
                cancel,
                &mut |_| {},
            )
        }

        fn is_saved(&self) -> bool {
            load_saved_scan(&self.paths, self.home()).is_some()
        }

        fn later_file(&self) -> PathBuf {
            self.home().join(CACHE_A).join("later.bin")
        }

        /// Every candidate of `scan` that may be cleaned.
        fn cleanable(&self, scan: &Scan) -> Vec<JunkCandidate> {
            let candidates = Rules::load(&self.paths.rules_file).detect(&scan.tree, self.home());
            let filter = Filter {
                include_not_regenerable: true,
                ..Filter::listing()
            };
            let selection = select(&candidates, &filter);
            selection
                .selected
                .iter()
                .map(|&ix| candidates[ix].clone())
                .collect()
        }
    }

    #[test]
    fn nothing_is_saved_before_the_first_scan() {
        let env = Env::new();
        assert!(load_saved_scan(&env.paths, env.home()).is_none());
        assert!(!env.paths.scan_cache_dir.exists());
    }

    #[test]
    fn finished_scan_is_saved_and_served_without_touching_the_disk() {
        let env = Env::new();
        let fresh = env.scan(ScanSource::Fresh).unwrap();
        assert!(!fresh.from_saved);
        assert_eq!(fresh.cache_error, None);
        assert!(fresh.complete);
        assert!(fresh.tree.find(&env.home().join(CACHE_A)).is_some());

        // The files change after the scan. `PreferSaved` returns the saved scan: the new file
        // is not in it, and no progress is reported because nothing is walked.
        fs::write(env.later_file(), b"new").unwrap();
        let mut progress = 0;
        let saved = scan(
            &env.paths,
            env.home(),
            ScanSource::PreferSaved,
            &ScanOptions::default(),
            &AtomicBool::new(false),
            &mut |_| progress += 1,
        )
        .unwrap();
        assert_eq!(progress, 0);
        assert!(saved.from_saved);
        assert_eq!(saved.cache_error, None);
        assert_eq!(saved.scanned_at, fresh.scanned_at);
        assert_eq!(saved.tree, fresh.tree);
        assert_eq!(saved.errors, fresh.errors);
        assert_eq!(saved.complete, fresh.complete);
        assert!(saved.tree.find(&env.later_file()).is_none());
        assert_eq!(load_saved_scan(&env.paths, env.home()), Some(saved));
    }

    #[test]
    fn prefer_saved_scans_when_nothing_is_saved_and_saves_the_result() {
        let env = Env::new();
        let first = env.scan(ScanSource::PreferSaved).unwrap();
        assert!(!first.from_saved);
        assert!(env.is_saved());

        // Each root has its own saved scan.
        let library = env.home().join("Library");
        assert!(load_saved_scan(&env.paths, &library).is_none());
        let other = env
            .scan_root(&library, ScanSource::PreferSaved, &AtomicBool::new(false))
            .unwrap();
        assert!(!other.from_saved);
        assert_eq!(other.tree.root_path, library);
        assert!(env.scan(ScanSource::PreferSaved).unwrap().from_saved);
    }

    #[test]
    fn cancelled_scan_is_not_returned_and_not_saved() {
        let env = Env::new();
        let cancel = AtomicBool::new(true);
        assert_eq!(env.scan_root(env.home(), ScanSource::Fresh, &cancel), None);
        assert!(!env.is_saved());

        // A cancelled rescan leaves the earlier saved scan alone.
        let fresh = env.scan(ScanSource::Fresh).unwrap();
        fs::write(env.later_file(), b"new").unwrap();
        assert_eq!(env.scan_root(env.home(), ScanSource::Fresh, &cancel), None);
        assert_eq!(
            load_saved_scan(&env.paths, env.home()).unwrap().tree,
            fresh.tree
        );
    }

    #[test]
    fn fresh_scan_overwrites_the_saved_scan() {
        let env = Env::new();
        let first = env.scan(ScanSource::Fresh).unwrap();
        fs::write(env.later_file(), b"new").unwrap();
        let rescanned = env.scan(ScanSource::Fresh).unwrap();
        assert!(!rescanned.from_saved);
        assert_ne!(rescanned.tree, first.tree);

        let saved = load_saved_scan(&env.paths, env.home()).unwrap();
        assert_eq!(saved.tree, rescanned.tree);
        assert!(saved.tree.find(&env.later_file()).is_some());
        assert_eq!(fs::read_dir(&env.paths.scan_cache_dir).unwrap().count(), 1);
    }

    #[test]
    fn failed_save_is_reported_and_the_scan_is_still_returned() {
        let env = Env::new();
        // A file where the cache directory should be.
        fs::write(&env.paths.scan_cache_dir, b"in the way").unwrap();
        let scan = env.scan(ScanSource::Fresh).unwrap();
        let error = scan.cache_error.expect("the failed save is reported");
        assert!(error.starts_with("Could not save this scan"), "{error}");
        assert!(scan.tree.find(&env.home().join(CACHE_A)).is_some());
        assert!(!scan.from_saved);
    }

    #[test]
    fn dry_run_keeps_the_saved_scan_and_a_real_cleanup_removes_it() {
        let env = Env::new();
        let scan = env.scan(ScanSource::Fresh).unwrap();
        let selected = env.cleanable(&scan);
        assert_eq!(selected.len(), 2);
        let plan = cleaner::plan(&scan.tree, &selected);

        let dry = cleaner::execute(
            &plan,
            &env.platform,
            env.home(),
            env.home(),
            DRY,
            &mut |_| {},
        );
        assert!(dry.dry_run);
        assert_eq!(forget_saved_scan_after(&dry, &env.paths, env.home()), None);
        assert!(env.is_saved());

        let real = cleaner::execute(
            &plan,
            &env.platform,
            env.home(),
            env.home(),
            REAL,
            &mut |_| {},
        );
        assert!(!real.dry_run);
        assert_eq!(env.platform.trashed.borrow().len(), 2);
        assert_eq!(forget_saved_scan_after(&real, &env.paths, env.home()), None);
        assert!(!env.is_saved());
        // Nothing left to remove is not an error, and the next request scans again.
        assert_eq!(forget_saved_scan_after(&real, &env.paths, env.home()), None);
        let next = env.scan(ScanSource::PreferSaved).unwrap();
        assert!(!next.from_saved);
        assert!(next.tree.find(&env.home().join(CACHE_A)).is_none());
    }

    #[test]
    fn saved_scan_can_be_forgotten_before_a_cleanup_starts() {
        let env = Env::new();
        // Nothing saved is not an error.
        assert_eq!(forget_saved_scan(&env.paths, env.home()), None);

        env.scan(ScanSource::Fresh).unwrap();
        let library = env.home().join("Library");
        env.scan_root(&library, ScanSource::Fresh, &AtomicBool::new(false))
            .unwrap();
        let file = scan_cache::file_path(&env.paths.scan_cache_dir, env.home());
        assert!(file.is_file());

        assert_eq!(forget_saved_scan(&env.paths, env.home()), None);
        assert!(!file.exists());
        assert!(!env.is_saved());
        // Only the scan of that root is forgotten.
        assert!(load_saved_scan(&env.paths, &library).is_some());
        assert!(!env.scan(ScanSource::PreferSaved).unwrap().from_saved);

        // A failed removal is reported in the same words as after a cleanup.
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        let error = forget_saved_scan(&env.paths, env.home()).unwrap();
        assert!(
            error.starts_with("Could not delete the saved scan"),
            "{error}"
        );
    }

    #[test]
    fn pruning_removes_only_what_is_no_longer_needed() {
        let env = Env::new();
        // No cache directory yet: nothing to do, and it is not created.
        assert_eq!(prune_saved_scans(&env.paths), 0);
        assert!(!env.paths.scan_cache_dir.exists());

        env.scan(ScanSource::Fresh).unwrap();
        let gone = env.side.path().join("scanned-then-deleted");
        fs::create_dir(&gone).unwrap();
        fs::write(gone.join("file"), b"x").unwrap();
        env.scan_root(&gone, ScanSource::Fresh, &AtomicBool::new(false))
            .unwrap();
        // Something else in the directory is none of its business.
        let stranger = env.paths.scan_cache_dir.join("notes.txt");
        fs::write(&stranger, b"keep").unwrap();
        assert_eq!(prune_saved_scans(&env.paths), 0);

        fs::remove_dir_all(&gone).unwrap();
        assert_eq!(prune_saved_scans(&env.paths), 1);
        assert!(load_saved_scan(&env.paths, &gone).is_none());
        assert!(env.is_saved());
        assert!(stranger.exists());
        assert_eq!(prune_saved_scans(&env.paths), 0);

        // A cache directory that cannot be listed counts as nothing pruned.
        let broken = DataPaths {
            scan_cache_dir: stranger,
            ..env.paths.clone()
        };
        assert_eq!(prune_saved_scans(&broken), 0);
    }

    #[test]
    fn failed_removal_is_reported() {
        let env = Env::new();
        let scan = env.scan(ScanSource::Fresh).unwrap();
        let plan = cleaner::plan(&scan.tree, &env.cleanable(&scan));
        let real = cleaner::execute(
            &plan,
            &env.platform,
            env.home(),
            env.home(),
            REAL,
            &mut |_| {},
        );

        // A directory where the saved scan was: it cannot be removed as a file.
        let file = scan_cache::file_path(&env.paths.scan_cache_dir, env.home());
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        let error = forget_saved_scan_after(&real, &env.paths, env.home())
            .expect("the failed removal is reported");
        assert!(
            error.starts_with("Could not delete the saved scan"),
            "{error}"
        );
    }

    #[test]
    fn cleaning_from_a_saved_scan_skips_what_changed_since() {
        let env = Env::new();
        env.scan(ScanSource::Fresh).unwrap();
        // After the scan was saved, one cache folder is replaced by a different one.
        let replaced = env.home().join(CACHE_A);
        fs::rename(&replaced, env.side.path().join("moved-away")).unwrap();
        fs::create_dir(&replaced).unwrap();
        fs::write(replaced.join("precious"), b"not what was scanned").unwrap();

        let saved = env.scan(ScanSource::PreferSaved).unwrap();
        assert!(saved.from_saved);
        let plan = cleaner::plan(&saved.tree, &env.cleanable(&saved));
        let report = cleaner::execute(
            &plan,
            &env.platform,
            env.home(),
            env.home(),
            REAL,
            &mut |_| {},
        );

        // Revalidation saw another inode and skipped the replaced folder.
        assert!(replaced.join("precious").exists());
        let outcome = report
            .results
            .iter()
            .find(|(item, _)| item.path == replaced);
        assert!(
            matches!(outcome, Some((_, ItemOutcome::Skipped(_)))),
            "{outcome:?}"
        );
        // The rest of the saved selection was still cleaned.
        assert_eq!(*env.platform.trashed.borrow(), [env.home().join(CACHE_B)]);
        assert_eq!(
            forget_saved_scan_after(&report, &env.paths, env.home()),
            None
        );
        assert!(!env.is_saved());
    }
}
