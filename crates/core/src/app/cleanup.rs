//! One cleanup run from start to end, the same for both clients: forget the saved scan,
//! execute the plan, record it in the history, and say how much space was freed. What the
//! scan is after the run is `scan::save_scan_after_cleanup`.

use std::path::Path;

use super::paths::DataPaths;
use super::scan::forget_saved_scan;
use crate::cleaner::{self, RunMode};
use crate::model::{CleanupPlan, CleanupProgress, CleanupReport, ItemOutcome};
use crate::platform::Platform;
use crate::storage::History;

/// A number of items and the sum of their sizes, as estimated in the plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Tally {
    pub items: usize,
    pub bytes: u64,
}

/// A report counted by outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Summary {
    /// Every item of the plan.
    pub selected: Tally,
    /// Deleted permanently; in a dry run, what would be. After a real run these bytes are
    /// freed.
    pub deleted: Tally,
    /// Moved to the Trash; in a dry run, what would be. These bytes are freed only when the
    /// Trash is emptied.
    pub trashed: Tally,
    pub skipped: usize,
    pub failed: usize,
    pub not_executed: usize,
}

pub fn summarize(report: &CleanupReport) -> Summary {
    let mut summary = Summary::default();
    for (item, outcome) in &report.results {
        summary.selected.items += 1;
        summary.selected.bytes += item.bytes;
        let tally = match outcome {
            ItemOutcome::Deleted | ItemOutcome::WouldDelete => &mut summary.deleted,
            ItemOutcome::Trashed | ItemOutcome::WouldTrash => &mut summary.trashed,
            ItemOutcome::Skipped(_) => {
                summary.skipped += 1;
                continue;
            }
            ItemOutcome::Failed(_) => {
                summary.failed += 1;
                continue;
            }
            ItemOutcome::NotExecuted(_) => {
                summary.not_executed += 1;
                continue;
            }
        };
        tally.items += 1;
        tally.bytes += item.bytes;
    }
    summary
}

/// What [`run_cleanup`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupRun {
    pub report: CleanupReport,
    pub summary: Summary,
    /// Available bytes on the volume of the root after the run minus before it. An
    /// observation: other processes and snapshots move it too. `None` for a dry run and when
    /// the volume could not be read.
    pub available_change: Option<i128>,
    /// Set when the run could not be written to the history. The run itself stands.
    pub history_error: Option<String>,
    /// Set when the saved scan of the root could not be removed. The run itself stands.
    pub saved_scan_error: Option<String>,
}

impl CleanupRun {
    /// Bytes this run freed: what a real run deleted permanently. Nothing for a dry run, and
    /// nothing for what went to the Trash.
    pub fn freed_bytes(&self) -> u64 {
        match self.report.dry_run {
            true => 0,
            false => self.summary.deleted.bytes,
        }
    }
}

