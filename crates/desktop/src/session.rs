//! One scan and everything done with it: junk selection, the dry-run review, the confirmed
//! cleanup and the stale state afterwards. No UI types; the platform is always a parameter.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use shift_out_core::cleaner;
use shift_out_core::model::{
    CleanupPlan, CleanupReport, CleanupStrategy, FileTree, ItemOutcome, JunkCandidate,
    Regenerability, RiskLevel,
};
use shift_out_core::platform::{DiskUsage, Platform};
use shift_out_core::scanner::ScanResult;
use shift_out_core::storage::History;
use shift_out_core::storage::scan_cache::{self, CachedScan};

use crate::rules::{self, Edit, Rules};

pub const RISKS: [RiskLevel; 4] = [
    RiskLevel::Low,
    RiskLevel::Medium,
    RiskLevel::High,
    RiskLevel::Protected,
];

#[derive(Debug, Clone, PartialEq)]
pub enum Stage {
    /// Choosing candidates.
    List,
    /// The dry run of `plan` is on screen, waiting for Cancel or the explicit confirm.
    Review {
        plan: CleanupPlan,
        report: CleanupReport,
    },
    /// The real run happened.
    Done {
        report: CleanupReport,
        /// Available bytes after minus before, as observed on the volume.
        available_delta: Option<i128>,
    },
}

pub struct Session {
    /// Expands `~` in the junk rules.
    pub home: PathBuf,
    /// Scan root; also the only place a cleanup may touch.
    pub root: PathBuf,
    db: PathBuf,
    pub result: ScanResult,
    /// Sorted by size, largest first.
    pub candidates: Vec<JunkCandidate>,
    checked: Vec<bool>,
    pub stage: Stage,
    stale: bool,
    /// Set when a report could not be written to the history database.
    pub history_error: Option<String>,
    /// When the scan ran; earlier than this launch if it was loaded from the scan cache.
    pub scanned_at: SystemTime,
    /// True when the scan was loaded from the scan cache instead of run in this launch.
    pub from_cache: bool,
    /// Where this root's scan is persisted, if anywhere.
    cache_dir: Option<PathBuf>,
    /// Set when the saved scan could not be written or deleted.
    pub cache_error: Option<String>,
    /// The rules `candidates` were detected with. While they are blocked there are no
    /// candidates and no cleanup.
    pub rules: Rules,
}

/// What `open` found for a root that nobody explicitly asked to rescan.
pub enum Opened {
    /// A saved scan: show it, do not scan.
    Cached(Box<Session>),
    /// Nothing usable is saved; only a scan can produce a session.
    NeedsScan,
}

/// Looks for a saved scan of `root`. Junk candidates are detected again from the saved tree
/// with the rules file as it is now, never stored. Reads a large file: call it off the main
/// thread.
pub fn open(
    home: PathBuf,
    root: PathBuf,
    db: PathBuf,
    cache_dir: PathBuf,
    rules_path: PathBuf,
) -> Opened {
    let Ok(Some(cached)) = scan_cache::load(&cache_dir, &root) else {
        return Opened::NeedsScan;
    };
    let result = ScanResult {
        tree: cached.tree,
        errors: cached.errors,
        complete: cached.complete,
    };
    let mut session = Session::new(home, root, db, result, rules_path);
    session.scanned_at = cached.scanned_at;
    session.from_cache = true;
    session.cache_dir = Some(cache_dir);
    Opened::Cached(Box::new(session))
}

/// The end of a scan, still off the main thread: saves it, replacing the saved scan of the
/// same root, and builds the session. A cancelled scan is not saved.
pub fn scanned(
    home: PathBuf,
    root: PathBuf,
    db: PathBuf,
    cache_dir: PathBuf,
    rules_path: PathBuf,
    result: ScanResult,
    cancelled: bool,
) -> Session {
    let cached = CachedScan {
        tree: result.tree,
        errors: result.errors,
        complete: result.complete,
        scanned_at: SystemTime::now(),
    };
    let cache_error = match cancelled {
        true => None,
        false => scan_cache::save(&cache_dir, &cached)
            .err()
            .map(|err| format!("Could not save this scan for the next launch: {err}")),
    };
    let result = ScanResult {
        tree: cached.tree,
        errors: cached.errors,
        complete: cached.complete,
    };
    let mut session = Session::new(home, root, db, result, rules_path);
    session.scanned_at = cached.scanned_at;
    session.cache_dir = Some(cache_dir);
    session.cache_error = cache_error;
    session
}

pub fn bytes_of(candidate: &JunkCandidate) -> u64 {
    candidate.estimated_reclaimable_bytes.unwrap_or(0)
}

