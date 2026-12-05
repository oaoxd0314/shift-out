use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, params};

use crate::model::{
    CleanupPlanId, CleanupReport, CleanupStrategy, Disposal, ItemOutcome, ManagedAction,
};

pub mod scan_cache;

#[cfg(test)]
mod tests;

pub struct History {
    conn: Connection,
}

/// One row per cleanup item of a recorded report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    pub id: i64,
    pub plan_id: CleanupPlanId,
    pub started_at: SystemTime,
    pub dry_run: bool,
    /// What the run did, or in a dry run would have done, with the items it removed.
    pub disposal: Disposal,
    pub path: PathBuf,
    pub strategy: CleanupStrategy,
    pub bytes: u64,
    pub outcome: ItemOutcome,
}

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("corrupt history record: {0}")]
    Corrupt(String),
}

// u64 values (plan id, bytes) are stored as their i64 bit pattern; SQLite integers are signed.
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS cleanup_history (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    plan_id       INTEGER NOT NULL,
    started_at_ns INTEGER NOT NULL,
    dry_run       INTEGER NOT NULL,
    path          BLOB    NOT NULL,
    strategy      TEXT    NOT NULL,
    bytes         INTEGER NOT NULL,
    outcome       TEXT    NOT NULL,
    reason        TEXT,
    disposal      TEXT
)";

/// A database written without the `disposal` column gets it here. Its rows keep NULL there,
/// which reads as Trash: the only disposal such a database can have recorded.
const ADD_DISPOSAL: &str = "ALTER TABLE cleanup_history ADD COLUMN disposal TEXT";

impl History {
    pub fn open(db: &Path) -> Result<History, StorageError> {
        if let Some(parent) = db.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(db)?;
        // The CLI and the desktop app share this file.
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute_batch(SCHEMA)?;
        let has_disposal: bool = conn.query_row(
            "SELECT count(*) FROM pragma_table_info('cleanup_history') WHERE name = 'disposal'",
            [],
            |row| row.get(0),
        )?;
        if !has_disposal {
            conn.execute_batch(ADD_DISPOSAL)?;
        }
        Ok(History { conn })
    }

