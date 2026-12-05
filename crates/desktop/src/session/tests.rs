use super::*;

use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::AtomicBool;

use shift_out_core::model::{FileIdentity, JunkCategory, ManagedAction};
use shift_out_core::platform::PlatformError;
use shift_out_core::scanner::{self, ScanOptions};
use tempfile::TempDir;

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
            available_bytes: 300_000_000 + 1000 * self.trashed.borrow().len() as u64,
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

use CleanupStrategy::{InspectOnly, ManagedOperation, MoveToTrash};
use Regenerability::{NotRegenerable, Regenerable};
use RiskLevel::{High, Low, Medium, Protected};

/// Hand-built candidates (no built-in rules involved), one per interesting combination.
const CANDIDATES: &[(&str, RiskLevel, CleanupStrategy, Regenerability)] = &[
    (
        "Library/Caches/com.example.a",
        Low,
        MoveToTrash,
        Regenerable,
    ),
    (
        "Library/Caches/com.example.b",
        Low,
        MoveToTrash,
        Regenerable,
    ),
    ("Library/Logs/x", Medium, MoveToTrash, Regenerable),
    (
        "Library/Developer/Xcode/DerivedData",
        Medium,
        MoveToTrash,
        Regenerable,
    ),
    ("Library/Keep", Low, MoveToTrash, NotRegenerable),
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
    ("code/proj/node_modules", High, MoveToTrash, Regenerable),
    ("Documents", Protected, MoveToTrash, Regenerable),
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
            home_dir,
            side_dir,
            platform: FakePlatform {
                trash,
                trashed: RefCell::new(Vec::new()),
            },
        }
    }

    fn home(&self) -> PathBuf {
        // /var/folders/... is a symlink on macOS; use the real path throughout.
        self.home_dir.path().canonicalize().unwrap()
    }

    fn db(&self) -> PathBuf {
        self.side_dir.path().join("history.db")
    }

    fn session(&self) -> Session {
        let home = self.home();
        let result = scanner::scan(
            &home,
            &ScanOptions::default(),
            &AtomicBool::new(false),
            &mut |_| {},
        );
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
        Session::with_candidates(home.clone(), home, self.db(), result, candidates)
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
        History::open(&self.db()).unwrap().list().unwrap()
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

#[test]
fn default_selection_is_low_trashable_and_regenerable_only() {
    let env = Env::new();
    let session = env.session();

    assert_eq!(
        checked_paths(&session),
        [
            "Library/Caches/com.example.a",
            "Library/Caches/com.example.b"
        ]
    );
    for (i, candidate) in session.candidates.iter().enumerate() {
        if session.is_checked(i) {
            assert_eq!(candidate.risk, Low);
            assert_eq!(candidate.cleanup_strategy, MoveToTrash);
            assert_ne!(candidate.regenerability, NotRegenerable);
        }
    }
}

#[test]
fn not_regenerable_is_unchecked_by_default_but_stays_checkable() {
    let env = Env::new();
    let mut session = env.session();
    let keep = index_of(&session, "Library/Keep");

    assert!(!session.is_checked(keep));
    assert_eq!(blocked(&session.candidates[keep]), None);
    session.toggle(keep);
    assert!(session.is_checked(keep));
}

#[test]
fn medium_trashable_is_selectable_but_unchecked() {
    let env = Env::new();
    let mut session = env.session();
    let derived = index_of(&session, "Library/Developer/Xcode/DerivedData");

    assert!(!session.is_checked(derived));
    assert_eq!(blocked(&session.candidates[derived]), None);
    session.toggle(derived);
    assert!(session.is_checked(derived));
    session.toggle(derived);
    assert!(!session.is_checked(derived));
}

#[test]
fn managed_inspect_only_high_and_protected_can_never_be_selected() {
    let env = Env::new();
    let mut session = env.session();
    let before = session.selection_total();

    for rel in [
        ".npm/_cacache",                                 // managed
        "Library/Application Support/MobileSync/Backup", // inspect only
        "code/proj/node_modules",                        // high, even if trashable
        "Documents",                                     // protected, even if trashable
    ] {
        let index = index_of(&session, rel);
        assert!(
            blocked(&session.candidates[index]).is_some(),
            "{rel} has a stated reason"
        );
        assert!(!session.is_checked(index), "{rel} unchecked by default");
        session.toggle(index);
        assert!(
            !session.is_checked(index),
            "{rel} still unchecked after toggle"
        );
    }
    assert_eq!(session.selection_total(), before);

    // Even with the flag forced on, a blocked candidate does not reach the plan.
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
    assert!(env.platform.trashed.borrow().is_empty());
    assert!(!session.is_stale());
    let report = session.report().unwrap();
    assert!(report.dry_run);
    assert_eq!(report.results.len(), 2);
    assert!(
        report
            .results
            .iter()
            .all(|(_, outcome)| *outcome == ItemOutcome::WouldTrash)
    );
    // The review screen can show each item's side effect.
    for (item, _) in &report.results {
        let effect = session.side_effect_of(&item.path).unwrap();
        assert!(effect.starts_with("side effect of Library/Caches/com.example."));
    }
    // Recorded as a dry run, like `shift-out clean` without --execute.
    let history = env.history();
    assert_eq!(history.len(), 2);
    assert!(history.iter().all(|entry| entry.dry_run));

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

    assert!(session.confirm(&env.platform).is_err());

    assert_eq!(env.listing(), before);
    assert!(env.platform.trashed.borrow().is_empty());
    assert!(!session.is_stale());
}

#[test]
fn confirmed_run_trashes_exactly_the_selected_items() {
    let env = Env::new();
    let mut session = env.session();
    // Low defaults plus one Medium the user ticked.
    session.toggle(index_of(&session, "Library/Developer/Xcode/DerivedData"));

    session.review(&env.platform).unwrap();
    assert!(env.platform.trashed.borrow().is_empty());
    session.confirm(&env.platform).unwrap();

    let home = env.home();
    let mut trashed = env.platform.trashed.borrow().clone();
    trashed.sort();
    assert_eq!(
        trashed,
        [
            home.join("Library/Caches/com.example.a"),
            home.join("Library/Caches/com.example.b"),
            home.join("Library/Developer/Xcode/DerivedData"),
        ]
    );
    for gone in [
        "Library/Caches/com.example.a",
        "Library/Caches/com.example.b",
        "Library/Developer/Xcode/DerivedData",
    ] {
        assert!(!env.exists(gone), "{gone} should be in the fake Trash");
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

    let Stage::Done {
        report,
        available_delta,
    } = &session.stage
    else {
        panic!("not done")
    };
    assert!(!report.dry_run);
    assert_eq!(tally(report, |o| *o == ItemOutcome::Trashed).0, 3);
    // The fake platform reports 1000 more available bytes per trashed item.
    assert_eq!(*available_delta, Some(3000));
    // History holds the dry run and the real run of the same plan.
    let history = env.history();
    assert_eq!(history.iter().filter(|entry| entry.dry_run).count(), 3);
    assert_eq!(history.iter().filter(|entry| !entry.dry_run).count(), 3);
    assert!(history.iter().all(|entry| entry.plan_id == report.plan_id));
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
    session.confirm(&env.platform).unwrap();

    assert!(a.join("new-and-precious").exists());
    assert_eq!(
        *env.platform.trashed.borrow(),
        [env.home().join("Library/Caches/com.example.b")]
    );
    let report = session.report().unwrap();
    assert_eq!(tally(report, |o| matches!(o, ItemOutcome::Skipped(_))).0, 1);
}

#[test]
fn session_is_stale_after_a_real_run_and_refuses_cleanup_until_rescan() {
    let env = Env::new();
    let mut session = env.session();
    session.review(&env.platform).unwrap();
    session.confirm(&env.platform).unwrap();
    assert!(session.is_stale());
    let after_first = env.listing();
    let trashed_first = env.platform.trashed.borrow().len();
    let done = session.stage.clone();

    // Nothing in the stale session can start another cleanup.
    assert!(session.review(&env.platform).is_err());
    assert!(session.confirm(&env.platform).is_err());
    session.cancel_review();
    let logs = index_of(&session, "Library/Logs/x");
    session.toggle(logs);
    assert!(!session.is_checked(logs));
    assert_eq!(session.stage, done);
    assert_eq!(env.listing(), after_first);
    assert_eq!(env.platform.trashed.borrow().len(), trashed_first);

    // A rescan is a new session: fresh, and cleanup works again.
    let mut rescanned = env.session();
    assert!(!rescanned.is_stale());
    assert_eq!(rescanned.stage, Stage::List);
    let logs = index_of(&rescanned, "Library/Logs/x");
    rescanned.toggle(logs);
    assert!(rescanned.review(&env.platform).is_ok());
}

#[test]
fn built_in_detection_runs_and_never_offers_project_folders() {
    let env = Env::new();
    let home = env.home();
    let result = scanner::scan(
        &home,
        &ScanOptions::default(),
        &AtomicBool::new(false),
        &mut |_| {},
    );
    let session = Session::new(home.clone(), home.clone(), env.db(), result).unwrap();

    // Properties only; which rules exist is the core's business.
    for (i, candidate) in session.candidates.iter().enumerate() {
        assert!(!candidate.path.starts_with(home.join("code")));
        assert!(!candidate.path.starts_with(home.join("Documents")));
        if session.is_checked(i) {
            assert_eq!(blocked(candidate), None);
            assert_eq!(candidate.risk, Low);
            assert_ne!(candidate.regenerability, NotRegenerable);
        }
    }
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
