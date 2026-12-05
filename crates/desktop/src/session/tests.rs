use super::*;

use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::AtomicBool;

use shift_out_core::detector::UserRules;
use shift_out_core::model::{FileIdentity, JunkCategory, ManagedAction};
use shift_out_core::platform::PlatformError;
use shift_out_core::scanner::{self, ScanOptions};
use shift_out_core::storage::scan_cache;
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
        let rules = Rules::load(self.rules_path());
        Session::with_candidates(home.clone(), home, self.db(), result, candidates, rules)
    }

    /// The user's rules file of this env. Outside the fake home, and never the real one.
    fn rules_path(&self) -> PathBuf {
        self.side_dir.path().join("rules.local.toml")
    }

    /// A session detected with the real rules and this env's rules file, as the app builds it.
    fn detected(&self) -> Session {
        let home = self.home();
        Session::new(
            home.clone(),
            home,
            self.db(),
            scan_home(self),
            self.rules_path(),
        )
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
    let session = Session::new(
        home.clone(),
        home.clone(),
        env.db(),
        result,
        env.rules_path(),
    );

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

// --- saved scans ---

fn cache_dir(env: &Env) -> PathBuf {
    env.side_dir.path().join("scan-cache")
}

fn scan_home(env: &Env) -> ScanResult {
    scanner::scan(
        &env.home(),
        &ScanOptions::default(),
        &AtomicBool::new(false),
        &mut |_| {},
    )
}

/// A session whose scan is saved in the env's cache directory, with the hand-built candidates.
fn saved_session(env: &Env) -> Session {
    let mut session = env.session();
    let cached = CachedScan {
        tree: session.result.tree.clone(),
        errors: session.result.errors.clone(),
        complete: session.result.complete,
        scanned_at: session.scanned_at,
    };
    scan_cache::save(&cache_dir(env), &cached).unwrap();
    session.cache_dir = Some(cache_dir(env));
    session
}

fn is_saved(env: &Env) -> bool {
    scan_cache::load(&cache_dir(env), &env.home())
        .unwrap()
        .is_some()
}

#[test]
fn finished_scan_is_saved_and_opened_later_without_scanning() {
    let env = Env::new();
    let home = env.home();
    assert!(matches!(
        open(
            home.clone(),
            home.clone(),
            env.db(),
            cache_dir(&env),
            env.rules_path(),
        ),
        Opened::NeedsScan
    ));

    let fresh = scanned(
        home.clone(),
        home.clone(),
        env.db(),
        cache_dir(&env),
        env.rules_path(),
        scan_home(&env),
        false,
    );
    assert!(!fresh.from_cache);
    assert_eq!(fresh.cache_error, None);
    assert!(!fresh.candidates.is_empty());

    // The files change after the scan. What `open` returns is the saved scan, not a new one.
    fs::write(home.join("Library/Caches/com.example.a/later.bin"), b"new").unwrap();
    let Opened::Cached(cached) = open(
        home.clone(),
        home.clone(),
        env.db(),
        cache_dir(&env),
        env.rules_path(),
    ) else {
        panic!("a saved scan must be presented instead of asking for a scan");
    };
    assert!(cached.from_cache);
    assert_eq!(cached.scanned_at, fresh.scanned_at);
    assert_eq!(cached.result.tree, fresh.result.tree);
    assert_eq!(cached.result.complete, fresh.result.complete);
    assert_eq!(cached.candidates, fresh.candidates);
    assert_eq!(cached.stage, Stage::List);
    assert!(!cached.is_stale());

    // Another root has nothing saved.
    let other = home.join("Library");
    assert!(matches!(
        open(home, other, env.db(), cache_dir(&env), env.rules_path()),
        Opened::NeedsScan
    ));
}

#[test]
fn cancelled_scan_is_not_saved() {
    let env = Env::new();
    let home = env.home();
    scanned(
        home.clone(),
        home,
        env.db(),
        cache_dir(&env),
        env.rules_path(),
        scan_home(&env),
        true,
    );
    assert!(!is_saved(&env));
}

#[test]
fn rescan_overwrites_the_saved_scan() {
    let env = Env::new();
    let home = env.home();
    let scan = |env: &Env| {
        scanned(
            home.clone(),
            home.clone(),
            env.db(),
            cache_dir(env),
            env.rules_path(),
            scan_home(env),
            false,
        )
    };
    scan(&env);
    fs::write(home.join("Library/Caches/com.example.a/later.bin"), b"new").unwrap();
    let rescanned = scan(&env);

    let Opened::Cached(cached) = open(
        home.clone(),
        home.clone(),
        env.db(),
        cache_dir(&env),
        env.rules_path(),
    ) else {
        panic!("the rescan must be saved");
    };
    assert_eq!(cached.result.tree, rescanned.result.tree);
    assert!(
        cached
            .tree()
            .find(&home.join("Library/Caches/com.example.a/later.bin"))
            .is_some()
    );
    assert_eq!(fs::read_dir(cache_dir(&env)).unwrap().count(), 1);
}

#[test]
fn dry_run_keeps_the_saved_scan_and_a_real_cleanup_removes_it() {
    let env = Env::new();
    let mut session = saved_session(&env);
    assert!(is_saved(&env));

    session.review(&env.platform).unwrap();
    assert!(is_saved(&env));
    session.cancel_review();
    session.review(&env.platform).unwrap();
    assert!(is_saved(&env));

    session.confirm(&env.platform).unwrap();
    assert!(!env.platform.trashed.borrow().is_empty());
    assert!(!is_saved(&env));
    assert_eq!(session.cache_error, None);
    let home = env.home();
    assert!(matches!(
        open(
            home.clone(),
            home,
            env.db(),
            cache_dir(&env),
            env.rules_path(),
        ),
        Opened::NeedsScan
    ));
}

#[test]
fn cleaning_from_a_saved_scan_skips_what_changed_since() {
    let env = Env::new();
    let home = env.home();
    scanned(
        home.clone(),
        home.clone(),
        env.db(),
        cache_dir(&env),
        env.rules_path(),
        scan_home(&env),
        false,
    );
    // After the scan was saved, one cache folder is replaced by a different one.
    let replaced = home.join("Library/Caches/com.example.a");
    fs::rename(&replaced, home.join("Library/Caches/moved-away")).unwrap();
    fs::create_dir(&replaced).unwrap();
    fs::write(replaced.join("precious"), b"not what was scanned").unwrap();

    let Opened::Cached(mut session) = open(
        home.clone(),
        home,
        env.db(),
        cache_dir(&env),
        env.rules_path(),
    ) else {
        panic!("expected the saved scan");
    };
    for index in 0..session.candidates.len() {
        if !session.is_checked(index) {
            session.toggle(index);
        }
    }
    session.review(&env.platform).unwrap();
    session.confirm(&env.platform).unwrap();

    assert!(replaced.join("precious").exists());
    assert!(
        !env.platform
            .trashed
            .borrow()
            .iter()
            .any(|path| path.starts_with(&replaced))
    );
    // The replaced folder was a candidate; revalidation saw another inode and skipped it.
    let report = session.report().unwrap();
    let outcome = report
        .results
        .iter()
        .find(|(item, _)| item.path == replaced);
    assert!(
        matches!(outcome, Some((_, ItemOutcome::Skipped(_)))),
        "{outcome:?}"
    );
    // The rest of the saved selection was still cleaned.
    assert!(!env.platform.trashed.borrow().is_empty());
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

    assert_eq!(session.rules.error, None);
    assert_eq!(risk_at(&session, CACHE_A), High);
    assert!(blocked(&session.candidates[index_of(&session, CACHE_A)]).is_some());
    assert!(!has(&session, CACHE_B));
    assert_eq!(session.candidates.len(), plain.candidates.len() - 1);
}

/// No candidates, the error is kept, and neither the dry run nor the real run starts.
fn assert_blocked(session: &mut Session, env: &Env) {
    let error = session.rules.error.clone().expect("rules must be blocked");
    assert!(session.candidates.is_empty());
    assert_eq!(session.selection_total(), (0, 0));
    assert_eq!(session.stage, Stage::List);
    for refused in [
        session.review(&env.platform),
        session.confirm(&env.platform),
    ] {
        assert!(refused.unwrap_err().contains(&error));
    }
    assert_eq!(session.stage, Stage::List);
    assert!(env.platform.trashed.borrow().is_empty());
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
    assert!(session.edit_rules(&Edit::AddIgnore("~/y".into())).is_err());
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
    let error = session.rules.error.clone().unwrap_or_default();
    assert!(error.contains("vm-swap-sleepimage"), "{error}");
    assert_blocked(&mut session, &env);
}

#[test]
fn file_broken_during_a_review_stops_the_confirm() {
    let env = Env::new();
    let mut session = env.detected();
    session.review(&env.platform).unwrap();
    let before = env.listing();

    fs::write(env.rules_path(), "not toml at all [").unwrap();
    session.reload_rules();

    assert!(session.rules.error.is_some());
    assert!(session.candidates.is_empty());
    assert_eq!(session.stage, Stage::List);
    assert!(session.confirm(&env.platform).is_err());
    assert!(session.review(&env.platform).is_err());
    assert!(env.platform.trashed.borrow().is_empty());
    assert_eq!(env.listing(), before);

    // Fixed by hand and reloaded: detection works again, with nothing checked.
    fs::write(env.rules_path(), "").unwrap();
    session.reload_rules();
    assert_eq!(session.rules.error, None);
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
    assert_eq!(session.rules.error, None);
    assert_eq!(session.rules.warnings.len(), 1);
    assert!(session.rules.warnings[0].contains("no-such-rule"));
    assert_eq!(session.candidates, plain.candidates);
    assert!(session.review(&env.platform).is_ok());
}

#[test]
fn edit_saves_the_file_and_detects_again_without_scanning() {
    let env = Env::new();
    let mut session = env.detected();
    assert!(!checked_paths(&session).is_empty());
    let tree = session.result.tree.clone();
    // Created after the scan: only a new scan could see it.
    let later = "Library/Caches/com.example.later";
    fs::create_dir(session.home.join(later)).unwrap();
    fs::write(session.home.join(later).join("blob"), b"new").unwrap();

    let choose = |choice| Edit::Risk {
        rule_id: "app-caches".into(),
        choice,
    };
    session.edit_rules(&choose(Some(High))).unwrap();

    assert_eq!(risk_at(&session, CACHE_A), High);
    assert_eq!(risk_at(&session, CACHE_B), High);
    assert!(!has(&session, later));
    assert_eq!(session.result.tree, tree);
    assert!(checked_paths(&session).is_empty());
    let saved = UserRules::load(&env.rules_path()).unwrap();
    assert_eq!(saved.overrides(), [("app-caches".to_string(), High)]);

    // Back to Default: the override is gone from the file and the risk is the rule's own.
    session.edit_rules(&choose(None)).unwrap();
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
        .edit_rules(&Edit::AddIgnore("~/Library/Caches/com.example.a".into()))
        .unwrap();

    assert_eq!(session.stage, Stage::List);
    assert!(session.confirm(&env.platform).is_err());
    assert!(env.platform.trashed.borrow().is_empty());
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
        .edit_rules(&Edit::RemoveIgnore("~/Library/Caches/com.example.a".into()))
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
    let raised = session.edit_rules(&Edit::Risk {
        rule_id: "app-caches".into(),
        choice: Some(High),
    });
    fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();

    assert!(ignored.unwrap_err().contains("Could not save"));
    assert!(raised.unwrap_err().contains("Could not save"));
    assert_eq!(session.candidates, candidates);
    assert_eq!(checked_paths(&session), checked);
    assert_eq!(session.rules.list(), rules);
    assert_eq!(session.rules.ignores(), ["~/Library/Logs"]);
    assert!(session.rules.overrides().is_empty());
    assert_eq!(session.rules.error, None);
    assert_eq!(fs::read_to_string(env.rules_path()).unwrap(), text);
}

#[test]
fn user_file_is_applied_to_a_scan_opened_from_the_cache() {
    let env = Env::new();
    let home = env.home();
    let scan = || {
        scanned(
            home.clone(),
            home.clone(),
            env.db(),
            cache_dir(&env),
            env.rules_path(),
            scan_home(&env),
            false,
        )
    };
    let reopen = || {
        let dirs = (env.db(), cache_dir(&env), env.rules_path());
        match open(home.clone(), home.clone(), dirs.0, dirs.1, dirs.2) {
            Opened::Cached(session) => *session,
            Opened::NeedsScan => panic!("expected the saved scan"),
        }
    };
    let fresh = scan();
    assert_eq!(risk_at(&fresh, CACHE_A), Low);
    assert!(has(&fresh, CACHE_B));

    // Written after the scan was saved; the saved scan holds the tree, not the candidates.
    fs::write(env.rules_path(), RAISE_A_IGNORE_B).unwrap();
    let cached = reopen();
    assert!(cached.from_cache);
    assert_eq!(risk_at(&cached, CACHE_A), High);
    assert!(!has(&cached, CACHE_B));

    // A broken file does not turn the saved scan into "needs scan": it opens blocked.
    fs::write(env.rules_path(), "[[override]]\nrule = 1\n").unwrap();
    assert_blocked(&mut reopen(), &env);
    // And a fresh scan is blocked the same way.
    assert_blocked(&mut scan(), &env);
}
