//! One scan on screen and everything done with it: the filter, the checkboxes, the dry-run
//! review, the confirmed cleanup and the stale state afterwards. No UI types; the platform is
//! always a parameter.
//!
//! Every decision is the core's (`shift_out_core::app`): what may be checked, what a filter
//! selects, how the rules file is loaded and edited, when a saved scan is forgotten. This
//! module only keeps the state the screen needs between two clicks.

use std::path::{Path, PathBuf};

use shift_out_core::app::{
    self, DataPaths, EditOutcome, Exclusion, Filter, IgnorePathError, RuleEdit, RuleEditError,
    Rules, Scan, Selection,
};
use shift_out_core::cleaner::{self, RunMode};
use shift_out_core::model::{
    CleanupPlan, CleanupReport, Disposal, FileTree, ItemOutcome, JunkCandidate, RiskLevel,
};
use shift_out_core::platform::{DiskUsage, Platform};
use shift_out_core::storage::History;

pub const RISKS: [RiskLevel; 4] = [
    RiskLevel::Low,
    RiskLevel::Medium,
    RiskLevel::High,
    RiskLevel::Protected,
];

/// What the Review screen has to warn about before the confirm button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Warnings {
    /// `Selection::includes_high` of the reviewed selection.
    pub includes_high: bool,
    /// How many reviewed items cannot be regenerated.
    pub not_regenerable: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stage {
    /// Choosing candidates.
    List,
    /// The dry run of `plan` is on screen, waiting for Cancel or the explicit confirm.
    Review {
        plan: CleanupPlan,
        report: CleanupReport,
        warnings: Warnings,
    },
    /// The real run of the reviewed plan is in progress on another thread. `report` is still
    /// the dry run, kept so the screen can go on listing the items.
    Cleaning {
        report: CleanupReport,
        warnings: Warnings,
        /// Items the dry run said would be moved.
        count: usize,
    },
    /// The real run happened.
    Done {
        report: CleanupReport,
        /// Available bytes after minus before, as observed on the volume.
        available_delta: Option<i128>,
    },
}

/// Why a change to the rules file was not made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    /// A cleanup is running; the rules do not change under it.
    CleanupRunning,
    Rule(RuleEditError),
    Path(IgnorePathError),
}

pub struct Session {
    /// Expands `~` in the junk rules.
    pub home: PathBuf,
    /// Scan root; also the only place a cleanup may touch.
    pub root: PathBuf,
    paths: DataPaths,
    pub scan: Scan,
    /// Sorted by size, largest first.
    pub candidates: Vec<JunkCandidate>,
    checked: Vec<bool>,
    /// The Junk Inspector's filter: size step, rule chips and the "cannot be regenerated"
    /// opt-in. Its risk part stays `Any`; a risk chip supplies the level when it is clicked.
    filter: Filter,
    pub stage: Stage,
    stale: bool,
    /// Set when a report could not be written to the history database.
    pub history_error: Option<String>,
    /// Set when the saved scan could not be written, or could not be deleted when the
    /// cleanup was confirmed.
    pub cache_error: Option<String>,
    /// The rules `candidates` were detected with. While they are blocked there are no
    /// candidates and no cleanup.
    pub rules: Rules,
}

pub fn bytes_of(candidate: &JunkCandidate) -> u64 {
    app::reclaimable_bytes(candidate)
}

fn sort(candidates: &mut [JunkCandidate]) {
    candidates.sort_by_key(|candidate| std::cmp::Reverse(bytes_of(candidate)));
}

/// The real run of one reviewed plan, to be executed off the main thread. Only
/// `Session::begin_cleanup` makes one, and running it consumes it.
#[derive(Debug)]
pub struct CleanupJob {
    plan: CleanupPlan,
    root: PathBuf,
    home: PathBuf,
    history_db: PathBuf,
}

/// What a finished `CleanupJob` hands back to its session.
#[derive(Debug)]
pub struct CleanupOutcome {
    report: CleanupReport,
    available_delta: Option<i128>,
    history_error: Option<String>,
}

