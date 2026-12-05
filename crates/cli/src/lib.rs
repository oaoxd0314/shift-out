//! The `shift-out` binary as a presentation of `shift_out_core::app`: argument parsing, calls
//! into the core, output formatting. What may be selected, how the rules file is loaded and
//! edited and when a scan is saved are decided in the core, never here. Everything takes the
//! platform, stdin and stdout as parameters so tests can run it against a fake home with a
//! fake platform.

use std::error::Error;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{SystemTime, UNIX_EPOCH};

use clap::{Args, Parser, Subcommand};
use shift_out_core::app::{
    self, CategorySet, DataPaths, EditOutcome, Exclusion, Filter, FilteredView, MAX_FOLDERS, RiskFilter,
    RuleEdit, RuleEditError, Rules, Scan, ScanSource,
};
use shift_out_core::cleaner::{self, RunMode};
use shift_out_core::model::{
    CleanupProgress, CleanupStrategy, Disposal, ItemOutcome, JunkCandidate, JunkCategory,
    ManagedAction, Regenerability, RiskLevel, ScanProgress,
};
use shift_out_core::platform::Platform;
use shift_out_core::scanner::ScanOptions;
use shift_out_core::storage::History;

const EXAMPLES: &str = "\
EXAMPLES:
  shift-out scan ~/Library --top 10
      Show the storage categories and the 10 largest items in ~/Library (read-only)
  shift-out scan --exclude-category documents --top 5
      The 5 largest items of the home directory, not counting Documents (read-only)
  shift-out junk ~/Library --risk low,medium --min-size 500MB
      List low and medium risk candidates of at least 500 MB (read-only)
  shift-out junk --rule xcode-derived-data --json
      One rule only, as JSON (read-only)
  shift-out junk --saved-scan
      List candidates from the saved scan of the home directory instead of scanning again
  shift-out clean ~/Library --risk low,medium --min-size 1GB
      Dry run: show what would be deleted permanently, change nothing
  shift-out clean ~/Library --risk low,medium --min-size 1GB --execute
      Scan and delete in one command; asks you to type `yes` first. Deleted items are gone
      for good and their space is freed at once
  shift-out clean --rule app-caches --rule homebrew-cache --execute --yes
      Delete what two rules find without the prompt (for scripts)
  shift-out clean ~/Library --execute --trash
      Move the items to the Trash instead of deleting them; no space is freed until you
      empty the Trash
  shift-out clean ~/Library --risk low,medium --include-not-regenerable
      Dry run that also selects items that cannot be recreated, such as logs
  shift-out rules set-risk pnpm-cache high
      Change the risk of one rule in your rules file
  shift-out rules ignore ~/Library/Caches/JetBrains
      Never list this folder as junk
  shift-out history
      Show past cleanup runs

Run `shift-out <COMMAND> --help` for the options of one command.";

const SAVED_SCAN_HELP: &str = "Use the scan saved for this directory instead of scanning again, \
when there is one; the output says when it was taken. Without a saved scan the directory is \
scanned as usual [default: always scan]";

/// Find and safely remove what inflates macOS "System Data".
#[derive(Parser, Debug)]
#[command(name = "shift-out", version, about, after_help = EXAMPLES)]
pub struct Cli {
    /// Home directory: expands `~` in the junk rules and is the default scan root
    /// [default: $HOME]
    #[arg(long, global = true, value_name = "DIR")]
    pub home: Option<PathBuf>,

    /// Cleanup history database
    /// [default: <home>/Library/Application Support/shift-out/history.db]
    #[arg(long, global = true, value_name = "FILE")]
    pub db: Option<PathBuf>,

    /// Your own rules file: risk overrides, ignored paths, extra rules; applied on top of the
    /// built-in rules [default: <home>/Library/Application Support/shift-out/rules.local.toml]
    #[arg(long, global = true, value_name = "FILE")]
    pub rules: Option<PathBuf>,

    /// Where finished scans are saved, one per scanned directory; shared with the desktop app
    /// [default: <home>/Library/Application Support/shift-out/scan-cache]
    #[arg(long, global = true, value_name = "DIR")]
    pub cache_dir: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Scan a directory and show where the space goes (read-only)
    Scan {
        /// Directory to scan [default: the home directory]
        path: Option<PathBuf>,
        /// How many of the largest direct children to list [default: 20]
        #[arg(long, value_name = "N")]
        top: Option<usize>,
        /// Count only these storage categories: the largest items are listed with the size
        /// of what they hold in them and their share of the included total, items holding
        /// nothing in them are left out, and the categories block marks each category as
        /// included or excluded. Comma-separated, and the flag can be repeated. Names (any
        /// letter case): applications, documents, developer, system-data, trash, other. An
        /// unknown name is an error [default: every category]
        #[arg(long, value_name = "NAMES", value_parser = CategorySet::parse, conflicts_with = "exclude_category")]
        category: Vec<CategorySet>,
        /// Count every storage category except these; same names and syntax as --category,
        /// and not together with it [default: none excluded]
        #[arg(long, value_name = "NAMES", value_parser = CategorySet::parse)]
        exclude_category: Vec<CategorySet>,
        /// Print the result as JSON instead of text
        #[arg(long)]
        json: bool,
        #[arg(long, help = SAVED_SCAN_HELP)]
        saved_scan: bool,
    },
    /// List junk candidates with the reason, risk and side effect of each (read-only)
    #[command(mut_arg("include_not_regenerable", |arg| arg.help(
        "Count items that cannot be recreated (e.g. logs) in the closing line about what \
         `shift-out clean` would delete; the list itself always shows them [default: not counted]"
    )))]
    Junk {
        /// Directory to scan [default: the home directory]
        path: Option<PathBuf>,
        /// Print the candidates as JSON instead of a table
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        filters: Filters,
        #[arg(long, help = SAVED_SCAN_HELP)]
        saved_scan: bool,
    },
    /// Delete junk permanently, chosen by risk, size and rule, which frees its space at once.
    /// Dry run unless --execute is given; --trash moves it to the Trash instead
    #[command(mut_arg("risk", |arg| arg.help(
        "Risk levels to select, comma-separated: low, medium, high (e.g. low,medium). \
         Protected items and items not cleaned by removing their files (managed, inspect \
         only) are never selected; \
         items that cannot be recreated only with --include-not-regenerable [default: low]"
    )))]
    Clean {
        /// Directory to scan; nothing outside it is ever touched [default: the home directory]
        path: Option<PathBuf>,
        #[command(flatten)]
        filters: Filters,
        /// Shorthand for `--risk low,medium`; cannot be combined with --risk
        #[arg(long, conflicts_with = "risk")]
        include_medium: bool,
        #[arg(long, help = SAVED_SCAN_HELP)]
        saved_scan: bool,
        /// Really delete the selected items, PERMANENTLY, after you type `yes`: they do not go
        /// to the Trash and cannot be restored. With --trash they are moved to the Trash
        /// instead [default: dry run, nothing is changed]
        #[arg(long)]
        execute: bool,
        /// Move the selected items to the Trash instead of deleting them permanently. No
        /// space is freed until you empty the Trash [default: delete permanently]
        #[arg(long)]
        trash: bool,
        /// With --execute: skip the confirmation prompt (for scripts)
        #[arg(long, requires = "execute")]
        yes: bool,
    },
    /// Show the rules in effect and edit your rules file (risk overrides, ignored paths)
    #[command(after_help = "\
