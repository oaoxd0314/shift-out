use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::*;
use crate::model::{CleanupItem, Disposal, FileKind, RiskLevel};

fn item(path: &str, strategy: CleanupStrategy, bytes: u64) -> CleanupItem {
    CleanupItem {
        path: PathBuf::from(path),
        identity: None,
        kind: FileKind::File,
        strategy,
        risk: RiskLevel::Low,
        bytes,
    }
}

fn at(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::new(secs, 123_456_789)
}

fn report(plan_id: u64, started_at: SystemTime, path: &str) -> CleanupReport {
    CleanupReport {
        plan_id,
        dry_run: false,
        disposal: Disposal::Trash,
        results: vec![(item(path, CleanupStrategy::Remove, 1), ItemOutcome::Trashed)],
        started_at,
    }
}

#[test]
fn storage_open_creates_schema() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("nested").join("history.sqlite");

    let history = History::open(&db).unwrap();

    assert!(db.is_file());
    assert_eq!(history.list().unwrap(), vec![]);
    let tables: i64 = history
        .conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'cleanup_history'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(tables, 1);
}

#[test]
fn storage_record_then_list_round_trips_every_field_outcome_and_strategy() {
    let dir = tempfile::tempdir().unwrap();
    let history = History::open(&dir.path().join("history.sqlite")).unwrap();

    let managed = [
        ManagedAction::DockerPrune,
        ManagedAction::SimctlDeleteUnavailable,
        ManagedAction::TmutilDeleteLocalSnapshots,
        ManagedAction::PnpmStorePrune,
        ManagedAction::NpmCacheClean,
        ManagedAction::EmptyTrash,
    ];
    let mut results = vec![
        (
            item("/tmp/a/deleted", CleanupStrategy::Remove, 5),
            ItemOutcome::Deleted,
        ),
        (
            item("/tmp/a/would delete", CleanupStrategy::Remove, 6),
            ItemOutcome::WouldDelete,
        ),
        (
            item("/tmp/a/trashed", CleanupStrategy::Remove, 10),
            ItemOutcome::Trashed,
        ),
        (
            item("/tmp/a/would trash/ünïcode", CleanupStrategy::Remove, 0),
            ItemOutcome::WouldTrash,
        ),
        (
            item("/tmp/a/skipped", CleanupStrategy::Remove, u64::MAX),
            ItemOutcome::Skipped("no longer exists".into()),
        ),
        (
            item("/tmp/a/failed", CleanupStrategy::Remove, 30),
            ItemOutcome::Failed("permission denied".into()),
        ),
        (
            item("/tmp/a/inspect", CleanupStrategy::InspectOnly, 40),
            ItemOutcome::NotExecuted("inspect-only".into()),
        ),
    ];
    for (index, action) in managed.iter().enumerate() {
        results.push((
            item(
                &format!("/tmp/a/managed{index}"),
                CleanupStrategy::ManagedOperation(*action),
                50,
            ),
            ItemOutcome::NotExecuted("managed".into()),
        ));
    }
    let recorded = CleanupReport {
        plan_id: u64::MAX - 7,
        dry_run: true,
        disposal: Disposal::Delete,
        results,
        started_at: at(1_800_000_000),
    };

    history.record(&recorded).unwrap();
    let entries = history.list().unwrap();

    assert_eq!(entries.len(), recorded.results.len());
    for (entry, (item, outcome)) in entries.iter().zip(&recorded.results) {
        assert!(entry.id > 0);
        assert_eq!(entry.plan_id, recorded.plan_id);
        assert_eq!(entry.started_at, recorded.started_at);
        assert!(entry.dry_run);
        assert_eq!(entry.disposal, Disposal::Delete);
        assert_eq!(entry.path, item.path);
        assert_eq!(entry.strategy, item.strategy);
        assert_eq!(entry.bytes, item.bytes);
        assert_eq!(&entry.outcome, outcome);
    }
}