/// Runs `plan` under `root`, the directory that was scanned, and records the run in the
/// history. A real run first removes the saved scan of `root`, which describes the disk
/// before the cleanup, so a run that is cut short cannot leave it behind; a dry run keeps it.
/// `on_progress` is `cleaner::execute`'s.
pub fn run_cleanup(
    plan: &CleanupPlan,
    platform: &dyn Platform,
    paths: &DataPaths,
    root: &Path,
    home: &Path,
    mode: RunMode,
    on_progress: &mut dyn FnMut(CleanupProgress),
) -> CleanupRun {
    let real = !mode.is_dry_run();
    let saved_scan_error = real.then(|| forget_saved_scan(paths, root)).flatten();
    let available = || {
        let usage = real.then(|| platform.disk_usage(root).ok()).flatten()?;
        Some(usage.available_bytes as i128)
    };
    let before = available();
    let report = cleaner::execute(plan, platform, root, home, mode, on_progress);
    let after = available();
    let recorded = History::open(&paths.history_db).and_then(|history| history.record(&report));
    CleanupRun {
        summary: summarize(&report),
        report,
        available_change: before.zip(after).map(|(before, after)| after - before),
        history_error: recorded.err().map(|err| err.to_string()),
        saved_scan_error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicBool;

    use tempfile::TempDir;

    use crate::app::rules::Rules;
    use crate::app::scan::{Scan, ScanSource, load_saved_scan, save_scan_after_cleanup, scan};
    use crate::app::selection::{Filter, select};
    use crate::model::{Disposal, FileIdentity};
    use crate::platform::{DiskUsage, PlatformError};
    use crate::scanner::ScanOptions;

    const CACHE_A: &str = "Library/Caches/com.example.a";
    const CACHE_B: &str = "Library/Caches/com.example.b";

    /// Deletes and "trashes" only inside the fake home it was made for.
    struct FakePlatform {
        home: PathBuf,
        trash: PathBuf,
        deleted: RefCell<Vec<PathBuf>>,
        trashed: RefCell<Vec<PathBuf>>,
        available: Cell<u64>,
        /// Every removal fails, as for items that are locked.
        fail: Cell<bool>,
    }

    impl FakePlatform {
        fn io(path: &Path, source: std::io::Error) -> PlatformError {
            PlatformError::Io {
                path: path.to_path_buf(),
                source,
            }
        }

        fn guard(&self, path: &Path) {
            assert!(
                path.starts_with(&self.home) && path != self.home,
                "{path:?} is outside the test's tempdir"
            );
        }
    }

    impl Platform for FakePlatform {
        fn disk_usage(&self, _path: &Path) -> Result<DiskUsage, PlatformError> {
            Ok(DiskUsage {
                total_bytes: 1_000_000_000,
                free_bytes: self.available.get(),
                available_bytes: self.available.get(),
            })
        }

        fn file_identity(&self, path: &Path) -> Result<FileIdentity, PlatformError> {
            let meta = fs::symlink_metadata(path).map_err(|err| Self::io(path, err))?;
            Ok(FileIdentity {
                device_id: meta.dev(),
                inode: meta.ino(),
            })
        }

        fn move_to_trash(&self, path: &Path) -> Result<(), PlatformError> {
            self.guard(path);
            let n = self.trashed.borrow().len();
            fs::rename(path, self.trash.join(n.to_string())).map_err(|err| Self::io(path, err))?;
            self.trashed.borrow_mut().push(path.to_path_buf());
            Ok(())
        }

        fn delete_permanently(&self, path: &Path) -> Result<(), PlatformError> {
            self.guard(path);
            if self.fail.get() {
                return Err(Self::io(path, std::io::Error::other("refused by the test")));
            }
            fs::remove_dir_all(path).map_err(|err| Self::io(path, err))?;
            self.deleted.borrow_mut().push(path.to_path_buf());
            self.available.set(self.available.get() + 1000);
            Ok(())
        }

        fn reveal_in_file_manager(&self, _path: &Path) -> Result<(), PlatformError> {
            Ok(())
        }
    }

    struct Env {
        home: TempDir,
        _side: TempDir,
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
            Env {
                paths: DataPaths {
                    history_db: side.path().join("history.db"),
                    rules_file: side.path().join("rules.local.toml"),
                    scan_cache_dir: side.path().join("scan-cache"),
                },
                platform: FakePlatform {
                    home: home.path().to_path_buf(),
                    trash,
                    deleted: RefCell::new(Vec::new()),
                    trashed: RefCell::new(Vec::new()),
                    available: Cell::new(300_000_000),
                    fail: Cell::new(false),
                },
                home,
                _side: side,
            }
        }

        fn home(&self) -> &Path {
            self.home.path()
        }

        fn scan(&self) -> Scan {
            let none = AtomicBool::new(false);
            let opts = ScanOptions::default();
            scan(
                &self.paths,
                self.home(),
                ScanSource::Fresh,
                &opts,
                &none,
                &mut |_| {},
            )
            .unwrap()
        }

        /// A plan for the two cache folders, from a scan that is saved.
        fn plan(&self) -> CleanupPlan {
            let scan = self.scan();
            let candidates = Rules::load(&self.paths.rules_file).detect(&scan.tree, self.home());
            let selection = select(&candidates, &Filter::default_for_clean());
            let picked: Vec<_> = selection
                .selected
                .iter()
                .map(|&ix| candidates[ix].clone())
                .collect();
            let plan = cleaner::plan(&scan.tree, &picked);
            assert_eq!(plan.items.len(), 2);
            plan
        }

        fn run(&self, plan: &CleanupPlan, mode: RunMode) -> CleanupRun {
            let (root, home) = (self.home(), self.home());
            run_cleanup(
                plan,
                &self.platform,
                &self.paths,
                root,
                home,
                mode,
                &mut |_| {},
            )
        }

        fn is_saved(&self) -> bool {
            load_saved_scan(&self.paths, self.home()).is_some()
        }

        fn history(&self) -> Vec<crate::storage::HistoryEntry> {
            History::open(&self.paths.history_db)
                .unwrap()
                .list()
                .unwrap()
        }
    }

    #[test]
    fn app_default_disposal_is_permanent_deletion() {
        assert_eq!(Disposal::default(), Disposal::Delete);
    }

    #[test]
    fn app_real_run_deletes_records_and_forgets_the_saved_scan() {
        let env = Env::new();
        let plan = env.plan();
        let bytes: u64 = plan.items.iter().map(|item| item.bytes).sum();
        assert!(env.is_saved() && bytes > 0);

        let run = env.run(&plan, RunMode::Real(Disposal::Delete));

        assert!(!run.report.dry_run);
        assert_eq!(run.report.disposal, Disposal::Delete);
        assert_eq!(env.platform.deleted.borrow().len(), 2);
        assert!(env.platform.trashed.borrow().is_empty());
        for dir in [CACHE_A, CACHE_B] {
            assert!(!env.home().join(dir).exists());
        }
        let both = Tally { items: 2, bytes };
        assert_eq!(run.summary.selected, both);
        assert_eq!(run.summary.deleted, both);
        assert_eq!(run.summary.trashed, Tally::default());
        assert_eq!(run.freed_bytes(), bytes);
        assert_eq!(run.available_change, Some(2000));
        assert_eq!((run.history_error, run.saved_scan_error), (None, None));
        assert!(!env.is_saved());
        let history = env.history();
        assert_eq!(history.len(), 2);
        for entry in history {
            assert_eq!(entry.outcome, ItemOutcome::Deleted);
            assert_eq!((entry.disposal, entry.dry_run), (Disposal::Delete, false));
        }
    }

    /// The scan the plan was made on, the real run, then the scan after it: saved again, and
    /// the same as a walk of what the run left on disk.
    #[test]
    fn app_scan_after_a_real_run_is_saved_and_matches_the_disk() {
        for (disposal, outcome) in [
            (Disposal::Delete, ItemOutcome::Deleted),
            (Disposal::Trash, ItemOutcome::Trashed),
        ] {
            let env = Env::new();
            let before = env.scan();
            let plan = env.plan();
            let run = env.run(&plan, RunMode::Real(disposal));
            assert!(run.report.results.iter().all(|(_, o)| *o == outcome));
            assert!(!env.is_saved());

            let after = save_scan_after_cleanup(&env.paths, &before, &run.report).unwrap();

            assert_eq!(after.cache_error, None);
            assert_eq!(after.scanned_at, before.scanned_at);
            for dir in [CACHE_A, CACHE_B] {
                assert!(before.tree.find(&env.home().join(dir)).is_some());
                assert_eq!(after.tree.find(&env.home().join(dir)), None);
            }
            let saved = load_saved_scan(&env.paths, env.home()).expect("saved again");
            assert_eq!(saved.tree, after.tree);
            // A walk of the disk sees the same tree; only the time of the folder that lost
            // its children differs.
            let walked = env.scan().tree;
            assert_eq!(walked.node_count(), after.tree.node_count());
            for (ours, theirs) in after.tree.nodes().zip(walked.nodes()) {
                assert_eq!(
                    (
                        ours.id(),
                        ours.parent_id(),
                        ours.name(),
                        ours.kind(),
                        ours.identity()
                    ),
                    (
                        theirs.id(),
                        theirs.parent_id(),
                        theirs.name(),
                        theirs.kind(),
                        theirs.identity()
                    )
                );
                assert_eq!(
                    (ours.logical_size(), ours.allocated_size()),
                    (theirs.logical_size(), theirs.allocated_size())
                );
            }
            for node in walked.nodes() {
                assert_eq!(walked.children(node.id()), after.tree.children(node.id()));
            }
        }
    }

    /// An item the platform could not remove: its state is unknown, so nothing is saved.
    #[test]
    fn app_scan_after_a_run_with_a_failed_item_requires_a_fresh_scan() {
        let env = Env::new();
        let before = env.scan();
        let plan = env.plan();
        env.platform.fail.set(true);
        let run = env.run(&plan, RunMode::Real(Disposal::Delete));
        assert_eq!(run.summary.failed, 2);
        assert_eq!(
            save_scan_after_cleanup(&env.paths, &before, &run.report),
            None
        );
        assert!(!env.is_saved());
        // Nor after a dry run, which leaves the saved scan of the plan's scan alone.
        let env = Env::new();
        let before = env.scan();
        let dry = env.run(&env.plan(), RunMode::DryRun(Disposal::Delete));
        assert_eq!(
            save_scan_after_cleanup(&env.paths, &before, &dry.report),
            None
        );
        assert_eq!(
            load_saved_scan(&env.paths, env.home()).unwrap().tree,
            before.tree
        );
    }

    #[test]
    fn app_trash_run_frees_nothing() {
        let env = Env::new();
        let plan = env.plan();
        let bytes: u64 = plan.items.iter().map(|item| item.bytes).sum();

        let run = env.run(&plan, RunMode::Real(Disposal::Trash));

        assert_eq!(run.report.disposal, Disposal::Trash);
        assert_eq!(env.platform.trashed.borrow().len(), 2);
        assert!(env.platform.deleted.borrow().is_empty());
        assert_eq!(run.summary.trashed, Tally { items: 2, bytes });
        assert_eq!(run.summary.deleted, Tally::default());
        assert_eq!(run.freed_bytes(), 0);
        assert_eq!(run.available_change, Some(0));
        assert!(!env.is_saved());
        let history = env.history();
        assert!(
            history
                .iter()
                .all(|entry| entry.disposal == Disposal::Trash)
        );
        assert!(
            history
                .iter()
                .all(|entry| entry.outcome == ItemOutcome::Trashed)
        );
    }

    #[test]
    fn app_dry_run_changes_nothing_keeps_the_saved_scan_and_is_recorded() {
        let env = Env::new();
        let plan = env.plan();
        let bytes: u64 = plan.items.iter().map(|item| item.bytes).sum();

        for (disposal, would) in [
            (Disposal::Delete, ItemOutcome::WouldDelete),
            (Disposal::Trash, ItemOutcome::WouldTrash),
        ] {
            let run = env.run(&plan, RunMode::DryRun(disposal));
            assert!(run.report.dry_run);
            assert_eq!(run.report.disposal, disposal);
            assert!(
                run.report
                    .results
                    .iter()
                    .all(|(_, outcome)| *outcome == would)
            );
            let would_go = Tally { items: 2, bytes };
            match disposal {
                Disposal::Delete => assert_eq!(run.summary.deleted, would_go),
                Disposal::Trash => assert_eq!(run.summary.trashed, would_go),
            }
            assert_eq!(run.freed_bytes(), 0);
            assert_eq!(run.available_change, None);
        }

        assert!(env.platform.deleted.borrow().is_empty());
        assert!(env.platform.trashed.borrow().is_empty());
        assert!(env.home().join(CACHE_A).join("data.bin").exists());
        assert!(env.is_saved());
        let history = env.history();
        assert_eq!(history.len(), 4);
        assert!(history.iter().all(|entry| entry.dry_run));
    }

    #[test]
    fn app_summary_counts_every_outcome_and_frees_only_what_was_deleted() {
        let env = Env::new();
        let plan = env.plan();
        // Replaced after the scan: revalidation skips it.
        let replaced = env.home().join(CACHE_A);
        fs::rename(&replaced, env.home().join("moved-away")).unwrap();
        fs::create_dir(&replaced).unwrap();

        let run = env.run(&plan, RunMode::Real(Disposal::Delete));

        assert_eq!(run.summary.selected.items, 2);
        assert_eq!(run.summary.deleted.items, 1);
        assert_eq!((run.summary.skipped, run.summary.failed), (1, 0));
        let kept = plan
            .items
            .iter()
            .find(|item| item.path == replaced)
            .unwrap();
        assert_eq!(run.freed_bytes(), run.summary.selected.bytes - kept.bytes);
        assert_eq!(*env.platform.deleted.borrow(), [env.home().join(CACHE_B)]);
        assert!(replaced.exists());
    }

    #[test]
    fn app_history_and_saved_scan_failures_are_reported_and_the_run_stands() {
        let mut env = Env::new();
        let plan = env.plan();
        // A directory where the saved scan was, and one where the database should be.
        let saved = crate::storage::scan_cache::file_path(&env.paths.scan_cache_dir, env.home());
        fs::remove_file(&saved).unwrap();
        fs::create_dir(&saved).unwrap();
        env.paths.history_db = env.paths.scan_cache_dir.clone();

        let run = env.run(&plan, RunMode::Real(Disposal::Delete));

        assert_eq!(run.summary.deleted.items, 2);
        let error = run.saved_scan_error.unwrap();
        assert!(
            error.starts_with("Could not delete the saved scan"),
            "{error}"
        );
        assert!(run.history_error.is_some());
    }

    #[test]
    fn app_progress_is_passed_through() {
        let env = Env::new();
        let plan = env.plan();
        let mut seen = Vec::new();
        let (root, home) = (env.home(), env.home());
        let mode = RunMode::Real(Disposal::Delete);
        run_cleanup(
            &plan,
            &env.platform,
            &env.paths,
            root,
            home,
            mode,
            &mut |progress| seen.push((progress.done, progress.total, progress.current)),
        );
        assert_eq!(
            seen,
            [
                (0, 2, Some(plan.items[0].path.clone())),
                (1, 2, Some(plan.items[1].path.clone())),
                (2, 2, None),
            ]
        );
    }
}