Without a subcommand this is `rules list`.

The rules file is rewritten on every change: comments and layout of a hand-edited file may \
be lost.
Custom rules (`[[rule]]` entries) are added by editing the file yourself; see `rules path`.")]
    Rules {
        #[command(subcommand)]
        action: Option<RulesAction>,
        /// Print the list as JSON instead of a table
        #[arg(long)]
        json: bool,
    },
    /// Show past cleanup runs, newest first
    History,
}

#[derive(Subcommand, Debug)]
pub enum RulesAction {
    /// List every rule with its default and effective risk, then the ignored paths (read-only)
    List {
        /// Print the list as JSON instead of a table
        #[arg(long)]
        json: bool,
    },
    /// Override the risk of one rule in your rules file
    SetRisk {
        /// Rule id, as listed by `shift-out rules`
        id: String,
        /// New risk: low, medium, high or protected
        #[arg(value_parser = app::parse_risk_level)]
        risk: RiskLevel,
    },
    /// Remove the risk override of one rule, back to its default risk
    Reset {
        /// Rule id
        id: String,
    },
    /// Never list this path, or anything under it, as junk
    Ignore {
        /// Absolute, `~/...`, or relative to the current directory; `..` is not accepted.
        /// A path under the home directory is stored as `~/...`
        path: PathBuf,
    },
    /// Remove a path from the ignore list
    Unignore {
        /// The path as given to `rules ignore` or as listed by `shift-out rules`
        path: PathBuf,
    },
    /// Print the location of your rules file
    Path,
}

/// Which candidates `junk` lists and `clean` selects.
#[derive(Args, Debug, Clone, Default)]
pub struct Filters {
    /// Only these risk levels, comma-separated: low, medium, high (e.g. low,medium)
    /// [default: every level, protected included]
    #[arg(long, value_name = "LEVELS", value_parser = app::parse_risks)]
    pub risk: Option<RiskFilter>,

    /// Only items whose estimated reclaimable size is at least this: plain bytes, or a number
    /// with KB, MB, GB or TB (decimal: 1GB = 1,000,000,000 bytes; e.g. 500MB, 1.5GB)
    /// [default: no minimum]
    #[arg(long, value_name = "SIZE", value_parser = app::parse_size)]
    pub min_size: Option<u64>,

    /// Only candidates of this rule id (the `rule_id` field of `junk --json`); repeat the
    /// option for several rules. An unknown id is an error [default: every rule]
    #[arg(long, value_name = "ID")]
    pub rule: Vec<String>,

    /// Also select items that cannot be recreated once they are removed (e.g. logs), when
    /// they match the other filters. The output warns about them and lists each one
    /// [default: such items are never selected]
    #[arg(long)]
    pub include_not_regenerable: bool,
}

impl Filters {
    /// The core filter of these options; `risks` is what applies without `--risk`.
    fn filter(&self, risks: RiskFilter) -> Filter {
        Filter {
            risks: self.risk.clone().unwrap_or(risks),
            min_size: self.min_size.unwrap_or(0),
            rules: self.rule.clone(),
            include_not_regenerable: self.include_not_regenerable,
        }
    }
}

/// True when the filter lets every candidate through: there is nothing to echo.
fn lists_everything(filter: &Filter) -> bool {
    filter.risks == RiskFilter::Any && filter.min_size == 0 && filter.rules.is_empty()
}