#[test]
fn storage_dry_run_flag_is_recorded_per_report() {
    let dir = tempfile::tempdir().unwrap();
    let history = History::open(&dir.path().join("history.sqlite")).unwrap();
    let mut dry = report(1, at(100), "/tmp/dry");
    dry.dry_run = true;
    let real = report(2, at(200), "/tmp/real");

    history.record(&dry).unwrap();
    history.record(&real).unwrap();

    let flags: Vec<(u64, bool)> = history
        .list()
        .unwrap()
        .iter()
        .map(|entry| (entry.plan_id, entry.dry_run))
        .collect();
    assert_eq!(flags, [(2, false), (1, true)]);
}

#[test]
fn storage_reopening_the_same_db_keeps_prior_rows() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("history.sqlite");

    {
        let history = History::open(&db).unwrap();
        history.record(&report(1, at(100), "/tmp/first")).unwrap();
    }
    let history = History::open(&db).unwrap();
    history.record(&report(2, at(200), "/tmp/second")).unwrap();

    let paths: Vec<PathBuf> = history
        .list()
        .unwrap()
        .into_iter()
        .map(|entry| entry.path)
        .collect();
    assert_eq!(
        paths,
        [PathBuf::from("/tmp/second"), PathBuf::from("/tmp/first")]
    );
}

#[test]
fn storage_list_is_newest_first() {
    let dir = tempfile::tempdir().unwrap();
    let history = History::open(&dir.path().join("history.sqlite")).unwrap();

    // Recorded out of chronological order on purpose.
    history.record(&report(2, at(200), "/tmp/middle")).unwrap();
    history.record(&report(3, at(300), "/tmp/newest")).unwrap();
    history.record(&report(1, at(100), "/tmp/oldest")).unwrap();

    let plan_ids: Vec<u64> = history
        .list()
        .unwrap()
        .iter()
        .map(|entry| entry.plan_id)
        .collect();
    assert_eq!(plan_ids, [3, 2, 1]);
}

#[test]
fn storage_one_corrupt_row_does_not_break_list() {
    let dir = tempfile::tempdir().unwrap();
    let history = History::open(&dir.path().join("history.sqlite")).unwrap();
    history
        .record(&report(1, at(100), "/tmp/bad-outcome"))
        .unwrap();
    history.record(&report(2, at(200), "/tmp/good")).unwrap();
    history
        .record(&report(3, at(300), "/tmp/bad-strategy"))
        .unwrap();
    history
        .record(&report(4, at(400), "/tmp/bad-type"))
        .unwrap();
    for sql in [
        "UPDATE cleanup_history SET outcome = 'vaporised' WHERE plan_id = 1",
        "UPDATE cleanup_history SET strategy = 'managed:rm_rf' WHERE plan_id = 3",
        "UPDATE cleanup_history SET bytes = 'lots' WHERE plan_id = 4",
    ] {
        assert_eq!(history.conn.execute(sql, []).unwrap(), 1);
    }

    let entries = history.list().unwrap();

    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].plan_id, 2);
    assert_eq!(entries[0].path, PathBuf::from("/tmp/good"));
}

#[test]
fn storage_every_strategy_has_a_readable_db_mapping() {
    let mut strategies = vec![CleanupStrategy::Remove, CleanupStrategy::InspectOnly];
    strategies.extend(
        MANAGED_ACTIONS
            .iter()
            .map(|a| CleanupStrategy::ManagedOperation(*a)),
    );
    for strategy in strategies {
        assert_eq!(
            strategy_from_db(&strategy_to_db(strategy)).unwrap(),
            strategy
        );
    }
    assert!(matches!(
        strategy_from_db("managed:unknown"),
        Err(StorageError::Corrupt(_))
    ));
}

#[test]
fn storage_open_sets_a_busy_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let history = History::open(&dir.path().join("history.sqlite")).unwrap();

    let millis: i64 = history
        .conn
        .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
        .unwrap();
    assert_eq!(millis, 5000);
}