fn record(db: &Path, report: &CleanupReport) -> Option<String> {
    let recorded = History::open(db).and_then(|history| history.record(report));
    recorded.err().map(|err| err.to_string())
}

impl CleanupJob {
    /// Moves the plan's items to the Trash. The report is recorded here, right after the run
    /// and before anything is handed back. The saved scan was already forgotten when the job
    /// was handed out.
    pub fn run(self, platform: &dyn Platform) -> CleanupOutcome {
        let before = platform.disk_usage(&self.root).ok();
        let mode = RunMode::Real(Disposal::Trash);
        let report = cleaner::execute(
            &self.plan,
            platform,
            &self.root,
            &self.home,
            mode,
            &mut |_| {},
        );
        let history_error = record(&self.history_db, &report);
        let after = platform.disk_usage(&self.root).ok();
        let available_delta = before
            .zip(after)
            .map(|(before, after)| after.available_bytes as i128 - before.available_bytes as i128);
        CleanupOutcome {
            report,
            available_delta,
            history_error,
        }
    }
}

impl Session {
    /// Detects junk in `scan` with the built-in rules and the user's file, read now. Every
    /// session is built here, so the file is applied to every detection. Reads files and
    /// walks the tree: call it off the main thread.
    pub fn new(home: PathBuf, root: PathBuf, paths: DataPaths, scan: Scan) -> Session {
        let rules = Rules::load(&paths.rules_file);
        let candidates = rules.detect(&scan.tree, &home);
        Session::with_candidates(home, root, paths, scan, candidates, rules)
    }

    pub fn with_candidates(
        home: PathBuf,
        root: PathBuf,
        paths: DataPaths,
        scan: Scan,
        mut candidates: Vec<JunkCandidate>,
        rules: Rules,
    ) -> Session {
        sort(&mut candidates);
        let mut checked = vec![false; candidates.len()];
        for index in app::select(&candidates, &Filter::default_for_clean()).selected {
            checked[index] = true;
        }
        Session {
            home,
            root,
            paths,
            cache_error: scan.cache_error.clone(),
            scan,
            candidates,
            checked,
            filter: Filter::listing(),
            stage: Stage::List,
            stale: false,
            history_error: None,
            rules,
        }
    }

    /// Detects again in the tree already in memory, after the rules changed. The candidates
    /// are different ones now, so nothing stays checked, a review in progress is dropped and
    /// rule chips of rules without candidates are released. After a real cleanup the tree is
    /// out of date and is left alone until the rescan.
    fn redetect(&mut self) {
        if self.stale {
            return;
        }
        self.candidates = self.rules.detect(&self.scan.tree, &self.home);
        sort(&mut self.candidates);
        self.checked = vec![false; self.candidates.len()];
        let candidates = &self.candidates;
        self.filter
            .rules
            .retain(|id| candidates.iter().any(|c| &c.rule_id == id));
        self.stage = Stage::List;
    }

    fn cleaning(&self) -> bool {
        matches!(self.stage, Stage::Cleaning { .. })
    }

    /// Saves one change to the rules file, then detects again. Does not scan. If the change
    /// cannot be saved, nothing changes. Refused while a cleanup is running.
    pub fn edit_rules(&mut self, edit: &RuleEdit) -> Result<(), EditError> {
        if self.cleaning() {
            return Err(EditError::CleanupRunning);
        }
        let outcome = self.rules.apply(edit).map_err(EditError::Rule)?;
        if outcome != EditOutcome::Unchanged {
            self.redetect();
        }
        Ok(())
    }

    /// "Never clean this": puts the candidate's path on the ignore list.
    pub fn never_clean(&mut self, index: usize) -> Result<(), EditError> {
        let Some(candidate) = self.candidates.get(index) else {
            return Ok(());
        };
        // Candidate paths are absolute, so the directory to resolve against is never used.
        let path =
            app::ignore_form(&candidate.path, &self.home, &self.home).map_err(EditError::Path)?;
        self.edit_rules(&RuleEdit::Ignore { path })
    }