fn describe(filter: &Filter) -> String {
    let risks = match &filter.risks {
        RiskFilter::Any => "any".to_string(),
        RiskFilter::Only(levels) => {
            let labels: Vec<&str> = levels.iter().map(|&risk| risk_label(risk)).collect();
            labels.join(",")
        }
    };
    format!(
        "Filters: risk = {risks}; min size = {}; rules = {}",
        if filter.min_size == 0 { "none".to_string() } else { human(filter.min_size) },
        if filter.rules.is_empty() { "any".to_string() } else { filter.rules.join(",") }
    )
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
    let mut paths = DataPaths::for_home(&home);
    if let Some(db) = &cli.db {
        paths.history_db = db.clone();
    }
    if let Some(rules) = &cli.rules {
        paths.rules_file = rules.clone();
    }
    if let Some(dir) = &cli.cache_dir {
        paths.scan_cache_dir = dir.clone();
    }
    let root_of = |path: &Option<PathBuf>| match path {
        Some(path) => resolve(path),
        None => Ok(home.clone()),
    };
    let source = |saved_scan: bool| match saved_scan {
        true => ScanSource::PreferSaved,
        false => ScanSource::Fresh,
    };
    // Housekeeping before a command that scans, and so before this process saves anything.
    if matches!(
        cli.command,
        Command::Scan { .. } | Command::Junk { .. } | Command::Clean { .. }
    ) {
        app::prune_saved_scans(&paths);
    }

    match &cli.command {
        Command::Rules { action, json } => {
            cmd_rules(action.as_ref(), *json, &paths.rules_file, &home, out)?;
            Ok(true)
        }
        Command::Scan { path, top, category, exclude_category, json, saved_scan } => {
            let scan = scan(&root_of(path)?, source(*saved_scan), &paths)?;
            let included = included_categories(category, exclude_category);
            cmd_scan(&scan, &home, *top, included, *json, platform, out)?;
            Ok(true)
        }
        Command::Junk { path, json, filters, saved_scan } => {
            let rules = load_rules(&paths.rules_file)?;
            let filter = filters.filter(RiskFilter::Any);
            validate(&filter, &rules)?;
            let scan = scan(&root_of(path)?, source(*saved_scan), &paths)?;
            cmd_junk(&scan, &home, *json, &filter, &rules, out)?;
            Ok(true)
        }
        Command::Clean {
            path,
            filters,
            include_medium,
            saved_scan,
            execute,
            trash,
            yes,
        } => {
            let rules = load_rules(&paths.rules_file)?;
            let risks = match include_medium {
                true => app::parse_risks("low,medium")?,
                false => Filter::default_for_clean().risks,
            };
            let filter = filters.filter(risks);
            validate(&filter, &rules)?;
            let root = root_of(path)?;

            // Everything known before the scan is said before the scan.
            writeln!(out, "{}", describe(&filter))?;
            if filter.include_not_regenerable {
                writeln!(
                    out,
                    "Items that cannot be recreated are included (--include-not-regenerable)."
                )?;
            }
            if !rules.user_is_empty() {
                let extra = rules.list().iter().filter(|rule| rule.user_defined).count();
                let (overrides, ignores) = (rules.overrides().len(), rules.ignores().len());
                writeln!(
                    out,
                    "User rules in effect: {} ({overrides} override(s), {ignores} ignore(s), \
                     {extra} extra rule(s))",
                    rules.path().display()
                )?;
            }
            if filter.risks.allows(RiskLevel::High) {
                writeln!(out, "{HIGH_RISK_WARNING}")?;
            }
            writeln!(out)?;
            out.flush()?;

            let scan = scan(&root, source(*saved_scan), &paths)?;
            let opts = CleanOptions {
                filter,
                risk_defaulted: filters.risk.is_none() && !*include_medium,
                rules,
                disposal: match trash {
                    true => Disposal::Trash,
                    false => Disposal::default(),
                },
                execute: *execute,
                yes: *yes,
            };
            cmd_clean(&scan, &home, &paths, opts, platform, input, out)
        }
        Command::History => {
            cmd_history(&home, &paths.history_db, out)?;
            Ok(true)
        }
    }
}

// --- scan ---

/// Scans `root`, or with `PreferSaved` takes its saved scan. A finished scan is saved.
fn scan(root: &Path, source: ScanSource, paths: &DataPaths) -> CliResult<Scan> {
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
    let scan = app::scan(
        paths,
        root,
        source,
        &ScanOptions::default(),
        &AtomicBool::new(false),
        &mut on_progress,
    );
    if tty {
        eprint!("\r\x1b[K");
    }
    let scan = scan.ok_or("the scan was cancelled")?;
    if let Some(error) = &scan.cache_error {
        eprintln!("warning: {error}");
    }
    Ok(scan)
}

/// Says that the data is a saved scan and how old it is. Nothing for a scan of this run.
fn note_saved(scan: &Scan, out: &mut dyn Write) -> std::io::Result<()> {
    if !scan.from_saved {
        return Ok(());
    }
    writeln!(
        out,
        "Using the scan saved {} ({} UTC); run without --saved-scan to rescan\n",
        ago(scan.scanned_at),
        utc(scan.scanned_at)
    )
}

fn warn_incomplete(scan: &Scan, out: &mut dyn Write) -> std::io::Result<()> {
    if scan.complete {
        return Ok(());
    }
    const SHOWN: usize = 5;
    writeln!(
        out,
        "WARNING: scan incomplete: {} location(s) could not be read, sizes below are a lower bound.",
        scan.errors.len()
    )?;
    for err in scan.errors.iter().take(SHOWN) {
        writeln!(out, "  {}: {}", err.path.display(), err.message)?;
    }
    if scan.errors.len() > SHOWN {
        writeln!(out, "  ... and {} more", scan.errors.len() - SHOWN)?;
    }
    writeln!(out)
}

/// The set `scan --category` / `--exclude-category` asks for; `None` without either flag.
fn included_categories(only: &[CategorySet], except: &[CategorySet]) -> Option<CategorySet> {
    let union = |sets: &[CategorySet]| -> CategorySet {
        sets.iter().flat_map(|set| set.iter()).collect()
    };
    if !only.is_empty() {
        return Some(union(only));
    }
    let except = (!except.is_empty()).then(|| union(except))?;
    Some(CategorySet::all().iter().filter(|&c| !except.contains(c)).collect())
}