    pub fn record(&self, report: &CleanupReport) -> Result<(), StorageError> {
        let started_at_ns = report
            .started_at
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as i64)
            .unwrap_or(0);
        let tx = self.conn.unchecked_transaction()?;
        {
            let mut insert = tx.prepare(
                "INSERT INTO cleanup_history
                 (plan_id, started_at_ns, dry_run, path, strategy, bytes, outcome, reason,
                  disposal)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            )?;
            for (item, outcome) in &report.results {
                let strategy = strategy_to_db(item.strategy);
                // Never write a value `list` cannot read back; the transaction rolls back.
                if strategy_from_db(&strategy).ok() != Some(item.strategy) {
                    return Err(StorageError::Corrupt(format!(
                        "strategy {:?} has no database mapping",
                        item.strategy
                    )));
                }
                let (outcome_name, reason) = outcome_to_db(outcome);
                insert.execute(params![
                    report.plan_id as i64,
                    started_at_ns,
                    report.dry_run,
                    item.path.as_os_str().as_bytes(),
                    strategy,
                    item.bytes as i64,
                    outcome_name,
                    reason,
                    disposal_to_db(report.disposal),
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Newest report first; items of one report keep their execution order.
    /// A row that cannot be decoded is skipped, so one bad row never hides the rest.
    pub fn list(&self) -> Result<Vec<HistoryEntry>, StorageError> {
        let mut select = self.conn.prepare(
            "SELECT id, plan_id, started_at_ns, dry_run, path, strategy, bytes, outcome, reason,
                    disposal
             FROM cleanup_history
             ORDER BY started_at_ns DESC, id ASC",
        )?;
        let mut rows = select.query([])?;
        let mut entries = Vec::new();
        while let Some(row) = rows.next()? {
            if let Ok(entry) = read_entry(row) {
                entries.push(entry);
            }
        }
        Ok(entries)
    }
}

fn read_entry(row: &rusqlite::Row<'_>) -> Result<HistoryEntry, StorageError> {
    let started_at_ns: i64 = row.get(2)?;
    let strategy: String = row.get(5)?;
    let outcome: String = row.get(7)?;
    let reason: Option<String> = row.get(8)?;
    Ok(HistoryEntry {
        id: row.get(0)?,
        plan_id: row.get::<_, i64>(1)? as u64,
        started_at: UNIX_EPOCH + Duration::from_nanos(started_at_ns.max(0) as u64),
        dry_run: row.get(3)?,
        disposal: disposal_from_db(row.get(9)?)?,
        path: PathBuf::from(OsString::from_vec(row.get(4)?)),
        strategy: strategy_from_db(&strategy)?,
        bytes: row.get::<_, i64>(6)? as u64,
        outcome: outcome_from_db(&outcome, reason)?,
    })
}

const MANAGED_PREFIX: &str = "managed:";

/// Exhaustive on purpose: a new `ManagedAction` does not compile until it is named here.
fn managed_action_name(action: ManagedAction) -> &'static str {
    match action {
        ManagedAction::DockerPrune => "docker_prune",
        ManagedAction::SimctlDeleteUnavailable => "simctl_delete_unavailable",
        ManagedAction::TmutilDeleteLocalSnapshots => "tmutil_delete_local_snapshots",
        ManagedAction::PnpmStorePrune => "pnpm_store_prune",
        ManagedAction::NpmCacheClean => "npm_cache_clean",
        ManagedAction::EmptyTrash => "empty_trash",
    }
}

const MANAGED_ACTIONS: &[ManagedAction] = &[
    ManagedAction::DockerPrune,
    ManagedAction::SimctlDeleteUnavailable,
    ManagedAction::TmutilDeleteLocalSnapshots,
    ManagedAction::PnpmStorePrune,
    ManagedAction::NpmCacheClean,
    ManagedAction::EmptyTrash,
];

fn strategy_to_db(strategy: CleanupStrategy) -> String {
    match strategy {
        CleanupStrategy::Remove => "remove".into(),
        CleanupStrategy::InspectOnly => "inspect_only".into(),
        CleanupStrategy::ManagedOperation(action) => {
            format!("{MANAGED_PREFIX}{}", managed_action_name(action))
        }
    }
}

fn strategy_from_db(value: &str) -> Result<CleanupStrategy, StorageError> {
    let unknown = || StorageError::Corrupt(format!("unknown strategy '{value}'"));
    match value {
        // `move_to_trash` and `permanent_delete` are what databases written with the
        // disposal as part of the strategy hold.
        "remove" | "move_to_trash" | "permanent_delete" => Ok(CleanupStrategy::Remove),
        "inspect_only" => Ok(CleanupStrategy::InspectOnly),
        other => {
            let name = other.strip_prefix(MANAGED_PREFIX).ok_or_else(unknown)?;
            MANAGED_ACTIONS
                .iter()
                .find(|action| managed_action_name(**action) == name)
                .map(|action| CleanupStrategy::ManagedOperation(*action))
                .ok_or_else(unknown)
        }
    }
}

fn outcome_to_db(outcome: &ItemOutcome) -> (&'static str, Option<&str>) {
    match outcome {
        ItemOutcome::Deleted => ("deleted", None),
        ItemOutcome::WouldDelete => ("would_delete", None),
        ItemOutcome::Trashed => ("trashed", None),
        ItemOutcome::WouldTrash => ("would_trash", None),
        ItemOutcome::Skipped(reason) => ("skipped", Some(reason)),
        ItemOutcome::Failed(reason) => ("failed", Some(reason)),
        ItemOutcome::NotExecuted(reason) => ("not_executed", Some(reason)),
    }
}

fn outcome_from_db(value: &str, reason: Option<String>) -> Result<ItemOutcome, StorageError> {
    let reason = reason.unwrap_or_default();
    match value {
        "deleted" => Ok(ItemOutcome::Deleted),
        "would_delete" => Ok(ItemOutcome::WouldDelete),
        "trashed" => Ok(ItemOutcome::Trashed),
        "would_trash" => Ok(ItemOutcome::WouldTrash),
        "skipped" => Ok(ItemOutcome::Skipped(reason)),
        "failed" => Ok(ItemOutcome::Failed(reason)),
        "not_executed" => Ok(ItemOutcome::NotExecuted(reason)),
        other => Err(StorageError::Corrupt(format!("unknown outcome '{other}'"))),
    }
}

fn disposal_to_db(disposal: Disposal) -> &'static str {
    match disposal {
        Disposal::Delete => "delete",
        Disposal::Trash => "trash",
    }
}

fn disposal_from_db(value: Option<String>) -> Result<Disposal, StorageError> {
    match value.as_deref() {
        Some("delete") => Ok(Disposal::Delete),
        Some("trash") | None => Ok(Disposal::Trash),
        Some(other) => Err(StorageError::Corrupt(format!("unknown disposal '{other}'"))),
    }
}