#[test]
fn storage_disposal_is_recorded_per_report() {
    let dir = tempfile::tempdir().unwrap();
    let history = History::open(&dir.path().join("history.sqlite")).unwrap();
    let mut deleted = report(1, at(100), "/tmp/deleted");
    deleted.disposal = Disposal::Delete;
    deleted.results[0].1 = ItemOutcome::Deleted;
    let trashed = report(2, at(200), "/tmp/trashed");

    history.record(&deleted).unwrap();
    history.record(&trashed).unwrap();

    let rows: Vec<(u64, Disposal, ItemOutcome)> = history
        .list()
        .unwrap()
        .into_iter()
        .map(|entry| (entry.plan_id, entry.disposal, entry.outcome))
        .collect();
    assert_eq!(
        rows,
        [
            (2, Disposal::Trash, ItemOutcome::Trashed),
            (1, Disposal::Delete, ItemOutcome::Deleted),
        ]
    );
    // A value this version does not know hides that row only.
    let sql = "UPDATE cleanup_history SET disposal = 'shredded' WHERE plan_id = 2";
    assert_eq!(history.conn.execute(sql, []).unwrap(), 1);
    assert_eq!(history.list().unwrap().len(), 1);
}

/// The table as it is in a database written before the disposal was recorded, with the
/// strategy ids of that time.
const SCHEMA_WITHOUT_DISPOSAL: &str = "
CREATE TABLE cleanup_history (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    plan_id       INTEGER NOT NULL,
    started_at_ns INTEGER NOT NULL,
    dry_run       INTEGER NOT NULL,
    path          BLOB    NOT NULL,
    strategy      TEXT    NOT NULL,
    bytes         INTEGER NOT NULL,
    outcome       TEXT    NOT NULL,
    reason        TEXT
);
INSERT INTO cleanup_history
    (plan_id, started_at_ns, dry_run, path, strategy, bytes, outcome, reason)
VALUES
    (1, 100, 0, CAST('/tmp/old/trashed' AS BLOB), 'move_to_trash', 10, 'trashed', NULL),
    (1, 100, 0, CAST('/tmp/old/failed' AS BLOB), 'move_to_trash', 20, 'failed', 'no'),
    (2, 200, 1, CAST('/tmp/old/would' AS BLOB), 'move_to_trash', 30, 'would_trash', NULL),
    (3, 300, 1, CAST('/tmp/old/managed' AS BLOB), 'managed:docker_prune', 40,
     'not_executed', 'managed'),
    (4, 400, 1, CAST('/tmp/old/permanent' AS BLOB), 'permanent_delete', 50,
     'not_executed', 'unsupported');";

#[test]
fn storage_opens_a_database_without_the_disposal_column_and_lists_its_rows_as_trash() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("history.sqlite");
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(SCHEMA_WITHOUT_DISPOSAL)
        .unwrap();

    let history = History::open(&db).unwrap();
    let old = history.list().unwrap();

    assert_eq!(old.len(), 5);
    assert!(old.iter().all(|entry| entry.disposal == Disposal::Trash));
    let by_path = |path: &str| {
        old.iter()
            .find(|entry| entry.path == Path::new(path))
            .unwrap()
    };
    let trashed = by_path("/tmp/old/trashed");
    assert_eq!(trashed.outcome, ItemOutcome::Trashed);
    assert_eq!(trashed.strategy, CleanupStrategy::Remove);
    assert_eq!((trashed.bytes, trashed.dry_run), (10, false));
    assert_eq!(
        by_path("/tmp/old/failed").outcome,
        ItemOutcome::Failed("no".into())
    );
    assert_eq!(by_path("/tmp/old/would").outcome, ItemOutcome::WouldTrash);
    assert_eq!(
        by_path("/tmp/old/managed").strategy,
        CleanupStrategy::ManagedOperation(ManagedAction::DockerPrune)
    );
    assert_eq!(
        by_path("/tmp/old/permanent").strategy,
        CleanupStrategy::Remove
    );

    // New rows carry the disposal next to the old ones, also after opening again.
    let mut deleted = report(9, at(900), "/tmp/new/deleted");
    deleted.disposal = Disposal::Delete;
    deleted.results[0].1 = ItemOutcome::Deleted;
    history.record(&deleted).unwrap();
    drop(history);
    let entries = History::open(&db).unwrap().list().unwrap();
    assert_eq!(entries.len(), 6);
    assert_eq!(entries[0].path, Path::new("/tmp/new/deleted"));
    assert_eq!(entries[0].disposal, Disposal::Delete);
    assert_eq!(entries[0].outcome, ItemOutcome::Deleted);
    assert!(
        entries[1..]
            .iter()
            .all(|entry| entry.disposal == Disposal::Trash)
    );
}