fn cmd_scan(
    scan: &Scan,
    home: &Path,
    top: Option<usize>,
    included: Option<CategorySet>,
    json: bool,
    platform: &dyn Platform,
    out: &mut dyn Write,
) -> CliResult<()> {
    let tree = &scan.tree;
    let root = &tree.root_path;
    let covered = tree.node(tree.root_id).allocated_size();
    let categories = app::breakdown(tree, home);
    let percent = |bytes: u64| bytes as f64 * 100.0 / covered.max(1) as f64;
    let mut children: Vec<_> = tree
        .children(tree.root_id)
        .map(|id| tree.node(id))
        .collect();
    children.sort_by_key(|node| std::cmp::Reverse(node.allocated_size()));
    let total = children.len();
    children.truncate(top.unwrap_or(20));
    // The scan restricted to the categories asked for, as the core sees it: the included
    // total, and the root's children that hold something included, with that size.
    let filtered = included.map(|included| {
        let view = FilteredView::new(tree, home, included);
        let mut listed = view.children(tree, tree.root_id);
        let total = listed.len();
        listed.truncate(top.unwrap_or(20));
        (view, listed, total)
    });
    let share = |bytes: u64, of: u64| bytes as f64 * 100.0 / of.max(1) as f64;
    let usage = platform.disk_usage(root)?;
    let used = usage.total_bytes.saturating_sub(usage.free_bytes);

    if json {
        note_saved(scan, &mut std::io::stderr())?;
        warn_incomplete(scan, &mut std::io::stderr())?;
        let comma = |i: usize, len: usize| if i + 1 < len { "," } else { "" };
        writeln!(out, "{{")?;
        writeln!(out, "  \"root\": {},", json_str(&root.to_string_lossy()))?;
        writeln!(out, "  \"from_saved_scan\": {},", scan.from_saved)?;
        writeln!(out, "  \"scanned_at\": {},", json_str(&utc(scan.scanned_at)))?;
        writeln!(out, "  \"complete\": {},", scan.complete)?;
        writeln!(out, "  \"entries\": {},", tree.node_count())?;
        writeln!(out, "  \"bytes\": {covered},")?;
        writeln!(out, "  \"categories\": [")?;
        for (i, entry) in categories.iter().enumerate() {
            let folders: Vec<String> = entry
                .folders
                .iter()
                .take(MAX_FOLDERS)
                .map(|folder| {
                    format!(
                        "{{\"path\": {}, \"bytes\": {}}}",
                        json_str(&folder.path.to_string_lossy()),
                        folder.bytes
                    )
                })
                .collect();
            writeln!(
                out,
                "    {{\"category\": {}, \"bytes\": {}, \"share_percent\": {:.1}, \
                 \"folders\": [{}]}}{}",
                json_str(entry.category.label()),
                entry.bytes,
                percent(entry.bytes),
                folders.join(", "),
                comma(i, categories.len())
            )?;
        }
        writeln!(out, "  ],")?;
        if let Some((view, listed, _)) = &filtered {
            let ids: Vec<String> = view.included().iter().map(|c| json_str(c.id())).collect();
            writeln!(out, "  \"included_categories\": [{}],", ids.join(", "))?;
            writeln!(out, "  \"included_bytes\": {},", view.total())?;
            writeln!(out, "  \"largest\": [")?;
            for (i, child) in listed.iter().enumerate() {
                writeln!(
                    out,
                    "    {{\"name\": {}, \"bytes\": {}, \"share_percent\": {:.1}}}{}",
                    json_str(&tree.node(child.id).name().to_string_lossy()),
                    child.bytes,
                    share(child.bytes, view.total()),
                    comma(i, listed.len())
                )?;
            }
            writeln!(out, "  ],")?;
        } else {
            writeln!(out, "  \"largest\": [")?;
            for (i, node) in children.iter().enumerate() {
                writeln!(
                    out,
                    "    {{\"name\": {}, \"bytes\": {}}}{}",
                    json_str(&node.name().to_string_lossy()),
                    node.allocated_size(),
                    comma(i, children.len())
                )?;
            }
            writeln!(out, "  ],")?;
        }
        writeln!(
            out,
            "  \"volume\": {{\"used_bytes\": {used}, \"not_covered_bytes\": {}}}",
            used.saturating_sub(covered)
        )?;
        writeln!(out, "}}")?;
        return Ok(());
    }

    note_saved(scan, out)?;
    writeln!(
        out,
        "Scanned {}: {} entries, {} on disk\n",
        root.display(),
        tree.node_count(),
        human(covered)
    )?;

    writeln!(out, "Storage categories:")?;
    for entry in categories.iter().filter(|entry| entry.bytes > 0) {
        let mark = match &filtered {
            Some((view, ..)) if view.included().contains(entry.category) => "included  ",
            Some(_) => "excluded  ",
            None => "",
        };
        writeln!(
            out,
            "{:>10}  {:>5.1}%  {mark}{}",
            human(entry.bytes),
            percent(entry.bytes),
            entry.category.label()
        )?;
    }
    if let Some((view, ..)) = &filtered {
        writeln!(
            out,
            "{:>10}  {:>5.1}%  included total ({})",
            human(view.total()),
            percent(view.total()),
            view.included()
        )?;
    }
    writeln!(out)?;

    if let Some((view, listed, total)) = &filtered {
        writeln!(
            out,
            "Largest {} of {total} items in the included categories:",
            listed.len()
        )?;
        if listed.is_empty() && *total == 0 {
            writeln!(out, "  Nothing in this scan is in the included categories.")?;
        }
        for child in listed {
            writeln!(
                out,
                "{:>10}  {:>5.1}%  {}",
                human(child.bytes),
                share(child.bytes, view.total()),
                tree.node(child.id).name().to_string_lossy()
            )?;
        }
    } else {
        writeln!(out, "Largest {} of {total} items:", children.len())?;
        for node in &children {
            writeln!(
                out,
                "{:>10}  {}",
                human(node.allocated_size()),
                node.name().to_string_lossy()
            )?;
        }
    }
    writeln!(out)?;

    warn_incomplete(scan, out)?;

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

/// The effective rules. Fails closed: a rules file that cannot be read or applied is an
/// error, never the built-in rules alone. Warnings go to stderr.
fn load_rules(path: &Path) -> CliResult<Rules> {
    let rules = Rules::load(path);
    if let Some(error) = rules.blocked() {
        return Err(error.into());
    }
    for warning in rules.warnings() {
        eprintln!("warning: {warning}");
    }
    Ok(rules)
}

/// A typo in `--rule` must not silently select nothing.
fn validate(filter: &Filter, rules: &Rules) -> CliResult<()> {
    let set = rules.rule_set().ok_or("the rules are not loaded")?;
    Ok(app::validate_rule_ids(filter, set)?)
}

fn cmd_junk(
    scan: &Scan,
    home: &Path,
    json: bool,
    filter: &Filter,
    rules: &Rules,
    out: &mut dyn Write,
) -> CliResult<()> {
    let mut candidates = rules.detect(&scan.tree, home);
    candidates.retain(|c| app::matches(c, filter));

    if json {
        note_saved(scan, &mut std::io::stderr())?;
        warn_incomplete(scan, &mut std::io::stderr())?;
        return Ok(write_json(&candidates, out)?);
    }

    note_saved(scan, out)?;
    warn_incomplete(scan, out)?;
    if !lists_everything(filter) {
        writeln!(out, "{}\n", describe(filter))?;
    }
    if candidates.is_empty() {
        writeln!(out, "No junk candidates found under {}.", scan.tree.root_path.display())?;
        return Ok(());
    }

    // The number of each row is the estimate of what removing the item frees.
    writeln!(out, "{:>10}  {:<9}  {:<26}  PATH", "RECLAIM", "RISK", "RULE")?;
    for c in &candidates {
        writeln!(
            out,
            "{:>10}  {:<9}  {:<26}  {}",
            human(app::reclaimable_bytes(c)),
            risk_label(c.risk),
            c.rule_name,
            tilde(&c.path, home)
        )?;
        on_disk(c, 12, out)?;
        writeln!(out, "{:12}why:     {}", "", c.reasons.join("; "))?;
        writeln!(out, "{:12}effect:  {}", "", c.side_effect)?;
        writeln!(out, "{:12}cleanup: {}", "", strategy_text(c.cleanup_strategy))?;
        // Why `clean` leaves it out, in the core's words; the flag is this client's.
        if let Some(reason) = app::exclusion_reason(c, filter.include_not_regenerable) {
            let flag = match app::is_not_regenerable(c) {
                true => " Add --include-not-regenerable to select it.",
                false => "",
            };
            writeln!(out, "{:12}not selectable: {reason}{flag}", "")?;
        }
    }

    writeln!(out, "\nEstimated reclaimable by risk:")?;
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
            human(of_risk.iter().map(|c| app::reclaimable_bytes(c)).sum()),
            risk_label(risk),
            of_risk.len()
        )?;
    }
    if !lists_everything(filter) {
        return Ok(());
    }
    let default = app::select(
        &candidates,
        &Filter {
            include_not_regenerable: filter.include_not_regenerable,
            ..Filter::default_for_clean()
        },
    );
    let count = default.selected.len();
    let bytes = human(
        default
            .selected
            .iter()
            .map(|&ix| app::reclaimable_bytes(&candidates[ix]))
            .sum(),
    );
    if filter.include_not_regenerable {
        writeln!(
            out,
            "\n`shift-out clean --include-not-regenerable` would delete {count} item(s) \
             permanently (low risk, including items that cannot be recreated), estimated to \
             free {bytes}."
        )?;
    } else {
        writeln!(
            out,
            "\n`shift-out clean` would delete {count} item(s) permanently by default (low \
             risk, regenerable), estimated to free {bytes}."
        )?;
    }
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
             \"estimated_reclaimable_bytes\": {}, \"size_on_disk_bytes\": {}, \
             \"shared_bytes\": {}, \"cleanup_strategy\": {}}}{}",
            json_str(&c.path.to_string_lossy()),
            json_str(&c.rule_id),
            json_str(&c.rule_name),
            json_str(category_label(c.category)),
            json_str(risk_label(c.risk)),
            reasons.join(", "),
            json_str(&c.side_effect),
            json_str(regenerability_label(c.regenerability)),
            bytes,
            app::size_on_disk_bytes(c),
            app::shared_bytes(c),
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