    /// Reads the rules file again (it may have been edited by hand) and detects again.
    /// Refused while a cleanup is running.
    pub fn reload_rules(&mut self) -> Result<(), EditError> {
        if self.cleaning() {
            return Err(EditError::CleanupRunning);
        }
        self.rules = Rules::load(self.rules.path());
        self.redetect();
        Ok(())
    }

    /// Why nothing may be cleaned, when the rules could not be built.
    fn rules_blocked(&self) -> Result<(), String> {
        match self.rules.blocked() {
            Some(error) => Err(format!(
                "Cleaning is blocked until the rules file is fixed: {error}"
            )),
            None => Ok(()),
        }
    }

    pub fn tree(&self) -> &FileTree {
        &self.scan.tree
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

    /// True once a real cleanup started: the scan no longer describes the disk.
    pub fn is_stale(&self) -> bool {
        self.stale
    }

    /// True while the real run is in progress.
    pub fn is_cleaning(&self) -> bool {
        self.cleaning()
    }

    // --- filter and checkboxes ---

    pub fn filter(&self) -> &Filter {
        &self.filter
    }

    /// The size step: rows below it are not shown and no chip acts on them.
    pub fn set_min_size(&mut self, bytes: u64) {
        self.filter.min_size = bytes;
    }

    /// Adds the rule to the rule filter, or takes it out again.
    pub fn toggle_rule(&mut self, id: &str) {
        match self.filter.rules.iter().position(|rule| rule == id) {
            Some(at) => {
                self.filter.rules.remove(at);
            }
            None => self.filter.rules.push(id.to_string()),
        }
    }

    /// "All rules".
    pub fn clear_rule_filter(&mut self) {
        self.filter.rules.clear();
    }

    fn selecting(&self) -> bool {
        self.stage == Stage::List && !self.stale
    }

    /// The "Include items that cannot be regenerated" opt-in. Turning it off unchecks what
    /// only it made checkable. Does nothing outside the list stage or once the scan is stale.
    pub fn set_include_not_regenerable(&mut self, on: bool) {
        if !self.selecting() {
            return;
        }
        self.filter.include_not_regenerable = on;
        for index in 0..self.candidates.len() {
            if self.cleanability(index).is_err() {
                self.checked[index] = false;
            }
        }
    }

    /// Whether the candidate may be checked right now, and if not, why.
    pub fn cleanability(&self, index: usize) -> Result<(), Exclusion> {
        app::cleanability(&self.candidates[index], self.filter.include_not_regenerable)
    }

    pub fn is_checked(&self, index: usize) -> bool {
        self.checked.get(index).copied().unwrap_or(false)
    }

    /// Flips one checkbox. Does nothing for candidates that may not be cleaned, outside the
    /// list stage, or once the scan is stale.
    pub fn toggle(&mut self, index: usize) {
        if index < self.candidates.len() && self.selecting() && self.cleanability(index).is_ok() {
            self.checked[index] = !self.checked[index];
        }
    }

    /// The checked candidates as the core selects them: a checked flag alone is never enough
    /// to reach the cleaner. Indices into `candidates`.
    fn selection(&self) -> Selection {
        let picked: Vec<usize> = (0..self.candidates.len())
            .filter(|&index| self.checked[index])
            .collect();
        app::select_among(
            &self.candidates,
            &picked,
            self.filter.include_not_regenerable,
        )
    }

    /// (count, bytes) of the checked candidates.
    pub fn selection_total(&self) -> (usize, u64) {
        let selected = self.selection().selected;
        let bytes = selected
            .iter()
            .map(|&index| bytes_of(&self.candidates[index]))
            .sum();
        (selected.len(), bytes)
    }

    /// (risk, count, bytes) for every risk level.
    pub fn risk_totals(&self) -> [(RiskLevel, usize, u64); 4] {
        RISKS.map(|risk| {
            let of_risk = self.candidates.iter().filter(|c| c.risk == risk);
            (risk, of_risk.clone().count(), of_risk.map(bytes_of).sum())
        })
    }

    fn candidate_at(&self, path: &Path) -> Option<&JunkCandidate> {
        self.candidates
            .iter()
            .find(|candidate| candidate.path == path)
    }

    pub fn side_effect_of(&self, path: &Path) -> Option<&str> {
        self.candidate_at(path)
            .map(|candidate| candidate.side_effect.as_str())
    }

    /// True for a candidate that is only cleanable through the "cannot be regenerated" opt-in.
    pub fn is_not_regenerable(&self, path: &Path) -> bool {
        self.candidate_at(path).is_some_and(app::is_not_regenerable)
    }

    pub fn report(&self) -> Option<&CleanupReport> {
        match &self.stage {
            Stage::List => None,
            Stage::Review { report, .. }
            | Stage::Cleaning { report, .. }
            | Stage::Done { report, .. } => Some(report),
        }
    }

    // --- review and cleanup ---

    fn refuse_stale(&self) -> Result<(), String> {
        if self.cleaning() {
            return Err("A cleanup is already running.".into());
        }
        if self.stale {
            return Err("This scan is out of date after the last cleanup. Rescan first.".into());
        }
        Ok(())
    }

    /// The dry run: plans the checked candidates and asks the cleaner what it would do.
    /// Changes nothing on disk.
    pub fn review(&mut self, platform: &dyn Platform) -> Result<(), String> {
        self.rules_blocked()?;
        self.refuse_stale()?;
        if self.stage != Stage::List {
            return Err("A cleanup is already under review.".into());
        }
        let selection = self.selection();
        if selection.selected.is_empty() {
            return Err("Nothing is selected.".into());
        }
        let warnings = Warnings {
            includes_high: selection.includes_high,
            not_regenerable: selection.not_regenerable.len(),
        };
        // The planner takes the selected candidates themselves.
        let selected: Vec<JunkCandidate> = selection
            .selected
            .iter()
            .map(|&index| self.candidates[index].clone())
            .collect();
        let plan = cleaner::plan(self.tree(), &selected);
        let mode = RunMode::DryRun(Disposal::Trash);
        let report = cleaner::execute(&plan, platform, &self.root, &self.home, mode, &mut |_| {});
        self.history_error = record(&self.paths.history_db, &report);
        self.stage = Stage::Review {
            plan,
            report,
            warnings,
        };
        Ok(())
    }

    pub fn cancel_review(&mut self) {
        if matches!(self.stage, Stage::Review { .. }) {
            self.stage = Stage::List;
        }
    }

    /// The confirm of the plan under review: hands out its real run, once. Only valid from
    /// the review stage. From here on the session is stale and in the cleaning stage until
    /// `finish_cleanup`; a second call is refused.
    pub fn begin_cleanup(&mut self) -> Result<CleanupJob, String> {
        self.rules_blocked()?;
        self.refuse_stale()?;
        let Stage::Review {
            plan,
            report,
            warnings,
        } = &self.stage
        else {
            return Err("Review the cleanup before running it.".into());
        };
        let job = CleanupJob {
            plan: plan.clone(),
            root: self.root.clone(),
            home: self.home.clone(),
            history_db: self.paths.history_db.clone(),
        };
        let (count, _) = tally(report, |o| *o == ItemOutcome::WouldTrash);
        // Stale before the job leaves: files may move from now on. The saved scan goes now
        // too, so a run that is cut short cannot leave one that describes the disk before it.
        self.stale = true;
        self.cache_error = app::forget_saved_scan(&self.paths, &self.root);
        self.stage = Stage::Cleaning {
            report: report.clone(),
            warnings: *warnings,
            count,
        };
        Ok(job)
    }

    /// Takes the result of the job `begin_cleanup` handed out. Ignored in any other stage.
    pub fn finish_cleanup(&mut self, outcome: CleanupOutcome) {
        if !self.cleaning() {
            return;
        }
        self.history_error = outcome.history_error;
        self.stage = Stage::Done {
            report: outcome.report,
            available_delta: outcome.available_delta,
        };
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