/// Why a candidate can never be selected, or `None` if it can.
/// Selectable = moved to the Trash by this version, and Low or Medium risk.
pub fn blocked(candidate: &JunkCandidate) -> Option<&'static str> {
    match (candidate.risk, candidate.cleanup_strategy) {
        (RiskLevel::Protected, _) => Some("Protected: this tool never cleans it."),
        (_, CleanupStrategy::InspectOnly) => {
            Some("Inspect only: shown so you can see it, not cleaned by this tool.")
        }
        (_, CleanupStrategy::ManagedOperation(_)) => {
            Some("Managed by its own tool, which this version does not run.")
        }
        (_, CleanupStrategy::PermanentDelete) => {
            Some("Permanent delete is not run by this version.")
        }
        (RiskLevel::High, _) => Some("High risk: this tool never selects it."),
        (RiskLevel::Low | RiskLevel::Medium, CleanupStrategy::MoveToTrash) => None,
    }
}

/// Checked without the user doing anything: low risk, trashable, and not irreplaceable.
fn checked_by_default(candidate: &JunkCandidate) -> bool {
    blocked(candidate).is_none()
        && candidate.risk == RiskLevel::Low
        && candidate.regenerability != Regenerability::NotRegenerable
}

impl Session {
    /// Detects junk in `result` with the built-in rules and the user's file at `rules_path`,
    /// read now. Every session is built here, so the file is applied to every detection.
    pub fn new(
        home: PathBuf,
        root: PathBuf,
        db: PathBuf,
        result: ScanResult,
        rules_path: PathBuf,
    ) -> Session {
        let rules = Rules::load(rules_path);
        let candidates = rules.detect(&result.tree, &home);
        Session::with_candidates(home, root, db, result, candidates, rules)
    }

    pub fn with_candidates(
        home: PathBuf,
        root: PathBuf,
        db: PathBuf,
        result: ScanResult,
        mut candidates: Vec<JunkCandidate>,
        rules: Rules,
    ) -> Session {
        candidates.sort_by_key(|candidate| std::cmp::Reverse(bytes_of(candidate)));
        let checked = candidates.iter().map(checked_by_default).collect();
        Session {
            home,
            root,
            db,
            result,
            candidates,
            checked,
            stage: Stage::List,
            stale: false,
            history_error: None,
            scanned_at: SystemTime::now(),
            from_cache: false,
            cache_dir: None,
            cache_error: None,
            rules,
        }
    }

    /// Detects again in the tree already in memory, after the rules changed. The candidates
    /// are different ones now, so nothing stays checked and a review in progress is dropped.
    /// After a real cleanup the tree is out of date and is left alone until the rescan.
    fn redetect(&mut self) {
        if self.stale {
            return;
        }
        self.candidates = self.rules.detect(&self.result.tree, &self.home);
        self.candidates
            .sort_by_key(|candidate| std::cmp::Reverse(bytes_of(candidate)));
        self.checked = vec![false; self.candidates.len()];
        self.stage = Stage::List;
    }

    /// Saves one change to the rules file, then detects again. Does not scan. If the change
    /// cannot be saved, nothing changes.
    pub fn edit_rules(&mut self, edit: &Edit) -> Result<(), String> {
        self.rules.apply(edit)?;
        self.redetect();
        Ok(())
    }

    /// "Never clean this": puts the candidate's path on the ignore list.
    pub fn never_clean(&mut self, index: usize) -> Result<(), String> {
        let Some(candidate) = self.candidates.get(index) else {
            return Ok(());
        };
        let path = rules::ignore_form(&candidate.path, &self.home);
        self.edit_rules(&Edit::AddIgnore(path))
    }

    /// Reads the rules file again (it may have been edited by hand) and detects again.
    pub fn reload_rules(&mut self) {
        self.rules = Rules::load(self.rules.path.clone());
        self.redetect();
    }

    /// Why nothing may be cleaned, when the rules could not be built.
    fn rules_blocked(&self) -> Result<(), String> {
        match &self.rules.error {
            Some(error) => Err(format!(
                "Cleaning is blocked until the rules file is fixed: {error}"
            )),
            None => Ok(()),
        }
    }

    pub fn tree(&self) -> &FileTree {
        &self.result.tree
    }

    /// Allocated bytes this scan saw.
    pub fn covered(&self) -> u64 {
        self.tree().node(self.tree().root_id).allocated_size
    }

    /// Used space on the volume that this scan did not see. Not junk: other folders,
    /// unreadable locations, snapshots.
    pub fn not_covered(&self, usage: &DiskUsage) -> u64 {
        let used = usage.total_bytes.saturating_sub(usage.free_bytes);
        used.saturating_sub(self.covered())
    }

    /// True once a real cleanup ran: the scan no longer describes the disk.
    pub fn is_stale(&self) -> bool {
        self.stale
    }