const HIGH_RISK_WARNING: &str = "WARNING: HIGH RISK items are included (--risk high). They may \
hold data you cannot get back; check every line.";

const PERMANENT_WARNING: &str = "WARNING: THIS IS PERMANENT AND CANNOT BE UNDONE. The items \
above are deleted for good; they do NOT go to the Trash. Use --trash to move them to the Trash \
instead.";

struct CleanOptions {
    filter: Filter,
    /// Neither `--risk` nor `--include-medium` was given.
    risk_defaulted: bool,
    rules: Rules,
    /// Delete permanently unless `--trash` was given.
    disposal: Disposal,
    execute: bool,
    yes: bool,
}

/// One line with how many matching candidates the core left out, per reason.
fn excluded_note(excluded: &[(usize, Exclusion)]) -> Option<String> {
    let parts: Vec<String> = [
        (Exclusion::Protected, "protected"),
        (
            Exclusion::NotRemovable,
            "not removable (managed / inspect only)",
        ),
        (
            Exclusion::NotRegenerable,
            "cannot be recreated (add --include-not-regenerable to select them)",
        ),
    ]
    .into_iter()
    .filter_map(|(reason, text)| {
        let count = excluded.iter().filter(|(_, why)| *why == reason).count();
        (count > 0).then(|| format!("{count} {text}"))
    })
    .collect();
    (!parts.is_empty()).then(|| {
        format!(
            "{} matching item(s) are not cleaned automatically: {}; see `shift-out junk`.",
            excluded.len(),
            parts.join(", ")
        )
    })
}

