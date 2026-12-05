//! One scan on screen and everything done with it: the filter, the checkboxes, the dry-run
//! review, the confirm dialog, the removal, the update of the scan after it (or the rescan,
//! when the core asks for one) and the result notice. No UI types; the platform is always a
//! parameter.
//!
//! Every decision is the core's (`shift_out_core::app`): what may be checked, what a filter
//! selects, how the rules file is loaded and edited, how a cleanup is run, recorded and
//! summed up (`app::run_cleanup`), and what the scan is after it
//! (`app::save_scan_after_cleanup`). This module only keeps the state the screen needs
//! between two clicks.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use shift_out_core::app::{
    self, CleanupRun, DataPaths, EditOutcome, Exclusion, Filter, IgnorePathError, RuleEdit,
    RuleEditError, Rules, Scan, Selection,
};
use shift_out_core::cleaner::{self, RunMode};
use shift_out_core::model::{
    CleanupPlan, CleanupProgress, CleanupReport, Disposal, FileTree, JunkCandidate, RiskLevel,
};
use shift_out_core::platform::{DiskUsage, Platform};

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
    /// The dry run of `plan` is on screen, waiting for Cancel or the remove button.
    Review {
        plan: CleanupPlan,
        report: CleanupReport,
        warnings: Warnings,
    },
    /// The confirm dialog is open over the review. Only here can a real run start.
    Confirm {
        plan: CleanupPlan,
        report: CleanupReport,
        warnings: Warnings,
    },
    /// Step 1 of the run: the confirmed plan is being removed on another thread.
    Removing {
        disposal: Disposal,
        /// Items the dry run said would be removed.
        count: usize,
    },
    /// Step 2: the removal is over and the core is taking the removed items out of the scan
    /// in memory. The disk is not walked.
    Updating,
    /// Step 2 when the core says a fresh scan is required: the root is being scanned again.
    Rescanning,
    /// Step 3: junk is being detected in the scan of step 2. `rescanned` says which step 2
    /// it was: true after a walk of the disk, false after the update in memory.
    FindingJunk { rescanned: bool },
    /// The per-item results of the last cleanup, opened from the result notice.
    Details,
}

/// What the result rows say about one cleaned item besides its outcome. Taken from the
/// candidates when the run is confirmed: in the scan after the run those candidates are gone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemNote {
    pub path: PathBuf,
    pub side_effect: String,
    pub not_regenerable: bool,
}

/// The last real run of this root: what the result notice and its Details screen show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastCleanup {
    pub run: CleanupRun,
    pub notes: Vec<ItemNote>,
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
    /// Shared with the job that works out the scan after a cleanup, off the main thread.
    pub scan: Arc<Scan>,
    /// Sorted by size, largest first.
    pub candidates: Vec<JunkCandidate>,
    checked: Vec<bool>,
    /// The Junk Inspector's filter: size step, rule chips and the "cannot be regenerated"
    /// opt-in. Its risk part stays `Any`; a risk chip supplies the level when it is clicked.
    filter: Filter,
    pub stage: Stage,
    stale: bool,
    /// Set when the dry run of a review could not be written to the history database.
    pub history_error: Option<String>,
    /// Set when the saved scan could not be written.
    pub cache_error: Option<String>,
    /// The last real run, until its notice is dismissed. It moves over to the session of the
    /// scan that follows it.
    last: Option<LastCleanup>,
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

/// The real run of one confirmed plan, to be executed off the main thread. Only
/// `Session::confirm` makes one, and running it consumes it.
#[derive(Debug)]
pub struct CleanupJob {
    plan: CleanupPlan,
    root: PathBuf,
    home: PathBuf,
    paths: DataPaths,
    mode: RunMode,
    notes: Vec<ItemNote>,
}

/// What a finished `CleanupJob` hands back to its session.
#[derive(Debug)]
pub struct CleanupOutcome(LastCleanup);