    pub fn is_checked(&self, index: usize) -> bool {
        self.checked.get(index).copied().unwrap_or(false)
    }

    /// Flips one checkbox. Does nothing for candidates that are not selectable, outside the
    /// list stage, or once the scan is stale.
    pub fn toggle(&mut self, index: usize) {
        let selectable = self
            .candidates
            .get(index)
            .is_some_and(|c| blocked(c).is_none());
        if selectable && self.stage == Stage::List && !self.stale {
            self.checked[index] = !self.checked[index];
        }
    }

    fn selected(&self) -> Vec<JunkCandidate> {
        self.candidates
            .iter()
            .zip(&self.checked)
            // `blocked` again: a checked flag alone is never enough to reach the cleaner.
            .filter(|(candidate, checked)| **checked && blocked(candidate).is_none())
            .map(|(candidate, _)| candidate.clone())
            .collect()
    }

    /// (count, bytes) of the checked candidates.
    pub fn selection_total(&self) -> (usize, u64) {
        let selected = self.selected();
        (selected.len(), selected.iter().map(bytes_of).sum())
    }

    /// (risk, count, bytes) for every risk level.
    pub fn risk_totals(&self) -> [(RiskLevel, usize, u64); 4] {
        RISKS.map(|risk| {
            let of_risk = self.candidates.iter().filter(|c| c.risk == risk);
            (risk, of_risk.clone().count(), of_risk.map(bytes_of).sum())
        })
    }

    pub fn side_effect_of(&self, path: &Path) -> Option<&str> {
        self.candidates
            .iter()
            .find(|candidate| candidate.path == path)
            .map(|candidate| candidate.side_effect.as_str())
    }

    pub fn report(&self) -> Option<&CleanupReport> {
        match &self.stage {
            Stage::List => None,
            Stage::Review { report, .. } | Stage::Done { report, .. } => Some(report),
        }
    }

    fn record(&mut self, report: &CleanupReport) {
        let recorded = History::open(&self.db).and_then(|history| history.record(report));
        self.history_error = recorded.err().map(|err| err.to_string());
    }

    /// The dry run: plans the checked candidates and asks the cleaner what it would do.
    /// Changes nothing on disk.
    pub fn review(&mut self, platform: &dyn Platform) -> Result<(), String> {
        self.rules_blocked()?;
        if self.stale {
            return Err("This scan is out of date after the last cleanup. Rescan first.".into());
        }
        if self.stage != Stage::List {
            return Err("A cleanup is already under review.".into());
        }
        let selected = self.selected();
        if selected.is_empty() {
            return Err("Nothing is selected.".into());
        }
        let plan = cleaner::plan(self.tree(), &selected);
        let report = cleaner::execute(&plan, platform, &self.root, &self.home, true);
        self.record(&report);
        self.stage = Stage::Review { plan, report };
        Ok(())
    }

    pub fn cancel_review(&mut self) {
        if matches!(self.stage, Stage::Review { .. }) {
            self.stage = Stage::List;
        }
    }

    /// The real run of the plan that is under review. Only valid from the review stage, and
    /// only once per scan: afterwards the session is stale.
    pub fn confirm(&mut self, platform: &dyn Platform) -> Result<(), String> {
        self.rules_blocked()?;
        if self.stale {
            return Err("This scan is out of date after the last cleanup. Rescan first.".into());
        }
        let Stage::Review { plan, .. } = &self.stage else {
            return Err("Review the cleanup before running it.".into());
        };
        let before = platform.disk_usage(&self.root).ok();
        let report = cleaner::execute(plan, platform, &self.root, &self.home, false);
        let after = platform.disk_usage(&self.root).ok();
        // Stale and recorded before anything else: the files have already moved.
        self.stale = true;
        self.record(&report);
        // The saved scan describes the disk before this cleanup: the next launch must rescan.
        if let Some(dir) = &self.cache_dir {
            self.cache_error = scan_cache::remove(dir, &self.root)
                .err()
                .map(|err| format!("Could not delete the saved scan: {err}"));
        }
        let available_delta = before
            .zip(after)
            .map(|(before, after)| after.available_bytes as i128 - before.available_bytes as i128);
        self.stage = Stage::Done {
            report,
            available_delta,
        };
        Ok(())
    }
}

/// (count, bytes) of the results matching `pred`.
pub fn tally(report: &CleanupReport, pred: fn(&ItemOutcome) -> bool) -> (usize, u64) {
    let matching = report.results.iter().filter(|(_, outcome)| pred(outcome));
    (
        matching.clone().count(),
        matching.map(|(item, _)| item.bytes).sum(),
    )
}

#[cfg(test)]
mod tests;