/// The header (filters, user rules, high-risk warning) is already printed by `run`.
fn cmd_clean(
    scan: &Scan,
    home: &Path,
    paths: &DataPaths,
    opts: CleanOptions,
    platform: &dyn Platform,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> CliResult<bool> {
    let root = &scan.tree.root_path;
    let disposal = opts.disposal;
    // What a run does to an item, for the middle of a sentence, and what goes after
    // "estimated to free": the total of a plan is an estimate until the items are gone.
    let (action, would, when_freed) = match disposal {
        Disposal::Delete => ("delete permanently", "deleted permanently", ""),
        Disposal::Trash => (
            "move to the Trash",
            "moved to the Trash",
            " once the Trash is emptied",
        ),
    };
    note_saved(scan, out)?;
    warn_incomplete(scan, out)?;
    let candidates = opts.rules.detect(&scan.tree, home);
    // Risk levels that `--rule` alone would have reached, had the risk not defaulted to low.
    let mut other_risks: Vec<RiskLevel> = Vec::new();
    if opts.risk_defaulted && !opts.filter.rules.is_empty() {
        let any_risk = Filter {
            risks: RiskFilter::Any,
            ..opts.filter.clone()
        };
        let reachable = app::select(&candidates, &any_risk).selected;
        other_risks.extend(reachable.iter().map(|&ix| candidates[ix].risk));
        other_risks.sort();
        other_risks.dedup();
    }
    let selection = app::select(&candidates, &opts.filter);
    let selected: Vec<JunkCandidate> = selection
        .selected
        .iter()
        .map(|&ix| candidates[ix].clone())
        .collect();
    let plan = cleaner::plan(&scan.tree, &selected);
    let planned_bytes: u64 = plan.items.iter().map(|item| item.bytes).sum();

    if plan.items.is_empty() {
        writeln!(out, "Nothing to clean under {}.", root.display())?;
        if !other_risks.is_empty() {
            let levels: Vec<&str> = other_risks.iter().map(|&risk| risk_label(risk)).collect();
            writeln!(
                out,
                "Hint: these rules have candidates above the default `low` risk; add \
                 `--risk {}` to select them.",
                levels.join(",")
            )?;
        }
    }
    let note_excluded = |out: &mut dyn Write| match excluded_note(&selection.excluded) {
        Some(note) => writeln!(out, "{note}"),
        None => Ok(()),
    };
    // What the selection holds that deserves a second look: shown in the dry run summary and
    // right above the prompt. The items the core selects only with the opt-in are the ones
    // that cannot be recreated.
    let mut warnings = String::new();
    if selection.includes_high {
        warnings += &format!("{HIGH_RISK_WARNING}\n");
    }
    let irreplaceable: Vec<&JunkCandidate> = selection
        .not_regenerable
        .iter()
        .map(|&ix| &candidates[ix])
        .collect();
    if !irreplaceable.is_empty() {
        warnings += &format!(
            "WARNING: {} selected item(s) CANNOT BE RECREATED (--include-not-regenerable). \
             Once {} they are gone for good:\n",
            irreplaceable.len(),
            match disposal {
                Disposal::Delete => "deleted",
                Disposal::Trash => "the Trash is emptied",
            }
        );
        for c in &irreplaceable {
            warnings += &format!(
                "{:>10}  {}\n",
                human(app::reclaimable_bytes(c)),
                tilde(&c.path, home)
            );
        }
    }

    if !opts.execute {
        let mode = RunMode::DryRun(disposal);
        let run = app::run_cleanup(&plan, platform, paths, root, home, mode, &mut |_| {});
        print_outcomes(&run.report.results, Some(&selected), home, out)?;
        let passed = removed(&run.summary, disposal);
        writeln!(
            out,
            "\nDRY RUN: nothing was changed. {} of {} item(s) would be {would}, estimated to \
             free {}{when_freed}.",
            passed.items,
            run.summary.selected.items,
            human(passed.bytes)
        )?;
        note_excluded(out)?;
        write!(out, "{warnings}")?;
        writeln!(out, "Re-run with --execute to do it.")?;
        if let Some(error) = run.history_error {
            return Err(error.into());
        }
        return Ok(true);
    }

    writeln!(out, "Plan: {action}")?;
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
    writeln!(
        out,
        "{:>10}  estimated to free{when_freed}, {} item(s)",
        human(planned_bytes),
        plan.items.len()
    )?;
    note_excluded(out)?;

    if !opts.yes && !plan.items.is_empty() {
        let question = match disposal {
            Disposal::Delete => {
                writeln!(out, "\n{PERMANENT_WARNING}")?;
                write!(out, "{warnings}")?;
                "delete these items permanently"
            }
            Disposal::Trash => {
                if !warnings.is_empty() {
                    write!(out, "\n{warnings}")?;
                }
                "move these items to the Trash"
            }
        };
        write!(out, "\nType `yes` to {question}: ")?;
        out.flush()?;
        let mut answer = String::new();
        input.read_line(&mut answer)?;
        if answer.trim() != "yes" {
            writeln!(out, "\nAborted: nothing was changed.")?;
            return Ok(true);
        }
    }

    // One line on a terminal, nothing when stderr is piped or captured.
    let tty = std::io::stderr().is_terminal();
    let mut on_progress = |progress: CleanupProgress| {
        if !tty {
            return;
        }
        match progress.current {
            Some(_) => eprint!("\r\x1b[KRemoving {}/{} …", progress.done + 1, progress.total),
            None => eprint!("\r\x1b[K"),
        }
    };
    // The core forgets the saved scan, executes and records the run.
    let mode = RunMode::Real(disposal);
    let run = app::run_cleanup(&plan, platform, paths, root, home, mode, &mut on_progress);
    if let Some(error) = &run.saved_scan_error {
        eprintln!("warning: {error}");
    }
    // The core takes the removed items out of the scan and saves it again, so the saved scan
    // describes the disk after this run. When that needs a fresh scan, nothing is saved.
    let updated = app::save_scan_after_cleanup(paths, scan, &run.report);
    if let Some(error) = updated.and_then(|scan| scan.cache_error) {
        eprintln!("warning: {error}");
    }

    writeln!(out, "\nResult:")?;
    print_outcomes(&run.report.results, None, home, out)?;

    let summary = &run.summary;
    let gone = removed(summary, disposal);
    writeln!(out, "\nSummary:")?;
    writeln!(
        out,
        "{:>10}  selected, {} item(s)",
        human(summary.selected.bytes),
        summary.selected.items
    )?;
    writeln!(out, "{:>10}  {would}, {} item(s)", human(gone.bytes), gone.items)?;
    writeln!(
        out,
        "{:>10}  skipped: {}, failed: {}, not executed: {}",
        "", summary.skipped, summary.failed, summary.not_executed
    )?;
    match disposal {
        Disposal::Delete => writeln!(
            out,
            "\nFreed: {} (the size of the deleted items as scanned). They cannot be restored.",
            human(run.freed_bytes())
        )?,
        Disposal::Trash => writeln!(
            out,
            "\nNo space is freed yet: the items stay in the Trash until you empty it."
        )?,
    }
    if let Some(delta) = run.available_change {
        writeln!(
            out,
            "Observed change in available space: {}{} (an observation, not a guarantee: other \
             processes and snapshots affect it).",
            if delta < 0 { "-" } else { "+" },
            human(delta.unsigned_abs() as u64)
        )?;
    }
    if let Some(error) = run.history_error {
        return Err(error.into());
    }
    Ok(summary.failed == 0)
}

/// What the run removed, or in a dry run would remove, in the way it was asked to.
fn removed(summary: &app::Summary, disposal: Disposal) -> app::Tally {
    match disposal {
        Disposal::Delete => summary.deleted,
        Disposal::Trash => summary.trashed,
    }
}

/// The size on disk of a candidate whose estimate is smaller, as one indented line; nothing
/// when the two are the same.
fn on_disk(c: &JunkCandidate, indent: usize, out: &mut dyn Write) -> std::io::Result<()> {
    let shared = app::shared_bytes(c);
    if shared > 0 {
        writeln!(
            out,
            "{:indent$}on disk: {} ({} shared through hard links, stays on disk)",
            "",
            human(app::size_on_disk_bytes(c)),
            human(shared)
        )?;
    }
    Ok(())
}

/// Size on disk where it differs, reasons and side effect of the candidate at `path`, as
/// indented lines.
fn explain(
    path: &Path,
    candidates: &[JunkCandidate],
    indent: usize,
    out: &mut dyn Write,
) -> std::io::Result<()> {
    if let Some(c) = candidates.iter().find(|c| c.path == path) {
        on_disk(c, indent, out)?;
        writeln!(out, "{:indent$}why:     {}", "", c.reasons.join("; "))?;
        writeln!(out, "{:indent$}effect:  {}", "", c.side_effect)?;
    }
    Ok(())
}

/// `explain_from`: when given, each item is followed by its size on disk where that differs
/// from the estimate, its reasons and its side effect.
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

// --- rules ---

fn cmd_rules(
    action: Option<&RulesAction>,
    json: bool,
    file: &Path,
    home: &Path,
    out: &mut dyn Write,
) -> CliResult<()> {
    if let Some(RulesAction::Path) = action {
        writeln!(out, "{}", file.display())?;
        return Ok(());
    }
    // Also for the mutating actions: a file that is already broken is never rewritten.
    let mut rules = load_rules(file)?;
    let action = match action {
        None => return Ok(list_rules(&rules, json, out)?),
        Some(RulesAction::List { json: list_json }) => {
            return Ok(list_rules(&rules, json || *list_json, out)?);
        }
        Some(action) => action,
    };
    let stored =
        |path: &Path| app::ignore_form(path, home, &std::env::current_dir().unwrap_or_default());
    let mut apply = |edit: RuleEdit| {
        rules.apply(&edit).map_err(|err| match err {
            RuleEditError::UnknownRule(_) => {
                format!("{err}: nothing was changed. See `shift-out rules` for the ids")
            }
            RuleEditError::ProtectedRule(_) => format!("{err}. Nothing was changed"),
            _ => err.to_string(),
        })
    };

    let changed = match action {
        RulesAction::Path | RulesAction::List { .. } => unreachable!("handled above"),
        RulesAction::SetRisk { id, risk } => {
            let edit = RuleEdit::SetRisk { rule: id.clone(), risk: *risk };
            match apply(edit)? {
                EditOutcome::RiskSet { from, to, default, .. } => format!(
                    "{id}: risk {} -> {} (default {})",
                    risk_label(from),
                    risk_label(to),
                    risk_label(default)
                ),
                other => unreachable!("setting a risk gave {other:?}"),
            }
        }
        RulesAction::Reset { id } => match apply(RuleEdit::ClearRisk { rule: id.clone() })? {
            EditOutcome::RiskCleared { default: Some(default), .. } => {
                format!("{id}: override removed, risk is back to {}", risk_label(default))
            }
            EditOutcome::RiskCleared { default: None, .. } => format!("{id}: override removed"),
            _ => {
                writeln!(out, "No override for `{id}` in {}; nothing was changed.", file.display())?;
                return Ok(());
            }
        },
        RulesAction::Ignore { path } => {
            let path = stored(path)?;
            if apply(RuleEdit::Ignore { path: path.clone() })? == EditOutcome::Unchanged {
                writeln!(out, "{path} is already ignored; nothing was changed.")?;
                return Ok(());
            }
            format!("Ignoring {path}")
        }
        RulesAction::Unignore { path } => {
            // The stored form first, then the path exactly as it was typed.
            let written = path.to_string_lossy().into_owned();
            let stored = stored(path)?;
            if apply(RuleEdit::Unignore { path: stored.clone() })? == EditOutcome::Unchanged
                && apply(RuleEdit::Unignore { path: written })? == EditOutcome::Unchanged
            {
                writeln!(out, "{stored} is not in the ignore list; nothing was changed.")?;
                return Ok(());
            }
            format!("No longer ignoring {stored}")
        }
    };
    writeln!(out, "{changed}\nSaved {}", file.display())?;
    Ok(())
}

fn list_rules(rules: &Rules, json: bool, out: &mut dyn Write) -> std::io::Result<()> {
    let file = rules.path();
    let overrides = rules.overrides();
    let overridden = |id: &str| overrides.iter().any(|(rule, _)| rule == id);
    let ignores = rules.ignores();
    let rules = rules.list();

    if json {
        writeln!(out, "{{")?;
        writeln!(out, "  \"file\": {},", json_str(&file.to_string_lossy()))?;
        writeln!(out, "  \"rules\": [")?;
        for (i, rule) in rules.iter().enumerate() {
            writeln!(
                out,
                "    {{\"id\": {}, \"name\": {}, \"category\": {}, \"default_risk\": {}, \
                 \"risk\": {}, \"cleanup_strategy\": {}, \"overridden\": {}, \
                 \"user_defined\": {}}}{}",
                json_str(&rule.id),
                json_str(&rule.name),
                json_str(category_label(rule.category)),
                json_str(risk_label(rule.default_risk)),
                json_str(risk_label(rule.risk)),
                json_str(&strategy_id(rule.strategy)),
                overridden(&rule.id),
                rule.user_defined,
                if i + 1 < rules.len() { "," } else { "" }
            )?;
        }
        writeln!(out, "  ],")?;
        let quoted: Vec<String> = ignores.iter().map(|path| json_str(path)).collect();
        writeln!(out, "  \"ignores\": [{}]", quoted.join(", "))?;
        return writeln!(out, "}}");
    }

    writeln!(out, "{:<34}  {:<12}  {:<9}  {:<9}  NOTE", "ID", "CATEGORY", "DEFAULT", "RISK")?;
    for rule in &rules {
        let mut notes = Vec::new();
        if overridden(&rule.id) {
            notes.push("overridden");
        }
        if rule.user_defined {
            notes.push("user-defined");
        }
        let line = format!(
            "{:<34}  {:<12}  {:<9}  {:<9}  {}",
            rule.id,
            category_label(rule.category),
            risk_label(rule.default_risk),
            risk_label(rule.risk),
            notes.join(", ")
        );
        writeln!(out, "{}", line.trim_end())?;
    }
    writeln!(out, "\nIgnored paths:")?;
    if ignores.is_empty() {
        writeln!(out, "  (none)")?;
    }
    for path in &ignores {
        writeln!(out, "  {path}")?;
    }
    writeln!(
        out,
        "\nRules file: {}{}",
        file.display(),
        if file.exists() { "" } else { " (not created yet)" }
    )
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
        "{:<20}  {:<7}  {:<8}  {:<12}  {:>10}  PATH",
        "TIME (UTC)", "MODE", "DISPOSAL", "OUTCOME", "SIZE"
    )?;
    for entry in entries {
        let (label, reason) = outcome_parts(&entry.outcome);
        writeln!(
            out,
            "{:<20}  {:<7}  {:<8}  {:<12}  {:>10}  {}{}",
            utc(entry.started_at),
            if entry.dry_run { "dry-run" } else { "execute" },
            match entry.disposal {
                Disposal::Delete => "delete",
                Disposal::Trash => "trash",
            },
            label,
            human(entry.bytes),
            tilde(&entry.path, home),
            reason.map_or(String::new(), |r| format!("  ({r})"))
        )?;
    }
    Ok(())
}

