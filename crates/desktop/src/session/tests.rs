use super::*;

use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::AtomicBool;

use shift_out_core::app::{RiskFilter, ScanSource};
use shift_out_core::model::{Disposal, ItemOutcome};
use shift_out_core::storage::History;

use crate::format::result_notice;
use crate::progress;
use shift_out_core::detector::UserRules;
use shift_out_core::model::{
    CleanupStrategy, FileIdentity, JunkCategory, ManagedAction, Regenerability,
};
use shift_out_core::platform::PlatformError;
use shift_out_core::scanner::ScanOptions;
use tempfile::TempDir;

/// Deletes and "trashes" only inside the fake home it was made for, and remembers every call.
/// Never the real Trash, and never a path outside the test's own tempdir: each destructive
/// call asserts that first.
struct FakePlatform {
    /// The fake home, a tempdir. The only place anything may be removed from.
    home: PathBuf,
    trash: PathBuf,
    deleted: RefCell<Vec<PathBuf>>,
    trashed: RefCell<Vec<PathBuf>>,
    /// Paths whose removal fails, as a locked or unwritable item would.
    failing: RefCell<Vec<PathBuf>>,
}

impl FakePlatform {
    fn io(path: &Path, source: std::io::Error) -> PlatformError {
        PlatformError::Io {
            path: path.to_path_buf(),
            source,
        }
    }

    /// Refuses, by panicking, to touch anything that is not strictly inside the fake home.
    fn guard(&self, path: &Path) -> Result<(), PlatformError> {
        assert!(
            path.is_absolute() && path.starts_with(&self.home) && path != self.home,
            "{path:?} is outside the test's tempdir {:?}",
            self.home
        );
        assert!(
            self.home
                .starts_with(std::env::temp_dir().canonicalize().unwrap()),
            "{:?} is not a tempdir",
            self.home
        );
        if self.failing.borrow().iter().any(|failing| failing == path) {
            return Err(Self::io(path, std::io::Error::other("refused by the test")));
        }
        Ok(())
    }

    /// Destructive calls received so far, of either kind.
    fn calls(&self) -> usize {
        self.deleted.borrow().len() + self.trashed.borrow().len()
    }
}