impl CleanupJob {
    /// The core's cleanup run: it forgets the saved scan, removes the items and records the
    /// run. `on_progress` is the core's callback, once before each item and once at the end.
    pub fn run(
        self,
        platform: &dyn Platform,
        on_progress: &mut dyn FnMut(CleanupProgress),
    ) -> CleanupOutcome {
        let run = app::run_cleanup(
            &self.plan,
            platform,
            &self.paths,
            &self.root,
            &self.home,
            self.mode,
            on_progress,
        );
        CleanupOutcome(LastCleanup {
            run,
            notes: self.notes,
        })
    }
}

/// Step 2 of a run, to be executed off the main thread: the scan the cleanup ran on and the
/// report of the run. Only `Session::finish_removal` makes one, and running it consumes it.
#[derive(Debug)]
pub struct UpdateJob {
    home: PathBuf,
    root: PathBuf,
    paths: DataPaths,
    scan: Arc<Scan>,
    report: CleanupReport,
}

impl UpdateJob {
    /// The core's scan after the cleanup: worked out in memory, without walking the disk, and
    /// saved. `None` when the core says a fresh scan is required.
    fn update(&self) -> Option<Scan> {
        app::save_scan_after_cleanup(&self.paths, &self.scan, &self.report)
    }

    /// Steps 2 and 3 of a run: the updated scan, then junk detection in it. Returns the
    /// session to put on screen, or `None` when the core says a fresh scan is required.
    /// `on_updated` is called once the scan is updated and detection starts.
    pub fn run(self, on_updated: &mut dyn FnMut()) -> Option<Session> {
        let updated = self.update()?;
        // The scan from before the cleanup is not needed here any more.
        drop(self.scan);
        on_updated();
        Some(Session::new(self.home, self.root, self.paths, updated))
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
            scan: Arc::new(scan),
            candidates,
            checked,
            filter: Filter::listing(),
            stage: Stage::List,
            stale: false,
            history_error: None,
            last: None,
            rules,
        }
    }

    /// Detects again in the tree already in memory, after the rules changed. The candidates
    /// are different ones now, so nothing stays checked, a review in progress (with its
    /// dialog) is dropped and rule chips of rules without candidates are released. After a
    /// real cleanup the tree is out of date and is left alone until the scan that follows it.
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

    /// True from the confirm until the list is back: removing, updating the scan or
    /// rescanning, and finding junk.
    fn busy(&self) -> bool {
        matches!(
            self.stage,
            Stage::Removing { .. }
                | Stage::Updating
                | Stage::Rescanning
                | Stage::FindingJunk { .. }
        )
    }

    /// Saves one change to the rules file, then detects again. Does not scan. If the change
    /// cannot be saved, nothing changes. Refused while a cleanup run is in progress.
    pub fn edit_rules(&mut self, edit: &RuleEdit) -> Result<(), EditError> {
        if self.busy() {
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
    /// Refused while a cleanup run is in progress.
    pub fn reload_rules(&mut self) -> Result<(), EditError> {
        if self.busy() {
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
        self.tree().node(self.tree().root_id).allocated_size()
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

    /// True while the cleanup run is on screen: removing, updating the scan or rescanning, and
    /// finding junk. Nothing that changes the rules, the selection or the scan may start
    /// meanwhile.
    pub fn is_busy(&self) -> bool {
        self.busy()
    }

    /// True while items are being removed. The window stays open until this is over.
    pub fn is_removing(&self) -> bool {
        matches!(self.stage, Stage::Removing { .. })
    }

    /// True while the rescan after a removal is running (walking the disk or finding junk in
    /// what it found). Only this part of a run can be stopped.
    pub fn is_rescanning(&self) -> bool {
        matches!(
            self.stage,
            Stage::Rescanning | Stage::FindingJunk { rescanned: true }
        )
    }

    /// True while the scan is being updated in memory after a removal, and while junk is
    /// being found in the updated scan.
    pub fn is_updating(&self) -> bool {
        matches!(
            self.stage,
            Stage::Updating | Stage::FindingJunk { rescanned: false }
        )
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

    fn note_at(&self, path: &Path) -> Option<&ItemNote> {
        let notes = &self.last.as_ref()?.notes;
        notes.iter().find(|note| note.path == path)
    }

    /// The side effect of a reviewed or cleaned item.
    pub fn side_effect_of(&self, path: &Path) -> Option<&str> {
        match self.stage {
            Stage::Details => self.note_at(path).map(|note| note.side_effect.as_str()),
            _ => self
                .candidate_at(path)
                .map(|candidate| candidate.side_effect.as_str()),
        }
    }

    /// True for an item that is only cleanable through the "cannot be regenerated" opt-in.
    pub fn is_not_regenerable(&self, path: &Path) -> bool {
        match self.stage {
            Stage::Details => self.note_at(path).is_some_and(|note| note.not_regenerable),
            _ => self.candidate_at(path).is_some_and(app::is_not_regenerable),
        }
    }

    /// The report on screen: the dry run under review, or the last run in its Details screen.
    pub fn report(&self) -> Option<&CleanupReport> {
        match &self.stage {
            Stage::Review { report, .. } | Stage::Confirm { report, .. } => Some(report),
            Stage::Details => self.last.as_ref().map(|last| &last.run.report),
            Stage::List
            | Stage::Removing { .. }
            | Stage::Updating
            | Stage::Rescanning
            | Stage::FindingJunk { .. } => None,
        }
    }

    /// The last real run, for the result notice. `None` once the notice is dismissed.
    pub fn last_cleanup(&self) -> Option<&CleanupRun> {
        self.last.as_ref().map(|last| &last.run)
    }

    // --- review ---

    fn refuse_stale(&self) -> Result<(), String> {
        if self.busy() {
            return Err("A cleanup is already running.".into());
        }
        if self.stale {
            return Err("This scan is out of date after the last cleanup. Rescan first.".into());
        }
        Ok(())
    }

    /// The dry run: plans the checked candidates and asks the core what a permanent deletion
    /// would do with each. Changes nothing on disk.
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
        let mode = RunMode::DryRun(Disposal::default());
        let (root, home) = (&self.root, &self.home);
        let run = app::run_cleanup(&plan, platform, &self.paths, root, home, mode, &mut |_| {});
        self.history_error = run.history_error;
        self.stage = Stage::Review {
            plan,
            report: run.report,
            warnings,
        };
        Ok(())
    }

    /// Cancel on the review screen: back to the list. Not while the dialog is open.
    pub fn cancel_review(&mut self) {
        if matches!(self.stage, Stage::Review { .. }) {
            self.stage = Stage::List;
        }
    }

    /// Items and bytes the dry run on screen says a run would remove.
    pub fn would_remove(&self) -> app::Tally {
        match &self.stage {
            Stage::Review { report, .. } | Stage::Confirm { report, .. } => {
                app::summarize(report).deleted
            }
            _ => app::Tally::default(),
        }
    }

    /// The warnings of the plan under review.
    pub fn warnings(&self) -> Warnings {
        match &self.stage {
            Stage::Review { warnings, .. } | Stage::Confirm { warnings, .. } => *warnings,
            _ => Warnings::default(),
        }
    }

    // --- confirm dialog ---

    /// The remove button of the review: opens the confirm dialog. Starts nothing.
    pub fn open_confirm(&mut self) -> Result<(), String> {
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
        if app::summarize(report).deleted.items == 0 {
            return Err("The dry run found nothing that can be removed.".into());
        }
        self.stage = Stage::Confirm {
            plan: plan.clone(),
            report: report.clone(),
            warnings: *warnings,
        };
        Ok(())
    }

    /// Cancel or Escape in the dialog: back to the review, with nothing changed.
    pub fn close_confirm(&mut self) {
        if let Stage::Confirm {
            plan,
            report,
            warnings,
        } = &self.stage
        {
            self.stage = Stage::Review {
                plan: plan.clone(),
                report: report.clone(),
                warnings: *warnings,
            };
        }
    }

    pub fn is_confirming(&self) -> bool {
        matches!(self.stage, Stage::Confirm { .. })
    }

    /// A button of the confirm dialog: hands out the real run of the plan under review, once.
    /// Only valid while the dialog is open. From here on the session is stale and busy; a
    /// second call is refused. `mode` is the dialog's choice and is never a dry run.
    pub fn confirm(&mut self, mode: RunMode) -> Result<CleanupJob, String> {
        self.rules_blocked()?;
        self.refuse_stale()?;
        let Stage::Confirm { plan, report, .. } = &self.stage else {
            return Err("Confirm the cleanup in the dialog before running it.".into());
        };
        if mode.is_dry_run() {
            return Err("The confirm dialog starts a real run, not a dry run.".into());
        }
        let notes = plan
            .items
            .iter()
            .filter_map(|item| self.candidate_at(&item.path))
            .map(|candidate| ItemNote {
                path: candidate.path.clone(),
                side_effect: candidate.side_effect.clone(),
                not_regenerable: app::is_not_regenerable(candidate),
            })
            .collect();
        let job = CleanupJob {
            plan: plan.clone(),
            root: self.root.clone(),
            home: self.home.clone(),
            paths: self.paths.clone(),
            mode,
            notes,
        };
        let count = app::summarize(report).deleted.items;
        // Stale before the job leaves: files go from now on.
        self.stale = true;
        self.last = None;
        self.stage = Stage::Removing {
            disposal: mode.disposal(),
            count,
        };
        Ok(job)
    }

    // --- the run: removing, updating the scan (or rescanning), finding junk ---

    /// Takes the result of the job `confirm` handed out and moves on to step 2. Ignored in
    /// any other stage. The job it returns works out the scan after the cleanup; the caller
    /// has to run it now, off the main thread.
    pub fn finish_removal(&mut self, outcome: CleanupOutcome) -> Option<UpdateJob> {
        if !self.is_removing() {
            return None;
        }
        let job = UpdateJob {
            home: self.home.clone(),
            root: self.root.clone(),
            paths: self.paths.clone(),
            scan: self.scan.clone(),
            report: outcome.0.run.report.clone(),
        };
        self.last = Some(outcome.0);
        self.stage = Stage::Updating;
        Some(job)
    }

    /// The update job gave no scan: the core says a fresh scan is required. True when the
    /// caller has to start the rescan now.
    pub fn rescan_required(&mut self) -> bool {
        if self.stage != Stage::Updating {
            return false;
        }
        self.stage = Stage::Rescanning;
        true
    }

    /// Step 2 is over; junk is being detected in the updated scan, or in the new one.
    pub fn finding_junk(&mut self) {
        match self.stage {
            Stage::Updating => self.stage = Stage::FindingJunk { rescanned: false },
            Stage::Rescanning => self.stage = Stage::FindingJunk { rescanned: true },
            _ => {}
        }
    }

    /// The rescan was stopped or gave no scan: back to the list of this scan, which stays
    /// stale, so nothing can be cleaned until a scan completes. The result notice stays.
    pub fn rescan_stopped(&mut self) {
        if self.is_rescanning() {
            self.stage = Stage::List;
        }
    }

    /// Puts this session, built from a new scan or from the scan updated after a cleanup, in
    /// the place of `previous`. The size step is a view setting and outlives every scan.
    /// After a cleanup of `previous`, when this is a scan of the same root, the rest of the
    /// filter is kept too (rule chips only for rules that still have candidates, so no chip is
    /// left that nobody can switch off) and the result notice moves over. The checked set
    /// stays the core's default selection of the new candidates.
    pub fn after(mut self, previous: Session) -> Session {
        self.filter.min_size = previous.filter.min_size;
        if previous.stale && previous.root == self.root {
            let candidates = &self.candidates;
            self.filter.rules = previous.filter.rules;
            self.filter
                .rules
                .retain(|id| candidates.iter().any(|c| &c.rule_id == id));
            self.filter.include_not_regenerable = previous.filter.include_not_regenerable;
            self.last = previous.last;
        }
        self
    }

    // --- result notice ---

    /// "Details" on the result notice: the per-item results of the last run.
    pub fn open_details(&mut self) {
        if self.stage == Stage::List && self.last.is_some() {
            self.stage = Stage::Details;
        }
    }

    /// "Back" on the Details screen.
    pub fn close_details(&mut self) {
        if self.stage == Stage::Details {
            self.stage = Stage::List;
        }
    }

    /// Dismisses the result notice, and with it the way to its Details.
    pub fn dismiss_notice(&mut self) {
        if matches!(self.stage, Stage::List | Stage::Details) {
            self.last = None;
            self.stage = Stage::List;
        }
    }
}

#[cfg(test)]
mod tests;