// --- formatting ---

/// Decimal units, like Finder and the macOS storage settings.
fn human(bytes: u64) -> String {
    app::human_size(bytes)
}

fn tilde(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// How long before `now` `then` was, in the largest whole unit.
fn ago(then: SystemTime) -> String {
    let secs = SystemTime::now()
        .duration_since(then)
        .map_or(0, |d| d.as_secs());
    // A clock that went backwards counts as no time at all.
    let (n, unit) = match secs {
        0..60 => return "less than a minute ago".to_string(),
        60..3600 => (secs / 60, "minute"),
        3600..86_400 => (secs / 3600, "hour"),
        _ => (secs / 86_400, "day"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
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
        ItemOutcome::Deleted => ("deleted", None),
        ItemOutcome::WouldDelete => ("would delete", None),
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

/// The JSON name of a managed action. The command it stands for is the core's.
fn managed_id(action: ManagedAction) -> &'static str {
    match action {
        ManagedAction::DockerPrune => "docker_prune",
        ManagedAction::SimctlDeleteUnavailable => "simctl_delete_unavailable",
        ManagedAction::TmutilDeleteLocalSnapshots => "tmutil_delete_local_snapshots",
        ManagedAction::PnpmStorePrune => "pnpm_store_prune",
        ManagedAction::NpmCacheClean => "npm_cache_clean",
        ManagedAction::EmptyTrash => "empty_trash",
    }
}

fn strategy_id(strategy: CleanupStrategy) -> String {
    match strategy {
        CleanupStrategy::Remove => "remove".into(),
        CleanupStrategy::InspectOnly => "inspect_only".into(),
        CleanupStrategy::ManagedOperation(action) => format!("managed:{}", managed_id(action)),
    }
}

fn strategy_text(strategy: CleanupStrategy) -> String {
    match strategy {
        CleanupStrategy::Remove => "remove its files".into(),
        CleanupStrategy::InspectOnly => "inspect only, never cleaned by this tool".into(),
        CleanupStrategy::ManagedOperation(action) => format!(
            "managed by `{}` (not run by this version)",
            app::managed_command(action)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn ago_uses_the_largest_whole_unit() {
        let before = |secs| ago(SystemTime::now() - Duration::from_secs(secs));
        assert_eq!(before(59), "less than a minute ago");
        assert_eq!(before(60), "1 minute ago");
        assert_eq!(before(3599), "59 minutes ago");
        assert_eq!(before(3 * 3600 + 120), "3 hours ago");
        assert_eq!(before(2 * 86_400), "2 days ago");
        // A clock that went backwards is not an error.
        assert_eq!(ago(SystemTime::now() + Duration::from_secs(600)), "less than a minute ago");
    }

    #[test]
    fn excluded_note_counts_each_reason_and_names_the_flag() {
        assert_eq!(excluded_note(&[]), None);
        let note = excluded_note(&[
            (0, Exclusion::NotRemovable),
            (3, Exclusion::NotRegenerable),
            (4, Exclusion::NotRemovable),
        ])
        .unwrap();
        assert_eq!(
            note,
            "3 matching item(s) are not cleaned automatically: 2 not removable \
             (managed / inspect only), 1 cannot be recreated (add --include-not-regenerable to \
             select them); see `shift-out junk`."
        );
        let note = excluded_note(&[(1, Exclusion::Protected)]).unwrap();
        assert!(note.contains(": 1 protected; see"), "{note}");
    }

    #[test]
    fn filters_become_the_core_filter() {
        let cli = Cli::try_parse_from([
            "shift-out", "clean", "--risk", "high,low", "--min-size", "1.5GB", "--rule", "a",
            "--rule", "b", "--include-not-regenerable",
        ])
        .unwrap();
        let Command::Clean { filters, .. } = cli.command else { panic!("not clean") };
        let filter = filters.filter(RiskFilter::Any);
        assert_eq!(
            filter,
            Filter {
                risks: RiskFilter::Only(vec![RiskLevel::Low, RiskLevel::High]),
                min_size: 1_500_000_000,
                rules: vec!["a".into(), "b".into()],
                include_not_regenerable: true,
            }
        );
        assert_eq!(describe(&filter), "Filters: risk = low,high; min size = 1.5 GB; rules = a,b");
        assert!(!lists_everything(&filter));

        // Without options the caller's default risks apply and nothing else filters.
        let none = Filters::default().filter(RiskFilter::Any);
        assert_eq!(none, Filter::listing());
        assert!(lists_everything(&none));
        assert_eq!(describe(&none), "Filters: risk = any; min size = none; rules = any");
    }
}
