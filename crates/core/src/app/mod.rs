//! The application layer: every decision both clients share. Which candidates may be cleaned,
//! how filters select them, how the user's rules file is loaded and edited, when a scan is
//! saved and forgotten, how a cleanup is run, recorded and summed up, what the scan is after
//! it, how a tree splits into storage categories, and where the app's data lives. The CLI and the desktop app are two presentations of this module; neither decides
//! any of this itself. See `spec/architecture.md`.

pub mod categories;
pub mod cleanup;
pub mod paths;
pub mod rules;
pub mod scan;
pub mod selection;

pub use categories::{
    Category, CategoryError, CategorySet, Child, FilteredView, Folder, MAX_FOLDERS, Usage,
    breakdown,
};
pub use cleanup::{CleanupRun, Summary, Tally, run_cleanup, summarize};
pub use paths::DataPaths;
pub use rules::{EditOutcome, IgnorePathError, RuleEdit, RuleEditError, Rules, ignore_form};
pub use scan::{
    Scan, ScanSource, forget_saved_scan, forget_saved_scan_after, load_saved_scan,
    prune_saved_scans, save_scan_after_cleanup, scan, scan_after_cleanup,
};
pub use selection::{
    Exclusion, Filter, RiskError, RiskFilter, Selection, SizeError, UnknownRule, cleanability,
    exclusion_reason, is_not_regenerable, managed_command, matches, parse_risk_level, parse_risks,
    parse_size, reclaimable_bytes, select, select_among, shared_bytes, shared_explanation,
    size_on_disk_bytes, human_size, validate_rule_ids,
};