impl Platform for FakePlatform {
    fn disk_usage(&self, _path: &Path) -> Result<DiskUsage, PlatformError> {
        Ok(DiskUsage {
            total_bytes: 1_000_000_000,
            free_bytes: 400_000_000,
            available_bytes: 300_000_000 + 1000 * self.calls() as u64,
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
        self.guard(path)?;
        let n = self.trashed.borrow().len();
        let name = path.file_name().unwrap().to_string_lossy();
        fs::rename(path, self.trash.join(format!("{n}-{name}")))
            .map_err(|err| Self::io(path, err))?;
        self.trashed.borrow_mut().push(path.to_path_buf());
        Ok(())
    }

    fn delete_permanently(&self, path: &Path) -> Result<(), PlatformError> {
        self.guard(path)?;
        let meta = fs::symlink_metadata(path).map_err(|err| Self::io(path, err))?;
        let removed = match meta.is_dir() {
            true => fs::remove_dir_all(path),
            false => fs::remove_file(path),
        };
        removed.map_err(|err| Self::io(path, err))?;
        self.deleted.borrow_mut().push(path.to_path_buf());
        Ok(())
    }

    fn reveal_in_file_manager(&self, _path: &Path) -> Result<(), PlatformError> {
        Ok(())
    }
}

const FILES: &[&str] = &[
    "Library/Caches/com.example.a/data.bin",
    "Library/Caches/com.example.b/sub/blob",
    "Library/Logs/x/app.log",
    "Library/Developer/Xcode/DerivedData/Proj-abc/build.o",
    "Library/Application Support/MobileSync/Backup/device/manifest",
    "Library/Keep/irreplaceable.db",
    ".npm/_cacache/index/entry",
    "code/proj/node_modules/pkg/index.js",
    "code/proj/src/main.rs",
    "Documents/keep.txt",
];

use CleanupStrategy::{InspectOnly, ManagedOperation, Remove};
use Regenerability::{NotRegenerable, Regenerable};
use RiskLevel::{High, Low, Medium, Protected};

/// Hand-built candidates (no built-in rules involved), one per interesting combination.
const CANDIDATES: &[(&str, RiskLevel, CleanupStrategy, Regenerability)] = &[
    ("Library/Caches/com.example.a", Low, Remove, Regenerable),
    ("Library/Caches/com.example.b", Low, Remove, Regenerable),
    ("Library/Logs/x", Medium, Remove, Regenerable),
    (
        "Library/Developer/Xcode/DerivedData",
        Medium,
        Remove,
        Regenerable,
    ),
    ("Library/Keep", Low, Remove, NotRegenerable),
    (
        ".npm/_cacache",
        Medium,
        ManagedOperation(ManagedAction::NpmCacheClean),
        Regenerable,
    ),
    (
        "Library/Application Support/MobileSync/Backup",
        High,
        InspectOnly,
        NotRegenerable,
    ),
    // Combinations no sane rule has, to prove the guards do not rely on the rules:
    ("code/proj/node_modules", High, Remove, Regenerable),
    ("Documents", Protected, Remove, Regenerable),
];

/// Fake home, fake Trash and history db, each in a tempdir.
struct Env {
    home_dir: TempDir,
    side_dir: TempDir,
    platform: FakePlatform,
}

impl Env {
    fn new() -> Env {
        let home_dir = TempDir::new().unwrap();
        let side_dir = TempDir::new().unwrap();
        for (i, file) in FILES.iter().enumerate() {
            let path = home_dir.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, vec![b'x'; 5000 * (i + 1)]).unwrap();
        }
        let trash = side_dir.path().join("trash");
        fs::create_dir(&trash).unwrap();
        Env {
            platform: FakePlatform {
                // /var/folders/... is a symlink on macOS; the real path is used throughout.
                home: home_dir.path().canonicalize().unwrap(),
                trash,
                deleted: RefCell::new(Vec::new()),
                trashed: RefCell::new(Vec::new()),
                failing: RefCell::new(Vec::new()),
            },
            home_dir,
            side_dir,
        }
    }

    fn home(&self) -> PathBuf {
        // /var/folders/... is a symlink on macOS; use the real path throughout.
        self.home_dir.path().canonicalize().unwrap()
    }

    /// The app's data, in the side tempdir. Never the real Application Support.
    fn paths(&self) -> DataPaths {
        let side = self.side_dir.path();
        DataPaths {
            history_db: side.join("history.db"),
            rules_file: side.join("rules.local.toml"),
            scan_cache_dir: side.join("scan-cache"),
        }
    }

    /// Scans the fake home through the core, which also saves the scan in the side tempdir.
    fn scan(&self) -> Scan {
        app::scan(
            &self.paths(),
            &self.home(),
            ScanSource::Fresh,
            &ScanOptions::default(),
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .expect("the scan is not cancelled")
    }

    /// A session over a fresh scan with the hand-built candidates.
    fn session(&self) -> Session {
        let home = self.home();
        let result = self.scan();
        let candidates = CANDIDATES
            .iter()
            // Paths that are gone (after a cleanup) are simply not candidates any more.
            .filter_map(|&(rel, risk, cleanup_strategy, regenerability)| {
                let path = home.join(rel);
                let node_id = result.tree.find(&path)?;
                Some(JunkCandidate {
                    node_id,
                    path,
                    rule_id: format!("test-{rel}"),
                    rule_name: format!("Test rule for {rel}"),
                    category: JunkCategory::Other,
                    risk,
                    reasons: vec!["matched a test rule".into()],
                    side_effect: format!("side effect of {rel}"),
                    regenerability,
                    estimated_reclaimable_bytes: Some(result.tree.node(node_id).allocated_size),
                    cleanup_strategy,
                })
            })
            .collect();
        let rules = Rules::load(&self.rules_path());
        Session::with_candidates(home.clone(), home, self.paths(), result, candidates, rules)
    }

    /// The user's rules file of this env. Outside the fake home, and never the real one.
    fn rules_path(&self) -> PathBuf {
        self.paths().rules_file
    }

    /// A session detected with the real rules and this env's rules file, as the app builds it.
    fn detected(&self) -> Session {
        let home = self.home();
        Session::new(home.clone(), home, self.paths(), self.scan())
    }

    /// The session the app shows at launch: the saved scan, detected with the rules file as
    /// it is now. `None` when nothing is saved.
    fn reopened(&self) -> Option<Session> {
        let home = self.home();
        let saved = app::load_saved_scan(&self.paths(), &home)?;
        Some(Session::new(home.clone(), home, self.paths(), saved))
    }

    fn is_saved(&self) -> bool {
        app::load_saved_scan(&self.paths(), &self.home()).is_some()
    }

    /// Every entry under the fake home with its file contents.
    fn listing(&self) -> Vec<(PathBuf, Option<Vec<u8>>)> {
        fn walk(dir: &Path, root: &Path, acc: &mut Vec<(PathBuf, Option<Vec<u8>>)>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let rel = path.strip_prefix(root).unwrap().to_path_buf();
                if fs::symlink_metadata(&path).unwrap().is_dir() {
                    acc.push((rel, None));
                    walk(&path, root, acc);
                } else {
                    acc.push((rel, Some(fs::read(&path).unwrap())));
                }
            }
        }
        let mut acc = Vec::new();
        walk(&self.home(), &self.home(), &mut acc);
        acc.sort();
        acc
    }

    fn exists(&self, rel: &str) -> bool {
        self.home().join(rel).exists()
    }

    fn history(&self) -> Vec<shift_out_core::storage::HistoryEntry> {
        History::open(&self.paths().history_db)
            .unwrap()
            .list()
            .unwrap()
    }
}

fn index_of(session: &Session, rel: &str) -> usize {
    let path = session.home.join(rel);
    session
        .candidates
        .iter()
        .position(|c| c.path == path)
        .unwrap()
}

fn checked_paths(session: &Session) -> Vec<String> {
    let mut paths: Vec<String> = (0..session.candidates.len())
        .filter(|&i| session.is_checked(i))
        .map(|i| {
            let rel = session.candidates[i]
                .path
                .strip_prefix(&session.home)
                .unwrap();
            rel.to_string_lossy().into_owned()
        })
        .collect();
    paths.sort();
    paths
}

fn checked(session: &Session) -> Vec<usize> {
    (0..session.candidates.len())
        .filter(|&index| session.is_checked(index))
        .collect()
}

const DELETE: RunMode = RunMode::Real(Disposal::Delete);
const TRASH: RunMode = RunMode::Real(Disposal::Trash);

/// The remove button and one run button of the dialog, as the app runs them, on this thread:
/// the dialog, the job, then its result. The session is left in its rescanning stage.
fn run(session: &mut Session, platform: &dyn Platform, mode: RunMode) -> Result<(), String> {
    session.open_confirm()?;
    let job = session.confirm(mode)?;
    assert!(session.finish_removal(job.run(platform, &mut |_| {})));
    Ok(())
}

/// "Delete permanently".
fn confirm(session: &mut Session, platform: &dyn Platform) -> Result<(), String> {
    run(session, platform, DELETE)
}

/// The rescan as the app does it: a new scan, a new session, put in the place of the old.
fn rescan(env: &Env, previous: Session) -> Session {
    env.session().after(previous)
}

fn rule_of(session: &Session, rel: &str) -> String {
    session.candidates[index_of(session, rel)].rule_id.clone()
}

fn outcomes(session: &Session) -> Vec<ItemOutcome> {
    let run = session.last_cleanup().expect("a run has finished");
    run.report.results.iter().map(|(_, o)| o.clone()).collect()
}

#[test]
fn default_checked_set_is_the_core_default_selection() {
    let env = Env::new();
    let session = env.session();

    assert_eq!(
        checked(&session),
        app::select(&session.candidates, &Filter::default_for_clean()).selected
    );
    assert_eq!(
        checked_paths(&session),
        [
            "Library/Caches/com.example.a",
            "Library/Caches/com.example.b"
        ]
    );
    // The filter starts as the listing: every row shown, the opt-in off.
    assert_eq!(*session.filter(), Filter::listing());
}

#[test]
fn not_regenerable_needs_the_switch_and_is_unchecked_when_it_goes_off() {
    let env = Env::new();
    let mut session = env.session();
    let keep = index_of(&session, "Library/Keep");
    let a = index_of(&session, "Library/Caches/com.example.a");

    // Off: not checkable by hand, and the reason is the one the switch lifts.
    assert_eq!(session.cleanability(keep), Err(Exclusion::NotRegenerable));
    assert!(session.is_not_regenerable(&session.candidates[keep].path));
    session.toggle(keep);
    assert!(!session.is_checked(keep));

    // On: checkable. Turning the switch on checks nothing by itself.
    session.set_include_not_regenerable(true);
    assert!(session.filter().include_not_regenerable);
    assert_eq!(session.cleanability(keep), Ok(()));
    assert!(!session.is_checked(keep));
    session.toggle(keep);
    assert!(session.is_checked(keep));
    let (count, _) = session.selection_total();
    assert_eq!(count, 3);

    // Off again: it is unchecked, and nothing else is touched.
    session.set_include_not_regenerable(false);
    assert!(!session.is_checked(keep));
    assert!(session.is_checked(a));
    assert_eq!(session.selection_total().0, 2);
    session.toggle(keep);
    assert!(!session.is_checked(keep));
}

#[test]
fn medium_removable_is_selectable_but_unchecked() {
    let env = Env::new();
    let mut session = env.session();
    let derived = index_of(&session, "Library/Developer/Xcode/DerivedData");

    assert!(!session.is_checked(derived));
    assert_eq!(session.cleanability(derived), Ok(()));
    session.toggle(derived);
    assert!(session.is_checked(derived));
    session.toggle(derived);
    assert!(!session.is_checked(derived));
}

#[test]
fn high_removable_is_checkable_and_flagged_in_the_review() {
    let env = Env::new();
    let mut session = env.session();
    let high = index_of(&session, "code/proj/node_modules");

    assert!(!session.is_checked(high), "never checked by default");
    assert_eq!(session.cleanability(high), Ok(()));

    // Without it the review carries no warning.
    session.review(&env.platform).unwrap();
    let Stage::Review { warnings, .. } = &session.stage else {
        panic!("not in review")
    };
    assert_eq!(*warnings, Warnings::default());
    session.cancel_review();

    session.toggle(high);
    assert!(session.is_checked(high));
    session.review(&env.platform).unwrap();
    let Stage::Review { plan, warnings, .. } = &session.stage else {
        panic!("not in review")
    };
    assert!(warnings.includes_high);
    assert_eq!(warnings.not_regenerable, 0);
    assert!(
        plan.items
            .iter()
            .any(|item| item.path == session.home.join("code/proj/node_modules"))
    );
}

#[test]
fn review_counts_the_items_that_cannot_be_regenerated() {
    let env = Env::new();
    let mut session = env.session();
    session.set_include_not_regenerable(true);
    session.toggle(index_of(&session, "Library/Keep"));

    session.review(&env.platform).unwrap();
    let Stage::Review {
        report, warnings, ..
    } = &session.stage
    else {
        panic!("not in review")
    };
    assert_eq!(
        *warnings,
        Warnings {
            includes_high: false,
            not_regenerable: 1
        }
    );
    // Each such row can be marked; the others are not.
    let marked: Vec<&Path> = report
        .results
        .iter()
        .map(|(item, _)| item.path.as_path())
        .filter(|path| session.is_not_regenerable(path))
        .collect();
    assert_eq!(marked, [session.home.join("Library/Keep")]);
}

#[test]
fn managed_inspect_only_and_protected_can_never_be_selected() {
    let env = Env::new();
    let mut session = env.session();
    let before = session.selection_total();

    for include in [false, true] {
        session.set_include_not_regenerable(include);
        for (rel, reason) in [
            (".npm/_cacache", Exclusion::NotRemovable), // managed
            (
                "Library/Application Support/MobileSync/Backup", // inspect only
                Exclusion::NotRemovable,
            ),
            ("Documents", Exclusion::Protected), // protected, even if removable
        ] {
            let index = index_of(&session, rel);
            assert_eq!(session.cleanability(index), Err(reason), "{rel}");
            assert!(!session.is_checked(index), "{rel} unchecked by default");
            session.toggle(index);
            assert!(
                !session.is_checked(index),
                "{rel} still unchecked after toggle"
            );
        }
        assert_eq!(session.selection_total(), before);
    }

    // Even with the flag forced on, such a candidate does not reach the plan.
    let forced = index_of(&session, "Documents");
    session.checked[forced] = true;
    assert_eq!(session.selection_total(), before);
    session.review(&env.platform).unwrap();
    let Stage::Review { plan, .. } = &session.stage else {
        panic!("not in review")
    };
    assert!(
        plan.items
            .iter()
            .all(|item| item.path != session.home.join("Documents"))
    );
}

#[test]
fn forced_not_regenerable_flag_does_not_reach_the_plan_with_the_switch_off() {
    let env = Env::new();
    let mut session = env.session();
    let keep = index_of(&session, "Library/Keep");
    let before = session.selection_total();

    session.checked[keep] = true;
    assert_eq!(session.selection_total(), before);
    session.review(&env.platform).unwrap();
    let Stage::Review { plan, warnings, .. } = &session.stage else {
        panic!("not in review")
    };
    assert_eq!(plan.items.len(), 2);
    assert_eq!(warnings.not_regenerable, 0);
}

#[test]
fn filter_edits_change_only_the_filter() {
    let env = Env::new();
    let mut session = env.session();
    let before = checked(&session);
    let a = session.candidates[index_of(&session, "Library/Caches/com.example.a")]
        .rule_id
        .clone();
    let b = session.candidates[index_of(&session, "Library/Logs/x")]
        .rule_id
        .clone();

    session.set_min_size(500);
    session.toggle_rule(&a);
    session.toggle_rule(&b);
    assert_eq!(
        *session.filter(),
        Filter {
            risks: RiskFilter::Any,
            min_size: 500,
            rules: vec![a.clone(), b.clone()],
            include_not_regenerable: false,
        }
    );
    session.toggle_rule(&a);
    assert_eq!(session.filter().rules, [b]);
    session.clear_rule_filter();
    assert!(session.filter().rules.is_empty());
    assert_eq!(checked(&session), before);
}

#[test]
fn selection_totals_follow_the_checkboxes() {
    let env = Env::new();
    let mut session = env.session();
    let size = |session: &Session, rel: &str| bytes_of(&session.candidates[index_of(session, rel)]);
    let a = size(&session, "Library/Caches/com.example.a");
    let b = size(&session, "Library/Caches/com.example.b");
    let logs = size(&session, "Library/Logs/x");
    assert!(a > 0 && b > 0 && logs > 0);

    assert_eq!(session.selection_total(), (2, a + b));
    session.toggle(index_of(&session, "Library/Logs/x"));
    assert_eq!(session.selection_total(), (3, a + b + logs));
    session.toggle(index_of(&session, "Library/Caches/com.example.a"));
    assert_eq!(session.selection_total(), (2, b + logs));

    let totals = session.risk_totals();
    assert_eq!(
        totals.map(|(risk, count, _)| (risk, count)),
        [(Low, 3), (Medium, 3), (High, 2), (Protected, 1)]
    );
    let all: u64 = session.candidates.iter().map(bytes_of).sum();
    assert_eq!(totals.iter().map(|(_, _, bytes)| bytes).sum::<u64>(), all);
}

#[test]
fn candidates_are_sorted_largest_first() {
    let env = Env::new();
    let session = env.session();
    assert!(
        session
            .candidates
            .windows(2)
            .all(|pair| bytes_of(&pair[0]) >= bytes_of(&pair[1]))
    );
}

#[test]
fn dry_run_review_changes_nothing_on_disk() {
    let env = Env::new();
    let mut session = env.session();
    let before = env.listing();

    session.review(&env.platform).unwrap();

    assert_eq!(env.listing(), before);
    assert_eq!(env.platform.calls(), 0);
    assert!(!session.is_stale());
    let report = session.report().unwrap();
    assert!(report.dry_run);
    // The review is the dry run of a permanent deletion, the default disposal.
    assert_eq!(report.disposal, Disposal::Delete);
    assert_eq!(report.results.len(), 2);
    assert!(
        report
            .results
            .iter()
            .all(|(_, outcome)| *outcome == ItemOutcome::WouldDelete)
    );
    assert_eq!(session.would_remove().items, 2);
    // The review screen can show each item's side effect.
    for (item, _) in &report.results {
        let effect = session.side_effect_of(&item.path).unwrap();
        assert!(effect.starts_with("side effect of Library/Caches/com.example."));
    }
    // Recorded as a dry run, like `shift-out clean` without --execute.
    let history = env.history();
    assert_eq!(history.len(), 2);
    assert!(history.iter().all(|entry| entry.dry_run));
    assert!(history.iter().all(|e| e.disposal == Disposal::Delete));
    assert!(env.is_saved(), "a dry run keeps the saved scan");

    // Cancel goes back to the list and still changes nothing.
    session.cancel_review();
    assert_eq!(session.stage, Stage::List);
    assert_eq!(env.listing(), before);
}

#[test]
fn review_is_refused_when_nothing_is_selected() {
    let env = Env::new();
    let mut session = env.session();
    session.toggle(index_of(&session, "Library/Caches/com.example.a"));
    session.toggle(index_of(&session, "Library/Caches/com.example.b"));

    assert!(session.review(&env.platform).is_err());
    assert_eq!(session.stage, Stage::List);
    assert!(env.history().is_empty());
}

#[test]
fn confirm_without_review_is_refused_and_changes_nothing() {
    let env = Env::new();
    let mut session = env.session();
    let before = env.listing();

    assert!(confirm(&mut session, &env.platform).is_err());
    for mode in [DELETE, TRASH] {
        assert!(session.confirm(mode).is_err());
    }

    assert_eq!(session.stage, Stage::List);
    assert_eq!(env.listing(), before);
    assert_eq!(env.platform.calls(), 0);
    assert!(!session.is_stale());
}

#[test]
fn confirmed_run_deletes_exactly_the_selected_items() {
    let env = Env::new();
    let mut session = env.session();
    // Low defaults plus one Medium the user ticked.
    session.toggle(index_of(&session, "Library/Developer/Xcode/DerivedData"));

    session.review(&env.platform).unwrap();
    assert_eq!(env.platform.calls(), 0);
    confirm(&mut session, &env.platform).unwrap();

    let home = env.home();
    let mut deleted = env.platform.deleted.borrow().clone();
    deleted.sort();
    assert_eq!(
        deleted,
        [
            home.join("Library/Caches/com.example.a"),
            home.join("Library/Caches/com.example.b"),
            home.join("Library/Developer/Xcode/DerivedData"),
        ]
    );
    assert!(env.platform.trashed.borrow().is_empty());
    for gone in [
        "Library/Caches/com.example.a",
        "Library/Caches/com.example.b",
        "Library/Developer/Xcode/DerivedData",
    ] {
        assert!(!env.exists(gone), "{gone} should be deleted");
    }
    for kept in [
        "code/proj/node_modules/pkg/index.js",
        "code/proj/src/main.rs",
        "Documents/keep.txt",
        "Library/Logs/x/app.log",
        "Library/Keep/irreplaceable.db",
        ".npm/_cacache/index/entry",
        "Library/Application Support/MobileSync/Backup/device/manifest",
        "Library/Caches",
    ] {
        assert!(env.exists(kept), "{kept} must be untouched");
    }

    assert_eq!(session.stage, Stage::Rescanning);
    let run = session.last_cleanup().unwrap();
    assert!(!run.report.dry_run);
    assert_eq!(run.summary.deleted.items, 3);
    assert_eq!(outcomes(&session), vec![ItemOutcome::Deleted; 3]);
    // The fake platform reports 1000 more available bytes per removed item.
    assert_eq!(run.available_change, Some(3000));
    assert_eq!((&run.history_error, &run.saved_scan_error), (&None, &None));
    // History holds the dry run and the real run of the same plan, both as deletions.
    let history = env.history();
    assert_eq!(history.iter().filter(|entry| entry.dry_run).count(), 3);
    assert_eq!(history.iter().filter(|entry| !entry.dry_run).count(), 3);
    assert!(history.iter().all(|e| e.plan_id == run.report.plan_id));
    assert!(history.iter().all(|e| e.disposal == Disposal::Delete));
}

#[test]
fn item_replaced_between_review_and_confirm_is_skipped() {
    let env = Env::new();
    let mut session = env.session();
    session.review(&env.platform).unwrap();

    // Same path, new directory: the identity recorded at scan time no longer matches.
    let a = env.home().join("Library/Caches/com.example.a");
    fs::remove_dir_all(&a).unwrap();
    fs::create_dir(&a).unwrap();
    fs::write(a.join("new-and-precious"), b"data").unwrap();
    confirm(&mut session, &env.platform).unwrap();

    assert!(a.join("new-and-precious").exists());
    assert_eq!(
        *env.platform.deleted.borrow(),
        [env.home().join("Library/Caches/com.example.b")]
    );
    assert_eq!(session.last_cleanup().unwrap().summary.skipped, 1);
}

// --- the run: review, confirm dialog, removing, rescanning, finding junk, list ---

#[test]
fn flow_goes_from_the_list_through_the_dialog_and_the_three_steps_back_to_the_list() {
    let env = Env::new();
    let mut session = env.session();
    let home = env.home();
    // The filter the user set up, and a selection that is not the default one.
    let (cache_a, cache_b) = (
        "Library/Caches/com.example.a",
        "Library/Caches/com.example.b",
    );
    let (logs, derived) = ("Library/Logs/x", "Library/Developer/Xcode/DerivedData");
    session.set_min_size(1000);
    session.toggle_rule(&rule_of(&session, cache_a));
    session.toggle_rule(&rule_of(&session, derived));
    session.set_include_not_regenerable(true);
    session.toggle(index_of(&session, cache_b));
    session.toggle(index_of(&session, logs));
    assert_eq!(checked_paths(&session), [cache_a, logs]);
    let filter = session.filter().clone();
    let before = env.listing();

    // List -> Review: the dry run.
    assert_eq!(session.stage, Stage::List);
    session.review(&env.platform).unwrap();
    assert!(matches!(session.stage, Stage::Review { .. }));
    assert_eq!(progress::Step::of(&session.stage), None);

    // Review -> Confirm: the dialog is open and nothing has run.
    session.open_confirm().unwrap();
    assert!(session.is_confirming());
    assert!(!session.is_busy() && !session.is_stale());
    assert_eq!(session.would_remove().items, 2);
    assert_eq!((env.platform.calls(), env.listing()), (0, before.clone()));

    // Confirm -> Removing: the job exists, nothing has run yet.
    let job = session.confirm(DELETE).unwrap();
    assert_eq!(
        session.stage,
        Stage::Removing {
            disposal: Disposal::Delete,
            count: 2
        }
    );
    assert_eq!(
        progress::Step::of(&session.stage),
        Some(progress::Step::Removing)
    );
    assert!(session.is_busy() && session.is_removing() && session.is_stale());
    assert_eq!((env.platform.calls(), env.listing()), (0, before));
    assert!(env.is_saved(), "the saved scan goes when the run starts");

    // The job runs (in the app: on the thread pool) and reports its progress.
    let mut seen = Vec::new();
    let outcome = job.run(&env.platform, &mut |p| seen.push(p));
    assert_eq!(seen.len(), 3, "once per item and once at the end");
    let mut currents: Vec<PathBuf> = seen.iter().filter_map(|p| p.current.clone()).collect();
    currents.sort();
    assert_eq!(currents, [home.join(cache_a), home.join(logs)]);
    assert_eq!((seen[0].done, seen[1].done), (0, 1));
    assert!(
        seen[..2]
            .iter()
            .all(|p| p.current.is_some() && p.total == 2)
    );
    assert_eq!(
        (seen[2].done, seen[2].total, &seen[2].current),
        (2, 2, &None)
    );
    let fractions: Vec<f32> = seen
        .iter()
        .map(|p| progress::removal_fraction(Some(p)))
        .collect();
    assert_eq!((fractions[0], fractions[2]), (0.0, 1.0));
    assert!(fractions[0] < fractions[1] && fractions[1] < fractions[2]);
    assert_eq!(progress::removal_text(Some(&seen[1])), "Removing 2 of 2");
    assert!(!env.exists(cache_a) && !env.exists(logs));
    assert!(env.exists(cache_b) && env.exists(derived));
    assert!(!env.is_saved());
    assert!(session.is_removing(), "until the result is handed back");

    // Removing -> Rescanning -> Finding junk.
    assert!(session.finish_removal(outcome));
    assert_eq!(session.stage, Stage::Rescanning);
    assert_eq!(
        progress::Step::of(&session.stage),
        Some(progress::Step::Rescanning)
    );
    assert!(session.is_busy() && session.is_rescanning() && !session.is_removing());
    assert_eq!(outcomes(&session), vec![ItemOutcome::Deleted; 2]);
    session.finding_junk();
    assert_eq!(session.stage, Stage::FindingJunk);
    assert_eq!(
        progress::Step::of(&session.stage),
        Some(progress::Step::FindingJunk)
    );
    assert!(session.is_busy() && session.is_rescanning());

    // Finding junk -> List: the session of the new scan takes the place of the old one.
    let removed_bytes = session.last_cleanup().unwrap().freed_bytes();
    let mut fresh = rescan(&env, session);
    assert_eq!(fresh.stage, Stage::List);
    assert!(!fresh.is_busy() && !fresh.is_stale());
    // The removed items are not candidates of the new scan.
    assert!(!has(&fresh, cache_a) && !has(&fresh, logs));
    assert!(has(&fresh, cache_b) && has(&fresh, derived));
    // The selection is the core's default on the new candidates, not the one from before.
    assert_eq!(
        checked(&fresh),
        app::select(&fresh.candidates, &Filter::default_for_clean()).selected
    );
    assert_eq!(checked_paths(&fresh), [cache_b]);
    // The filter is the one from before the cleanup; the chip of the rule whose only
    // candidate is gone is released.
    assert_eq!(fresh.filter().min_size, filter.min_size);
    assert!(fresh.filter().include_not_regenerable);
    assert_eq!(fresh.filter().rules, [rule_of(&fresh, derived)]);
    assert_eq!(filter.rules.len(), 2);
    // The result notice sits above the list.
    let notice = result_notice(fresh.last_cleanup().unwrap());
    assert_eq!(
        notice.headline,
        format!(
            "Deleted 2 items, {} freed",
            crate::format::human(removed_bytes)
        )
    );
    assert!(removed_bytes > 0);
    assert_eq!(notice.problems, None);
    // And the next cleanup can start from here.
    assert!(fresh.review(&env.platform).is_ok());
}

#[test]
fn cancel_or_escape_in_the_dialog_returns_to_the_review_with_nothing_changed() {
    let env = Env::new();
    let mut session = env.session();
    let before = env.listing();
    session.review(&env.platform).unwrap();
    let review = session.stage.clone();
    let history = env.history().len();

    session.open_confirm().unwrap();
    assert!(session.is_confirming());
    // The review's own Cancel is behind the dialog and does nothing meanwhile.
    session.cancel_review();
    assert!(session.is_confirming());
    // Neither does a second click on the remove button, a review or a checkbox.
    assert!(session.open_confirm().is_err());
    assert!(session.review(&env.platform).is_err());
    session.toggle(index_of(&session, "Library/Logs/x"));
    assert!(session.is_confirming());

    // Cancel and Escape are the same call.
    session.close_confirm();
    assert_eq!(session.stage, review);
    assert!(!session.is_stale() && !session.is_busy());
    assert_eq!(session.last_cleanup(), None);
    assert_eq!(env.platform.calls(), 0);
    assert_eq!(env.listing(), before);
    assert!(env.is_saved());
    assert_eq!(env.history().len(), history, "nothing more is recorded");
    assert!(env.history().iter().all(|entry| entry.dry_run));
    assert_eq!(checked_paths(&session).len(), 2);

    // Closing twice is harmless, and the dialog can be opened again.
    session.close_confirm();
    assert_eq!(session.stage, review);
    session.open_confirm().unwrap();
    assert!(session.is_confirming());
}

#[test]
fn a_real_run_starts_only_from_the_open_dialog_and_never_as_a_dry_run() {
    let env = Env::new();
    let mut session = env.session();
    let before = env.listing();

    // From the review, without the dialog: refused.
    session.review(&env.platform).unwrap();
    let review = session.stage.clone();
    for mode in [DELETE, TRASH] {
        let refused = session.confirm(mode).unwrap_err();
        assert_eq!(
            refused,
            "Confirm the cleanup in the dialog before running it."
        );
    }
    assert_eq!(session.stage, review);

    // From the dialog, a dry-run mode is refused and the dialog stays open.
    session.open_confirm().unwrap();
    for mode in [
        RunMode::DryRun(Disposal::Delete),
        RunMode::DryRun(Disposal::Trash),
    ] {
        assert!(session.confirm(mode).is_err());
    }
    assert!(session.is_confirming());
    assert_eq!((env.platform.calls(), env.listing()), (0, before));

    // The dialog hands out one job; a second click gets none.
    let job = session.confirm(DELETE).unwrap();
    assert_eq!(
        session.confirm(DELETE).unwrap_err(),
        "A cleanup is already running."
    );
    assert_eq!(
        session.confirm(TRASH).unwrap_err(),
        "A cleanup is already running."
    );
    drop(job);
    assert_eq!(env.platform.calls(), 0);
}

#[test]
fn dialog_does_not_open_when_the_dry_run_found_nothing_removable() {
    let env = Env::new();
    let mut session = env.session();
    // Both selected folders are replaced after the scan: the dry run skips them.
    for rel in [
        "Library/Caches/com.example.a",
        "Library/Caches/com.example.b",
    ] {
        let path = env.home().join(rel);
        fs::remove_dir_all(&path).unwrap();
        fs::create_dir(&path).unwrap();
    }
    session.review(&env.platform).unwrap();
    assert_eq!(session.would_remove().items, 0);
    let review = session.stage.clone();

    assert!(session.open_confirm().is_err());
    assert_eq!(session.stage, review);
    assert_eq!(env.platform.calls(), 0);
}

#[test]
fn move_to_trash_instead_trashes_through_the_platform_and_frees_nothing() {
    let env = Env::new();
    let mut session = env.session();
    session.review(&env.platform).unwrap();
    session.open_confirm().unwrap();

    let job = session.confirm(TRASH).unwrap();
    assert_eq!(
        session.stage,
        Stage::Removing {
            disposal: Disposal::Trash,
            count: 2
        }
    );
    assert!(session.finish_removal(job.run(&env.platform, &mut |_| {})));

    let home = env.home();
    let mut trashed = env.platform.trashed.borrow().clone();
    trashed.sort();
    assert_eq!(
        trashed,
        [
            home.join("Library/Caches/com.example.a"),
            home.join("Library/Caches/com.example.b"),
        ]
    );
    assert!(env.platform.deleted.borrow().is_empty());
    assert!(!env.exists("Library/Caches/com.example.a"));
    // In the fake Trash, not gone.
    assert_eq!(fs::read_dir(&env.platform.trash).unwrap().count(), 2);
    assert_eq!(outcomes(&session), vec![ItemOutcome::Trashed; 2]);
    let run = session.last_cleanup().unwrap();
    assert_eq!(run.report.disposal, Disposal::Trash);
    assert_eq!(run.freed_bytes(), 0);
    let notice = result_notice(run);
    assert_eq!(
        notice.headline,
        "Moved 2 items to the Trash; space is freed when the Trash is emptied"
    );
    assert_eq!(notice.problems, None);
    // The real run is recorded as a Trash run; the review before it as a deletion dry run.
    for entry in env.history() {
        let expected = match entry.dry_run {
            true => Disposal::Delete,
            false => Disposal::Trash,
        };
        assert_eq!(entry.disposal, expected);
    }
    assert!(!env.is_saved());
}

#[test]
fn result_notice_counts_skipped_and_failed_and_opens_the_details() {
    let env = Env::new();
    let mut session = env.session();
    let home = env.home();
    let (a, b, logs) = (
        home.join("Library/Caches/com.example.a"),
        home.join("Library/Caches/com.example.b"),
        home.join("Library/Logs/x"),
    );
    session.toggle(index_of(&session, "Library/Logs/x"));
    session.review(&env.platform).unwrap();
    // After the review: one item is replaced (skipped), one cannot be removed (failed).
    fs::remove_dir_all(&a).unwrap();
    fs::create_dir(&a).unwrap();
    env.platform.failing.borrow_mut().push(b.clone());
    confirm(&mut session, &env.platform).unwrap();

    assert_eq!(*env.platform.deleted.borrow(), std::slice::from_ref(&logs));
    assert!(a.exists() && b.exists() && !logs.exists());
    let run = session.last_cleanup().unwrap().clone();
    let notice = result_notice(&run);
    assert_eq!(
        notice.headline,
        format!(
            "Deleted 1 item, {} freed",
            crate::format::human(run.freed_bytes())
        )
    );
    assert_eq!(notice.problems.as_deref(), Some("1 skipped, 1 failed"));
    assert_eq!(
        notice.lines,
        [
            "Observed change in available space: +1.0 KB (an observation: other processes and snapshots affect it too)."
        ]
    );

    // Details is reached from the notice above the list, and only from there.
    session.open_details();
    assert_eq!(
        session.stage,
        Stage::Rescanning,
        "not while the run is on screen"
    );
    let mut fresh = rescan(&env, session);
    assert_eq!(fresh.report(), None);
    fresh.open_details();
    assert_eq!(fresh.stage, Stage::Details);
    assert_eq!(fresh.report(), Some(&run.report));
    // The rows still know each item's side effect, though the deleted one is no candidate.
    assert!(!has(&fresh, "Library/Logs/x"));
    assert_eq!(
        fresh.side_effect_of(&logs),
        Some("side effect of Library/Logs/x")
    );
    assert!(!fresh.is_not_regenerable(&logs));
    // Nothing can be reviewed or checked from the details; Back returns to the list.
    assert!(fresh.review(&env.platform).is_err());
    fresh.close_details();
    assert_eq!(fresh.stage, Stage::List);
    assert_eq!(fresh.last_cleanup(), Some(&run));

    // Dismissed: the notice is gone and so is the way to the details.
    fresh.dismiss_notice();
    assert_eq!(fresh.last_cleanup(), None);
    fresh.open_details();
    assert_eq!(fresh.stage, Stage::List);
    assert!(fresh.review(&env.platform).is_ok());
}

#[test]
fn result_notice_reports_a_history_error_and_only_real_problems() {
    let env = Env::new();
    let mut session = env.session();
    // The history database cannot be opened: its path is a directory.
    fs::create_dir(env.paths().history_db).unwrap();

    session.review(&env.platform).unwrap();
    assert!(session.history_error.is_some(), "the dry run says so too");
    confirm(&mut session, &env.platform).unwrap();

    // The run itself stands.
    assert_eq!(env.platform.deleted.borrow().len(), 2);
    let run = session.last_cleanup().unwrap();
    let error = run
        .history_error
        .clone()
        .expect("the history is unwritable");
    let notice = result_notice(run);
    assert!(notice.headline.starts_with("Deleted 2 items, "));
    assert_eq!(notice.problems, None);
    assert_eq!(notice.lines.len(), 2);
    assert!(notice.lines[0].starts_with("Observed change in available space: +2.0 KB"));
    assert_eq!(
        notice.lines[1],
        format!("The run could not be written to the history: {error}")
    );
}

#[test]
fn not_regenerable_items_keep_their_mark_in_the_details() {
    let env = Env::new();
    let mut session = env.session();
    session.set_include_not_regenerable(true);
    session.toggle(index_of(&session, "Library/Keep"));
    session.review(&env.platform).unwrap();
    assert_eq!(session.warnings().not_regenerable, 1);
    confirm(&mut session, &env.platform).unwrap();

    let mut fresh = rescan(&env, session);
    let keep = env.home().join("Library/Keep");
    assert!(!keep.exists());
    fresh.open_details();
    assert!(fresh.is_not_regenerable(&keep));
    assert!(!fresh.is_not_regenerable(&env.home().join("Library/Caches/com.example.a")));
}

#[test]
fn stopped_rescan_lands_in_the_stale_list_and_refuses_cleaning_until_a_scan_completes() {
    for stop_while_finding_junk in [false, true] {
        let env = Env::new();
        let mut session = env.session();
        session.set_min_size(1000);
        session.set_include_not_regenerable(true);
        session.review(&env.platform).unwrap();
        confirm(&mut session, &env.platform).unwrap();
        if stop_while_finding_junk {
            session.finding_junk();
        }
        let after_run = env.listing();
        let removed = env.platform.calls();

        // "Stop rescan", or a rescan that gave no scan.
        session.rescan_stopped();
        assert_eq!(session.stage, Stage::List);
        assert!(session.is_stale());
        assert!(!session.is_busy() && !session.is_removing() && !session.is_rescanning());
        // The result notice is there; the removal itself stands.
        let run = session.last_cleanup().unwrap().clone();
        assert!(
            result_notice(&run)
                .headline
                .starts_with("Deleted 2 items, ")
        );

        // Nothing in the stale session can start another cleanup or change the selection.
        let stale = "This scan is out of date after the last cleanup. Rescan first.";
        assert_eq!(session.review(&env.platform).unwrap_err(), stale);
        assert_eq!(session.open_confirm().unwrap_err(), stale);
        assert_eq!(session.confirm(DELETE).unwrap_err(), stale);
        assert_eq!(session.confirm(TRASH).unwrap_err(), stale);
        let logs = index_of(&session, "Library/Logs/x");
        session.toggle(logs);
        assert!(!session.is_checked(logs));
        session.set_include_not_regenerable(false);
        assert!(session.filter().include_not_regenerable);
        assert_eq!(session.stage, Stage::List);
        assert_eq!(env.listing(), after_run);
        assert_eq!(env.platform.calls(), removed);
        // The details of the run can still be read.
        session.open_details();
        assert_eq!(session.stage, Stage::Details);
        session.close_details();

        // A scan that completes: fresh, the filter and the notice are kept, cleaning works.
        let mut rescanned = rescan(&env, session);
        assert!(!rescanned.is_stale() && !rescanned.is_busy());
        assert_eq!(rescanned.stage, Stage::List);
        assert_eq!(rescanned.filter().min_size, 1000);
        assert!(rescanned.filter().include_not_regenerable);
        assert_eq!(rescanned.last_cleanup(), Some(&run));
        let logs = index_of(&rescanned, "Library/Logs/x");
        rescanned.toggle(logs);
        assert!(rescanned.review(&env.platform).is_ok());
    }
}

/// Everything a run refuses while it is on screen. `session` is in one of its three steps.
fn assert_run_guards(session: &mut Session, env: &Env) {
    let stage = session.stage.clone();
    let listing = env.listing();
    let calls = env.platform.calls();
    let rules_file = fs::read(env.rules_path()).ok();
    let filter = session.filter().clone();
    let checked_before = checked(session);
    assert!(session.is_busy());

    // No second cleanup, by either button, and no review or dialog.
    let running = "A cleanup is already running.";
    assert_eq!(session.confirm(DELETE).unwrap_err(), running);
    assert_eq!(session.confirm(TRASH).unwrap_err(), running);
    assert_eq!(session.review(&env.platform).unwrap_err(), running);
    assert_eq!(session.open_confirm().unwrap_err(), running);
    session.cancel_review();
    session.close_confirm();
    // No toggle of a checkbox or of the include switch.
    for index in 0..session.candidates.len() {
        session.toggle(index);
    }
    session.set_include_not_regenerable(!filter.include_not_regenerable);
    assert_eq!(checked(session), checked_before);
    assert_eq!(*session.filter(), filter);
    // No rule edit of any kind, and the file is not touched.
    let ignore = RuleEdit::Ignore {
        path: "~/Library/Caches/com.example.a".into(),
    };
    assert_eq!(session.edit_rules(&ignore), Err(EditError::CleanupRunning));
    assert_eq!(session.never_clean(0), Err(EditError::CleanupRunning));
    assert_eq!(session.reload_rules(), Err(EditError::CleanupRunning));
    assert_eq!(fs::read(env.rules_path()).ok(), rules_file);
    assert!(session.rules.ignores().is_empty());
    // No result screen and no dismissing while the run is on screen.
    session.open_details();
    session.close_details();
    session.dismiss_notice();

    assert_eq!(session.stage, stage);
    assert_eq!(env.listing(), listing);
    assert_eq!(env.platform.calls(), calls);
}

#[test]
fn guards_hold_while_removing_and_while_rescanning() {
    let env = Env::new();
    let mut session = env.detected();
    session.review(&env.platform).unwrap();
    session.open_confirm().unwrap();
    let job = session.confirm(DELETE).unwrap();

    // Removing: everything is refused, the window cannot be closed (`is_removing`), and
    // there is no rescan to stop or to move on.
    assert_run_guards(&mut session, &env);
    assert!(session.is_removing(), "the window stays open");
    session.rescan_stopped();
    session.finding_junk();
    assert!(session.is_removing());
    assert_eq!(env.platform.calls(), 0);

    // Rescanning: the same refusals; the window may be closed and the rescan may be stopped.
    assert!(session.finish_removal(job.run(&env.platform, &mut |_| {})));
    assert_eq!(session.stage, Stage::Rescanning);
    assert_run_guards(&mut session, &env);
    assert!(!session.is_removing(), "the window may be closed");
    assert!(session.is_rescanning(), "the rescan may be stopped");
    assert!(session.last_cleanup().is_some(), "the run's result is kept");

    // Finding junk: as while rescanning.
    session.finding_junk();
    assert_eq!(session.stage, Stage::FindingJunk);
    assert_run_guards(&mut session, &env);
    assert!(!session.is_removing() && session.is_rescanning());

    // Back in the list of a new scan, all of it works again.
    let home = env.home();
    let mut fresh = Session::new(home.clone(), home, env.paths(), env.scan()).after(session);
    assert!(!fresh.is_busy());
    let ignore = RuleEdit::Ignore {
        path: "~/Library/Logs".into(),
    };
    assert_eq!(fresh.edit_rules(&ignore), Ok(()));
    assert_eq!(fresh.rules.ignores(), ["~/Library/Logs"]);
}

#[test]
fn a_removal_result_is_ignored_outside_the_removing_stage() {
    let env = Env::new();
    let mut first = env.session();
    first.review(&env.platform).unwrap();
    first.open_confirm().unwrap();
    let outcome = first
        .confirm(DELETE)
        .unwrap()
        .run(&env.platform, &mut |_| {});

    // Another session (a later scan) never takes a result it did not ask for.
    let mut other = env.session();
    assert!(!other.finish_removal(outcome));
    assert_eq!(other.stage, Stage::List);
    assert!(!other.is_stale());
    assert_eq!(other.last_cleanup(), None);
}

#[test]
fn an_ordinary_rescan_keeps_the_size_step_only() {
    let env = Env::new();
    let mut session = env.session();
    session.set_min_size(1000);
    session.toggle_rule(&rule_of(&session, "Library/Logs/x"));
    session.set_include_not_regenerable(true);
    session.toggle(index_of(&session, "Library/Logs/x"));

    // No cleanup happened: the rule chips and the switch belong to the scan they were set on.
    let fresh = rescan(&env, session);
    assert_eq!(
        *fresh.filter(),
        Filter {
            min_size: 1000,
            ..Filter::listing()
        }
    );
    assert_eq!(fresh.last_cleanup(), None);
    assert_eq!(
        checked(&fresh),
        app::select(&fresh.candidates, &Filter::default_for_clean()).selected
    );
}

#[test]
fn a_session_of_another_root_takes_no_filter_and_no_notice_from_a_cleaned_one() {
    let env = Env::new();
    let mut session = env.session();
    session.set_min_size(1000);
    session.set_include_not_regenerable(true);
    session.review(&env.platform).unwrap();
    confirm(&mut session, &env.platform).unwrap();
    session.rescan_stopped();

    // Another folder is opened: its session is not the rescan of the cleaned one.
    let other_root = env.home().join("Library");
    let scan = app::scan(
        &env.paths(),
        &other_root,
        ScanSource::Fresh,
        &ScanOptions::default(),
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap();
    let other = Session::new(env.home(), other_root, env.paths(), scan).after(session);
    assert_eq!(other.filter().min_size, 1000);
    assert!(!other.filter().include_not_regenerable);
    assert_eq!(other.last_cleanup(), None);
}

#[test]
fn built_in_detection_runs_and_never_offers_project_folders() {
    let env = Env::new();
    let home = env.home();
    let session = env.detected();

    // Properties only; which rules exist is the core's business.
    for (i, candidate) in session.candidates.iter().enumerate() {
        assert!(!candidate.path.starts_with(home.join("code")));
        assert!(!candidate.path.starts_with(home.join("Documents")));
        if session.is_checked(i) {
            assert_eq!(session.cleanability(i), Ok(()));
            assert_eq!(candidate.risk, Low);
        }
    }
    assert_eq!(
        checked(&session),
        app::select(&session.candidates, &Filter::default_for_clean()).selected
    );
}

#[test]
fn not_covered_is_volume_used_minus_scanned() {
    let env = Env::new();
    let session = env.session();
    let usage = env.platform.disk_usage(&session.root).unwrap();

    assert_eq!(session.not_covered(&usage), 600_000_000 - session.covered());
    let tiny = DiskUsage {
        total_bytes: 10,
        free_bytes: 5,
        available_bytes: 5,
    };
    assert_eq!(session.not_covered(&tiny), 0);
}

// --- saved scans ---
// Saving, serving and forgetting a scan are the core's (`app::scan`, tested there); these
// cover what the session does with one.

#[test]
fn saved_scan_opens_as_a_session_with_the_same_candidates() {
    let env = Env::new();
    assert!(env.reopened().is_none(), "nothing is saved before a scan");

    let fresh = env.detected();
    assert!(!fresh.scan.from_saved);
    assert_eq!(fresh.cache_error, None);
    assert!(!fresh.candidates.is_empty());

    // The files change after the scan. What opens is the saved scan, not a new one.
    let later = env.home().join("Library/Caches/com.example.a/later.bin");
    fs::write(&later, b"new").unwrap();
    let saved = env.reopened().expect("the scan was saved");
    assert!(saved.scan.from_saved);
    assert_eq!(saved.scan.scanned_at, fresh.scan.scanned_at);
    assert_eq!(saved.scan.tree, fresh.scan.tree);
    assert_eq!(saved.candidates, fresh.candidates);
    assert_eq!(checked(&saved), checked(&fresh));
    assert_eq!(saved.stage, Stage::List);
    assert!(!saved.is_stale());
    assert!(saved.tree().find(&later).is_none());
}

#[test]
fn dry_run_keeps_the_saved_scan_and_a_real_cleanup_removes_it() {
    let env = Env::new();
    let mut session = env.session();
    assert!(env.is_saved());

    session.review(&env.platform).unwrap();
    assert!(env.is_saved());
    session.cancel_review();
    session.review(&env.platform).unwrap();
    session.open_confirm().unwrap();
    session.close_confirm();
    assert!(env.is_saved());

    // The core's run forgets the saved scan before it removes anything, so a run that is cut
    // short leaves no saved scan of the disk as it was. The session does not do it itself.
    session.open_confirm().unwrap();
    let job = session.confirm(DELETE).unwrap();
    assert_eq!(env.platform.calls(), 0);
    let mut saved_at_first_item = None;
    let outcome = job.run(&env.platform, &mut |p| {
        if p.done == 0 && p.current.is_some() {
            saved_at_first_item = Some((env.is_saved(), env.platform.calls()));
        }
    });
    assert_eq!(saved_at_first_item, Some((false, 0)));
    session.finish_removal(outcome);
    assert_eq!(env.platform.calls(), 2);
    assert!(!env.is_saved());
    assert_eq!(session.last_cleanup().unwrap().saved_scan_error, None);
    assert!(env.reopened().is_none());
}

#[test]
fn cleaning_from_a_saved_scan_skips_what_changed_since() {
    let env = Env::new();
    let home = env.home();
    env.scan();
    // After the scan was saved, one cache folder is replaced by a different one.
    let replaced = home.join("Library/Caches/com.example.a");
    fs::rename(&replaced, home.join("Library/Caches/moved-away")).unwrap();
    fs::create_dir(&replaced).unwrap();
    fs::write(replaced.join("precious"), b"not what was scanned").unwrap();

    let mut session = env.reopened().expect("expected the saved scan");
    session.set_include_not_regenerable(true);
    for index in 0..session.candidates.len() {
        if !session.is_checked(index) {
            session.toggle(index);
        }
    }
    session.review(&env.platform).unwrap();
    confirm(&mut session, &env.platform).unwrap();

    assert!(replaced.join("precious").exists());
    assert!(
        !env.platform
            .deleted
            .borrow()
            .iter()
            .any(|path| path.starts_with(&replaced))
    );
    // The replaced folder was a candidate; revalidation saw another inode and skipped it.
    let report = &session.last_cleanup().unwrap().report;
    let outcome = report
        .results
        .iter()
        .find(|(item, _)| item.path == replaced);
    assert!(
        matches!(outcome, Some((_, ItemOutcome::Skipped(_)))),
        "{outcome:?}"
    );
    // The rest of the saved selection was still cleaned.
    assert!(!env.platform.deleted.borrow().is_empty());
}

// --- the user's rules file ---

const CACHE_A: &str = "Library/Caches/com.example.a";
const CACHE_B: &str = "Library/Caches/com.example.b";
const RAISE_A_IGNORE_B: &str = "[[override]]\nrule = \"app-caches\"\nrisk = \"high\"\n\n[[ignore]]\npath = \"~/Library/Caches/com.example.b\"\n";

fn has(session: &Session, rel: &str) -> bool {
    let path = session.home.join(rel);
    session.candidates.iter().any(|c| c.path == path)
}

fn risk_at(session: &Session, rel: &str) -> RiskLevel {
    session.candidates[index_of(session, rel)].risk
}

#[test]
fn user_file_can_raise_a_rule_and_ignore_a_path() {
    let env = Env::new();
    let plain = env.detected();
    assert_eq!(risk_at(&plain, CACHE_A), Low);
    assert!(has(&plain, CACHE_B));

    fs::write(env.rules_path(), RAISE_A_IGNORE_B).unwrap();
    let session = env.detected();

    assert_eq!(session.rules.blocked(), None);
    assert_eq!(risk_at(&session, CACHE_A), High);
    // High is selectable on request and never part of the default selection.
    assert!(!session.is_checked(index_of(&session, CACHE_A)));
    assert!(!has(&session, CACHE_B));
    assert_eq!(session.candidates.len(), plain.candidates.len() - 1);
}

/// No candidates, the error is kept, and neither the dry run nor the real run starts.
fn assert_blocked(session: &mut Session, env: &Env) {
    let error = session
        .rules
        .blocked()
        .expect("rules must be blocked")
        .to_string();
    assert!(session.candidates.is_empty());
    assert_eq!(session.selection_total(), (0, 0));
    assert_eq!(session.stage, Stage::List);
    for refused in [
        session.review(&env.platform),
        session.open_confirm(),
        confirm(session, &env.platform),
        session.confirm(DELETE).map(drop),
        session.confirm(TRASH).map(drop),
    ] {
        assert!(refused.unwrap_err().contains(&error));
    }
    assert_eq!(session.stage, Stage::List);
    assert_eq!(env.platform.calls(), 0);
    assert!(env.history().is_empty());
}

#[test]
fn malformed_user_file_blocks_detection_and_cleaning() {
    let env = Env::new();
    let text = "[[ignore]]\npath = \"~/x\"\ncommand = \"rm\"\n";
    fs::write(env.rules_path(), text).unwrap();
    let before = env.listing();

    let mut session = env.detected();
    assert_blocked(&mut session, &env);
    assert!(session.rules.list().is_empty());
    // Edits are refused too: the file the user wrote is left for them to fix.
    let ignore = RuleEdit::Ignore { path: "~/y".into() };
    assert!(matches!(
        session.edit_rules(&ignore),
        Err(EditError::Rule(RuleEditError::Blocked(_)))
    ));
    assert_eq!(fs::read_to_string(env.rules_path()).unwrap(), text);
    assert_eq!(env.listing(), before);
}

#[test]
fn override_on_a_protected_built_in_blocks_detection_and_cleaning() {
    let env = Env::new();
    fs::write(
        env.rules_path(),
        "[[override]]\nrule = \"vm-swap-sleepimage\"\nrisk = \"low\"\n",
    )
    .unwrap();

    let mut session = env.detected();
    let error = session.rules.blocked().unwrap_or_default().to_string();
    assert!(error.contains("vm-swap-sleepimage"), "{error}");
    assert_blocked(&mut session, &env);
}

#[test]
fn file_broken_during_a_review_stops_the_confirm() {
    let env = Env::new();
    let mut session = env.detected();
    session.review(&env.platform).unwrap();
    // Even with the dialog already open.
    session.open_confirm().unwrap();
    let before = env.listing();

    fs::write(env.rules_path(), "not toml at all [").unwrap();
    session.reload_rules().unwrap();

    assert!(session.rules.blocked().is_some());
    assert!(session.candidates.is_empty());
    assert_eq!(session.stage, Stage::List);
    assert!(confirm(&mut session, &env.platform).is_err());
    assert!(session.confirm(DELETE).is_err());
    assert!(session.review(&env.platform).is_err());
    assert_eq!(env.platform.calls(), 0);
    assert_eq!(env.listing(), before);

    // Fixed by hand and reloaded: detection works again, with nothing checked.
    fs::write(env.rules_path(), "").unwrap();
    session.reload_rules().unwrap();
    assert_eq!(session.rules.blocked(), None);
    assert!(has(&session, CACHE_A));
    assert!(checked_paths(&session).is_empty());
}

#[test]
fn override_for_an_unknown_rule_warns_and_still_detects() {
    let env = Env::new();
    let plain = env.detected();
    fs::write(
        env.rules_path(),
        "[[override]]\nrule = \"no-such-rule\"\nrisk = \"high\"\n",
    )
    .unwrap();

    let mut session = env.detected();
    assert_eq!(session.rules.blocked(), None);
    assert_eq!(session.rules.warnings().len(), 1);
    assert!(session.rules.warnings()[0].contains("no-such-rule"));
    assert_eq!(session.candidates, plain.candidates);
    assert!(session.review(&env.platform).is_ok());
}

#[test]
fn edit_saves_the_file_and_detects_again_without_scanning() {
    let env = Env::new();
    let mut session = env.detected();
    assert!(!checked_paths(&session).is_empty());
    let tree = session.scan.tree.clone();
    // Created after the scan: only a new scan could see it.
    let later = "Library/Caches/com.example.later";
    fs::create_dir(session.home.join(later)).unwrap();
    fs::write(session.home.join(later).join("blob"), b"new").unwrap();

    let rule = || "app-caches".to_string();
    session
        .edit_rules(&RuleEdit::SetRisk {
            rule: rule(),
            risk: High,
        })
        .unwrap();

    assert_eq!(risk_at(&session, CACHE_A), High);
    assert_eq!(risk_at(&session, CACHE_B), High);
    assert!(!has(&session, later));
    assert_eq!(session.scan.tree, tree);
    assert!(checked_paths(&session).is_empty());
    let saved = UserRules::load(&env.rules_path()).unwrap();
    assert_eq!(saved.overrides(), [("app-caches".to_string(), High)]);

    // Back to Default: the override is gone from the file and the risk is the rule's own.
    session
        .edit_rules(&RuleEdit::ClearRisk { rule: rule() })
        .unwrap();
    assert_eq!(risk_at(&session, CACHE_A), Low);
    assert!(UserRules::load(&env.rules_path()).unwrap().is_empty());
    // The selection is cleared by an edit, not put back to the defaults of a fresh scan.
    assert!(checked_paths(&session).is_empty());
}

#[test]
fn edit_during_a_review_drops_the_review() {
    let env = Env::new();
    let mut session = env.detected();
    session.review(&env.platform).unwrap();

    session
        .edit_rules(&RuleEdit::Ignore {
            path: "~/Library/Caches/com.example.a".into(),
        })
        .unwrap();

    assert_eq!(session.stage, Stage::List);
    assert!(confirm(&mut session, &env.platform).is_err());
    assert_eq!(env.platform.calls(), 0);
}

#[test]
fn never_clean_this_ignores_the_candidate_in_home_relative_form() {
    let env = Env::new();
    let mut session = env.detected();
    let count = session.candidates.len();

    session.never_clean(index_of(&session, CACHE_A)).unwrap();

    assert!(!has(&session, CACHE_A));
    assert!(has(&session, CACHE_B));
    assert_eq!(session.candidates.len(), count - 1);
    assert_eq!(
        UserRules::load(&env.rules_path()).unwrap().ignores(),
        ["~/Library/Caches/com.example.a"]
    );
    assert!(env.exists(CACHE_A), "ignoring never touches the path");

    // Removing the entry in Settings brings the candidate back.
    session
        .edit_rules(&RuleEdit::Unignore {
            path: "~/Library/Caches/com.example.a".into(),
        })
        .unwrap();
    assert!(has(&session, CACHE_A));
}

#[test]
fn failed_save_leaves_the_session_and_the_file_unchanged() {
    use std::os::unix::fs::PermissionsExt;

    let env = Env::new();
    let text = "[[ignore]]\npath = \"~/Library/Logs\"\n";
    fs::write(env.rules_path(), text).unwrap();
    let mut session = env.detected();
    let candidates = session.candidates.clone();
    let checked = checked_paths(&session);
    assert!(!checked.is_empty());
    let rules = session.rules.list();

    // The directory of the rules file cannot be written: the save fails.
    let dir = env.side_dir.path();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
    let ignored = session.never_clean(index_of(&session, CACHE_A));
    let raised = session.edit_rules(&RuleEdit::SetRisk {
        rule: "app-caches".into(),
        risk: High,
    });
    fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();

    for refused in [ignored, raised] {
        assert!(
            matches!(refused, Err(EditError::Rule(RuleEditError::Save(_)))),
            "{refused:?}"
        );
    }
    assert_eq!(session.candidates, candidates);
    assert_eq!(checked_paths(&session), checked);
    assert_eq!(session.rules.list(), rules);
    assert_eq!(session.rules.ignores(), ["~/Library/Logs"]);
    assert!(session.rules.overrides().is_empty());
    assert_eq!(session.rules.blocked(), None);
    assert_eq!(fs::read_to_string(env.rules_path()).unwrap(), text);
}

#[test]
fn rule_filter_is_released_when_its_rule_has_no_candidates_left() {
    let env = Env::new();
    let mut session = env.detected();
    let index = index_of(&session, CACHE_A);
    let rule = session.candidates[index].rule_id.clone();
    let others: Vec<usize> = (0..session.candidates.len())
        .filter(|&i| session.candidates[i].rule_id == rule && i != index)
        .collect();
    session.toggle_rule(&rule);
    session.set_min_size(1);
    session.set_include_not_regenerable(true);

    // Still has candidates after one is ignored: the chip stays in the filter.
    session.never_clean(index).unwrap();
    assert_eq!(
        session.filter().rules.len(),
        usize::from(!others.is_empty())
    );
    for _ in 0..others.len() {
        let next = session
            .candidates
            .iter()
            .position(|candidate| candidate.rule_id == rule)
            .expect("one candidate of the rule goes with each ignore");
        session.never_clean(next).unwrap();
    }
    assert!(session.candidates.iter().all(|c| c.rule_id != rule));
    // The rule is gone from the list, and so is its chip: the filter is not left on a rule
    // nobody can switch off. The rest of the filter is kept.
    assert!(session.filter().rules.is_empty());
    assert_eq!(session.filter().min_size, 1);
    assert!(session.filter().include_not_regenerable);
}

#[test]
fn user_file_is_applied_to_a_scan_opened_from_the_cache() {
    let env = Env::new();
    let reopen = || env.reopened().expect("expected the saved scan");
    let fresh = env.detected();
    assert_eq!(risk_at(&fresh, CACHE_A), Low);
    assert!(has(&fresh, CACHE_B));

    // Written after the scan was saved; the saved scan holds the tree, not the candidates.
    fs::write(env.rules_path(), RAISE_A_IGNORE_B).unwrap();
    let cached = reopen();
    assert!(cached.scan.from_saved);
    assert_eq!(risk_at(&cached, CACHE_A), High);
    assert!(!has(&cached, CACHE_B));

    // A broken file does not turn the saved scan into "needs scan": it opens blocked.
    fs::write(env.rules_path(), "[[override]]\nrule = 1\n").unwrap();
    assert_blocked(&mut reopen(), &env);
    // And a fresh scan is blocked the same way.
    assert_blocked(&mut env.detected(), &env);
}
