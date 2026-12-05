use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::*;
use crate::model::{CleanupItem, FileKind, RiskLevel};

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
        results: vec![(
            item(path, CleanupStrategy::MoveToTrash, 1),
            ItemOutcome::Trashed,
        )],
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
            item("/tmp/a/trashed", CleanupStrategy::MoveToTrash, 10),
            ItemOutcome::Trashed,
        ),
        (
            item(
                "/tmp/a/would trash/ünïcode",
                CleanupStrategy::MoveToTrash,
                0,
            ),
            ItemOutcome::WouldTrash,
        ),
        (
            item("/tmp/a/skipped", CleanupStrategy::MoveToTrash, u64::MAX),
            ItemOutcome::Skipped("no longer exists".into()),
        ),
        (
            item("/tmp/a/failed", CleanupStrategy::PermanentDelete, 30),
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
    let mut strategies = vec![
        CleanupStrategy::MoveToTrash,
        CleanupStrategy::PermanentDelete,
        CleanupStrategy::InspectOnly,
    ];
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
