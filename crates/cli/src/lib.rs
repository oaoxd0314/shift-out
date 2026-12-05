//! Command logic of the `shift-out` binary. Everything here takes the platform, stdin and
//! stdout as parameters so tests can run it against a fake home with a fake Trash.

use std::error::Error;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{SystemTime, UNIX_EPOCH};

use clap::{Parser, Subcommand};
use shift_out_core::cleaner;
use shift_out_core::detector::{self, RuleSet};
use shift_out_core::model::{
    CleanupStrategy, ItemOutcome, JunkCandidate, JunkCategory, ManagedAction, Regenerability,
    RiskLevel, ScanProgress,
};
use shift_out_core::platform::Platform;
use shift_out_core::scanner::{self, ScanOptions, ScanResult};
use shift_out_core::storage::History;

/// Find and safely remove what inflates macOS "System Data".
#[derive(Parser, Debug)]
#[command(name = "shift-out", version, about)]
pub struct Cli {
    /// Home directory: expands `~` in the junk rules and is the default scan root
    /// [default: $HOME]
    #[arg(long, global = true, value_name = "DIR")]
    pub home: Option<PathBuf>,

    /// Cleanup history database
    /// [default: <home>/Library/Application Support/shift-out/history.db]
    #[arg(long, global = true, value_name = "FILE")]
    pub db: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Scan a directory and show where the space goes (read-only)
    Scan {
        /// Directory to scan [default: the home directory]
        path: Option<PathBuf>,
        /// How many of the largest direct children to list
        #[arg(long, value_name = "N", default_value_t = 20)]
        top: usize,
    },
    /// List junk candidates with the reason, risk and side effect of each (read-only)
    Junk {
        /// Directory to scan [default: the home directory]
        path: Option<PathBuf>,
        /// Print the candidates as JSON instead of a table
        #[arg(long)]
        json: bool,
    },
    /// Move low-risk junk to the Trash. Dry run unless --execute is given
    Clean {
        /// Directory to scan; nothing outside it is ever touched [default: the home directory]
        path: Option<PathBuf>,
        /// Also select medium-risk candidates (high and protected are never selected)
        #[arg(long)]
        include_medium: bool,
        /// Really move the selected items to the Trash, after you type `yes`
        #[arg(long)]
        execute: bool,
        /// With --execute: skip the confirmation prompt (for scripts)
        #[arg(long, requires = "execute")]
        yes: bool,
    },
    /// Show past cleanup runs, newest first
    History,
}

type CliResult<T> = Result<T, Box<dyn Error>>;

/// Runs one command. `Ok(false)` means the command ran but at least one item failed.
pub fn run(
    cli: &Cli,
    platform: &dyn Platform,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> CliResult<bool> {
    // Canonical paths throughout: rules are matched by path prefix, so `..` or a symlinked
    // root must resolve to the same spelling as the home the rules expand `~` to.
    let resolve = |path: &Path| {
        path.canonicalize()
            .map_err(|err| format!("{}: {err}", path.display()))
    };
    let home = match &cli.home {
        Some(home) => resolve(home)?,
        None => resolve(Path::new(
            &std::env::var_os("HOME").ok_or("HOME is not set; pass --home")?,
        ))?,
    };
    let db = cli
        .db
        .clone()
        .unwrap_or_else(|| home.join("Library/Application Support/shift-out/history.db"));
    let root_of = |path: &Option<PathBuf>| match path {
        Some(path) => resolve(path),
        None => Ok(home.clone()),
    };

    match &cli.command {
        Command::Scan { path, top } => {
            cmd_scan(&root_of(path)?, *top, platform, out)?;
            Ok(true)
        }
        Command::Junk { path, json } => {
            cmd_junk(&root_of(path)?, &home, *json, out)?;
            Ok(true)
        }
        Command::Clean {
            path,
            include_medium,
            execute,
            yes,
        } => {
            let opts = CleanOptions {
                include_medium: *include_medium,
                execute: *execute,
                yes: *yes,
            };
            cmd_clean(&root_of(path)?, &home, &db, opts, platform, input, out)
        }
        Command::History => {
            cmd_history(&home, &db, out)?;
            Ok(true)
        }
    }
}

// --- scan ---

fn scan_with_progress(root: &Path) -> ScanResult {
    let tty = std::io::stderr().is_terminal();
    let mut on_progress = |p: ScanProgress| {
        if tty {
            let dir = p.current_dir.to_string_lossy();
            let skip = dir.chars().count().saturating_sub(50);
            let tail: String = dir.chars().skip(skip).collect();
            eprint!(
                "\r\x1b[K{} entries, {}  {tail}",
                p.scanned_entries,
                human(p.scanned_bytes)
            );
        }
    };
    let result = scanner::scan(
        root,
        &ScanOptions::default(),
        &AtomicBool::new(false),
        &mut on_progress,
    );
    if tty {
        eprint!("\r\x1b[K");
    }
    result
}

fn warn_incomplete(result: &ScanResult, out: &mut dyn Write) -> std::io::Result<()> {
    if result.complete {
        return Ok(());
    }
    const SHOWN: usize = 5;
    writeln!(
        out,
        "WARNING: scan incomplete: {} location(s) could not be read, sizes below are a lower bound.",
        result.errors.len()
    )?;
    for err in result.errors.iter().take(SHOWN) {
        writeln!(out, "  {}: {}", err.path.display(), err.message)?;
    }
    if result.errors.len() > SHOWN {
        writeln!(out, "  ... and {} more", result.errors.len() - SHOWN)?;
    }
    writeln!(out)
}

fn cmd_scan(
    root: &Path,
    top: usize,
    platform: &dyn Platform,
    out: &mut dyn Write,
) -> CliResult<()> {
    let result = scan_with_progress(root);
    let tree = &result.tree;
    let covered = tree.node(tree.root_id).allocated_size;

    writeln!(
        out,
        "Scanned {}: {} entries, {} on disk\n",
        root.display(),
        tree.nodes.len(),
        human(covered)
    )?;

    let mut children: Vec<_> = tree
        .children(tree.root_id)
        .iter()
        .map(|&id| tree.node(id))
        .collect();
    children.sort_by_key(|node| std::cmp::Reverse(node.allocated_size));
    writeln!(out, "Largest {} of {} items:", top.min(children.len()), children.len())?;
    for node in children.iter().take(top) {
        writeln!(
            out,
            "{:>10}  {}",
            human(node.allocated_size),
            node.name.to_string_lossy()
        )?;
    }
    writeln!(out)?;

    warn_incomplete(&result, out)?;

    let usage = platform.disk_usage(root)?;
    let used = usage.total_bytes.saturating_sub(usage.free_bytes);
    writeln!(out, "Volume:")?;
    writeln!(out, "{:>10}  used on the volume", human(used))?;
    writeln!(out, "{:>10}  covered by this scan", human(covered))?;
    writeln!(
        out,
        "{:>10}  not covered by this scan (other folders, unreadable locations, snapshots)",
        human(used.saturating_sub(covered))
    )?;
    Ok(())
}

// --- junk ---

fn detect(result: &ScanResult, home: &Path) -> CliResult<Vec<JunkCandidate>> {
    Ok(detector::detect(&result.tree, &RuleSet::builtin()?, home))
}

/// What `clean` selects. Default: trashable, Low risk and not irreplaceable.
/// `--include-medium` adds Medium and lifts the regenerability condition.
/// Never High or Protected.
fn selected_by_clean(candidate: &JunkCandidate, include_medium: bool) -> bool {
    if candidate.cleanup_strategy != CleanupStrategy::MoveToTrash {
        return false;
    }
    match candidate.risk {
        RiskLevel::Low => {
            include_medium || candidate.regenerability != Regenerability::NotRegenerable
        }
        RiskLevel::Medium => include_medium,
        RiskLevel::High | RiskLevel::Protected => false,
    }
}

fn cmd_junk(root: &Path, home: &Path, json: bool, out: &mut dyn Write) -> CliResult<()> {
    let result = scan_with_progress(root);
    let candidates = detect(&result, home)?;

    if json {
        warn_incomplete(&result, &mut std::io::stderr())?;
        return Ok(write_json(&candidates, out)?);
    }

    warn_incomplete(&result, out)?;
    if candidates.is_empty() {
        writeln!(out, "No junk candidates found under {}.", root.display())?;
        return Ok(());
    }

    writeln!(out, "{:>10}  {:<9}  {:<26}  PATH", "SIZE", "RISK", "RULE")?;
    for c in &candidates {
        writeln!(
            out,
            "{:>10}  {:<9}  {:<26}  {}",
            human(bytes_of(c)),
            risk_label(c.risk),
            c.rule_name,
            tilde(&c.path, home)
        )?;
        writeln!(out, "{:12}why:     {}", "", c.reasons.join("; "))?;
        writeln!(out, "{:12}effect:  {}", "", c.side_effect)?;
        writeln!(out, "{:12}cleanup: {}", "", strategy_text(c.cleanup_strategy))?;
    }

    writeln!(out, "\nTotals by risk:")?;
    for risk in [
        RiskLevel::Low,
        RiskLevel::Medium,
        RiskLevel::High,
        RiskLevel::Protected,
    ] {
        let of_risk: Vec<_> = candidates.iter().filter(|c| c.risk == risk).collect();
        writeln!(
            out,
            "{:>10}  {:<9}  {} item(s)",
            human(of_risk.iter().map(|c| bytes_of(c)).sum()),
            risk_label(risk),
            of_risk.len()
        )?;
    }
    let default: Vec<_> = candidates
        .iter()
        .filter(|c| selected_by_clean(c, false))
        .collect();
    writeln!(
        out,
        "\n`shift-out clean` would move {} item(s), {}, to the Trash by default (low risk, regenerable).",
        default.len(),
        human(default.iter().map(|c| bytes_of(c)).sum())
    )?;
    Ok(())
}

fn write_json(candidates: &[JunkCandidate], out: &mut dyn Write) -> std::io::Result<()> {
    writeln!(out, "[")?;
    for (i, c) in candidates.iter().enumerate() {
        let reasons: Vec<String> = c.reasons.iter().map(|r| json_str(r)).collect();
        let bytes = c
            .estimated_reclaimable_bytes
            .map_or("null".to_string(), |b| b.to_string());
        writeln!(
            out,
            "  {{\"path\": {}, \"rule_id\": {}, \"rule_name\": {}, \"category\": {}, \"risk\": {}, \
             \"reasons\": [{}], \"side_effect\": {}, \"regenerability\": {}, \
             \"estimated_reclaimable_bytes\": {}, \"cleanup_strategy\": {}}}{}",
            json_str(&c.path.to_string_lossy()),
            json_str(&c.rule_id),
            json_str(&c.rule_name),
            json_str(category_label(c.category)),
            json_str(risk_label(c.risk)),
            reasons.join(", "),
            json_str(&c.side_effect),
            json_str(regenerability_label(c.regenerability)),
            bytes,
            json_str(&strategy_id(c.cleanup_strategy)),
            if i + 1 < candidates.len() { "," } else { "" }
        )?;
    }
    writeln!(out, "]")
}

fn json_str(s: &str) -> String {
    let mut quoted = String::with_capacity(s.len() + 2);
    quoted.push('"');
    for ch in s.chars() {
        match ch {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            c if (c as u32) < 0x20 => quoted.push_str(&format!("\\u{:04x}", c as u32)),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

// --- clean ---

struct CleanOptions {
    include_medium: bool,
    execute: bool,
    yes: bool,
}

fn cmd_clean(
    root: &Path,
    home: &Path,
    db: &Path,
    opts: CleanOptions,
    platform: &dyn Platform,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> CliResult<bool> {
    let result = scan_with_progress(root);
    warn_incomplete(&result, out)?;
    let selected: Vec<JunkCandidate> = detect(&result, home)?
        .into_iter()
        .filter(|c| selected_by_clean(c, opts.include_medium))
        .collect();
    let plan = cleaner::plan(&result.tree, &selected);
    let planned_bytes: u64 = plan.items.iter().map(|item| item.bytes).sum();

    if plan.items.is_empty() {
        writeln!(out, "Nothing to clean under {}.", root.display())?;
    }

    if !opts.execute {
        let report = cleaner::execute(&plan, platform, root, home, true);
        print_outcomes(&report.results, Some(&selected), home, out)?;
        let would: Vec<_> = report
            .results
            .iter()
            .filter(|(_, outcome)| *outcome == ItemOutcome::WouldTrash)
            .collect();
        writeln!(
            out,
            "\nDRY RUN: nothing was changed. {} of {} item(s), {}, would be moved to the Trash.",
            would.len(),
            report.results.len(),
            human(would.iter().map(|(item, _)| item.bytes).sum())
        )?;
        writeln!(out, "Re-run with --execute to do it.")?;
        History::open(db)?.record(&report)?;
        return Ok(true);
    }

    writeln!(out, "Plan: move to the Trash")?;
    for item in &plan.items {
        writeln!(
            out,
            "{:>10}  {:<9}  {}",
            human(item.bytes),
            risk_label(item.risk),
            tilde(&item.path, home)
        )?;
        explain(&item.path, &selected, 12, out)?;
    }
    writeln!(out, "{:>10}  total, {} item(s)", human(planned_bytes), plan.items.len())?;

    if !opts.yes && !plan.items.is_empty() {
        write!(out, "\nType `yes` to move these items to the Trash: ")?;
        out.flush()?;
        let mut answer = String::new();
        input.read_line(&mut answer)?;
        if answer.trim() != "yes" {
            writeln!(out, "\nAborted: nothing was changed.")?;
            return Ok(true);
        }
    }

    let before = platform.disk_usage(root).ok();
    let report = cleaner::execute(&plan, platform, root, home, false);
    let after = platform.disk_usage(root).ok();
    // Recorded before anything else can fail: the files have already moved.
    let recorded = History::open(db).and_then(|history| history.record(&report));

    writeln!(out, "\nResult:")?;
    print_outcomes(&report.results, None, home, out)?;

    let count = |pred: fn(&ItemOutcome) -> bool| {
        report.results.iter().filter(|(_, o)| pred(o)).count()
    };
    let trashed_bytes: u64 = report
        .results
        .iter()
        .filter(|(_, outcome)| *outcome == ItemOutcome::Trashed)
        .map(|(item, _)| item.bytes)
        .sum();
    let failed = count(|o| matches!(o, ItemOutcome::Failed(_)));
    writeln!(out, "\nSummary:")?;
    writeln!(out, "{:>10}  selected, {} item(s)", human(planned_bytes), plan.items.len())?;
    writeln!(
        out,
        "{:>10}  moved to the Trash, {} item(s)",
        human(trashed_bytes),
        count(|o| *o == ItemOutcome::Trashed)
    )?;
    writeln!(
        out,
        "{:>10}  skipped: {}, failed: {failed}, not executed: {}",
        "",
        count(|o| matches!(o, ItemOutcome::Skipped(_))),
        count(|o| matches!(o, ItemOutcome::NotExecuted(_)))
    )?;
    writeln!(
        out,
        "\nNo space is freed yet: the items stay in the Trash until you empty it."
    )?;
    if let (Some(before), Some(after)) = (before, after) {
        let delta = after.available_bytes as i128 - before.available_bytes as i128;
        writeln!(
            out,
            "Observed change in available space: {}{} (an observation, not a guarantee: other \
             processes and snapshots affect it).",
            if delta < 0 { "-" } else { "+" },
            human(delta.unsigned_abs() as u64)
        )?;
    }
    recorded?;
    Ok(failed == 0)
}

/// Reasons and side effect of the candidate at `path`, as indented lines.
fn explain(
    path: &Path,
    candidates: &[JunkCandidate],
    indent: usize,
    out: &mut dyn Write,
) -> std::io::Result<()> {
    if let Some(c) = candidates.iter().find(|c| c.path == path) {
        writeln!(out, "{:indent$}why:     {}", "", c.reasons.join("; "))?;
        writeln!(out, "{:indent$}effect:  {}", "", c.side_effect)?;
    }
    Ok(())
}

/// `explain_from`: when given, each item is followed by its reasons and side effect.
fn print_outcomes(
    results: &[(shift_out_core::model::CleanupItem, ItemOutcome)],
    explain_from: Option<&[JunkCandidate]>,
    home: &Path,
    out: &mut dyn Write,
) -> std::io::Result<()> {
    for (item, outcome) in results {
        let (label, reason) = outcome_parts(outcome);
        writeln!(
            out,
            "{:<12}  {:>10}  {:<9}  {}",
            label,
            human(item.bytes),
            risk_label(item.risk),
            tilde(&item.path, home)
        )?;
        if let Some(reason) = reason {
            writeln!(out, "{:14}reason:  {reason}", "")?;
        }
        if let Some(candidates) = explain_from {
            explain(&item.path, candidates, 14, out)?;
        }
    }
    Ok(())
}

// --- history ---

fn cmd_history(home: &Path, db: &Path, out: &mut dyn Write) -> CliResult<()> {
    let entries = History::open(db)?.list()?;
    if entries.is_empty() {
        writeln!(out, "No cleanup runs recorded in {}.", db.display())?;
        return Ok(());
    }
    writeln!(
        out,
        "{:<20}  {:<7}  {:<12}  {:>10}  PATH",
        "TIME (UTC)", "MODE", "OUTCOME", "SIZE"
    )?;
    for entry in entries {
        let (label, reason) = outcome_parts(&entry.outcome);
        writeln!(
            out,
            "{:<20}  {:<7}  {:<12}  {:>10}  {}{}",
            utc(entry.started_at),
            if entry.dry_run { "dry-run" } else { "execute" },
            label,
            human(entry.bytes),
            tilde(&entry.path, home),
            reason.map_or(String::new(), |r| format!("  ({r})"))
        )?;
    }
    Ok(())
}

// --- formatting ---

fn bytes_of(candidate: &JunkCandidate) -> u64 {
    candidate.estimated_reclaimable_bytes.unwrap_or(0)
}

/// Decimal units, like Finder and the macOS storage settings.
fn human(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1000.0;
    let mut unit = 0;
    while value >= 999.95 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

fn tilde(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

fn utc(time: SystemTime) -> String {
    let secs = time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (days, rem) = (secs / 86400, secs % 86400);
    // Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

fn outcome_parts(outcome: &ItemOutcome) -> (&'static str, Option<&str>) {
    match outcome {
        ItemOutcome::Trashed => ("trashed", None),
        ItemOutcome::WouldTrash => ("would trash", None),
        ItemOutcome::Skipped(reason) => ("skipped", Some(reason)),
        ItemOutcome::Failed(reason) => ("FAILED", Some(reason)),
        ItemOutcome::NotExecuted(reason) => ("not executed", Some(reason)),
    }
}

fn risk_label(risk: RiskLevel) -> &'static str {
    match risk {
        RiskLevel::Low => "low",
        RiskLevel::Medium => "medium",
        RiskLevel::High => "high",
        RiskLevel::Protected => "protected",
    }
}

fn category_label(category: JunkCategory) -> &'static str {
    match category {
        JunkCategory::Cache => "cache",
        JunkCategory::Logs => "logs",
        JunkCategory::Trash => "trash",
        JunkCategory::Developer => "developer",
        JunkCategory::AppLeftover => "app_leftover",
        JunkCategory::Backup => "backup",
        JunkCategory::System => "system",
        JunkCategory::Other => "other",
    }
}

fn regenerability_label(regenerability: Regenerability) -> &'static str {
    match regenerability {
        Regenerability::Regenerable => "regenerable",
        Regenerability::ConditionallyRegenerable => "conditional",
        Regenerability::NotRegenerable => "not_regenerable",
        Regenerability::Unknown => "unknown",
    }
}

fn managed_tool(action: ManagedAction) -> (&'static str, &'static str) {
    match action {
        ManagedAction::DockerPrune => ("docker_prune", "docker system prune"),
        ManagedAction::SimctlDeleteUnavailable => {
            ("simctl_delete_unavailable", "xcrun simctl delete unavailable")
        }
        ManagedAction::TmutilDeleteLocalSnapshots => {
            ("tmutil_delete_local_snapshots", "tmutil deletelocalsnapshots")
        }
        ManagedAction::PnpmStorePrune => ("pnpm_store_prune", "pnpm store prune"),
        ManagedAction::NpmCacheClean => ("npm_cache_clean", "npm cache clean --force"),
        ManagedAction::EmptyTrash => ("empty_trash", "emptying the Trash in Finder"),
    }
}

fn strategy_id(strategy: CleanupStrategy) -> String {
    match strategy {
        CleanupStrategy::MoveToTrash => "move_to_trash".into(),
        CleanupStrategy::PermanentDelete => "permanent_delete".into(),
        CleanupStrategy::InspectOnly => "inspect_only".into(),
        CleanupStrategy::ManagedOperation(action) => format!("managed:{}", managed_tool(action).0),
    }
}

fn strategy_text(strategy: CleanupStrategy) -> String {
    match strategy {
        CleanupStrategy::MoveToTrash => "move to Trash".into(),
        CleanupStrategy::PermanentDelete => {
            "permanent delete (not run by this version)".into()
        }
        CleanupStrategy::InspectOnly => "inspect only, never cleaned by this tool".into(),
        CleanupStrategy::ManagedOperation(action) => format!(
            "managed by `{}` (not run by this version)",
            managed_tool(action).1
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(
        risk: RiskLevel,
        regenerability: Regenerability,
        cleanup_strategy: CleanupStrategy,
    ) -> JunkCandidate {
        JunkCandidate {
            node_id: 0,
            path: PathBuf::from("/x"),
            rule_id: "r".into(),
            rule_name: "R".into(),
            category: JunkCategory::Other,
            risk,
            reasons: Vec::new(),
            side_effect: String::new(),
            regenerability,
            estimated_reclaimable_bytes: None,
            cleanup_strategy,
        }
    }

    #[test]
    fn clean_selection_by_risk_regenerability_and_strategy() {
        use CleanupStrategy::*;
        use Regenerability::*;
        use RiskLevel::*;
        // (risk, regenerability, strategy, selected by default, selected with --include-medium)
        let cases = [
            (Low, Regenerable, MoveToTrash, true, true),
            (Low, ConditionallyRegenerable, MoveToTrash, true, true),
            (Low, Unknown, MoveToTrash, true, true),
            (Low, NotRegenerable, MoveToTrash, false, true),
            (Medium, Regenerable, MoveToTrash, false, true),
            (Medium, NotRegenerable, MoveToTrash, false, true),
            (High, Regenerable, MoveToTrash, false, false),
            (Protected, Regenerable, MoveToTrash, false, false),
            (Low, Regenerable, InspectOnly, false, false),
            (Low, Regenerable, PermanentDelete, false, false),
            (Low, Regenerable, ManagedOperation(ManagedAction::EmptyTrash), false, false),
            (Medium, Regenerable, ManagedOperation(ManagedAction::NpmCacheClean), false, false),
        ];
        for (risk, regenerability, strategy, default, with_medium) in cases {
            let c = candidate(risk, regenerability, strategy);
            assert_eq!(selected_by_clean(&c, false), default, "{c:?}");
            assert_eq!(selected_by_clean(&c, true), with_medium, "{c:?}");
        }
    }
}
