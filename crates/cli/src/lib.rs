//! Command logic of the `shift-out` binary. Everything here takes the platform, stdin and
//! stdout as parameters so tests can run it against a fake home with a fake Trash.

use std::error::Error;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{SystemTime, UNIX_EPOCH};

use clap::{Args, Parser, Subcommand};
use shift_out_core::cleaner;
use shift_out_core::detector::{self, RuleError, RuleSet, UserRules};
use shift_out_core::model::{
    CleanupStrategy, ItemOutcome, JunkCandidate, JunkCategory, ManagedAction, Regenerability,
    RiskLevel, ScanProgress,
};
use shift_out_core::platform::Platform;
use shift_out_core::scanner::{self, ScanOptions, ScanResult};
use shift_out_core::storage::History;

const EXAMPLES: &str = "\
EXAMPLES:
  shift-out scan ~/Library --top 10
      Show the 10 largest items in ~/Library (read-only)
  shift-out junk ~/Library --risk low,medium --min-size 500MB
      List low and medium risk candidates of at least 500 MB (read-only)
  shift-out junk --rule xcode-derived-data --json
      One rule only, as JSON (read-only)
  shift-out clean ~/Library --risk low,medium --min-size 1GB
      Dry run: show what would be moved to the Trash, change nothing
  shift-out clean ~/Library --risk low,medium --min-size 1GB --execute
      Scan and clean in one command; asks you to type `yes` first
  shift-out clean --rule app-caches --rule homebrew-cache --execute --yes
      Clean two rules without the prompt (for scripts)
  shift-out rules set-risk pnpm-cache high
      Change the risk of one rule in your rules file
  shift-out rules ignore ~/Library/Caches/JetBrains
      Never list this folder as junk
  shift-out history
      Show past cleanup runs

Run `shift-out <COMMAND> --help` for the options of one command.";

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
        #[command(flatten)]
        filters: Filters,
    },
    /// Move junk to the Trash, chosen by risk, size and rule. Dry run unless --execute is given
    #[command(mut_arg("risk", |arg| arg.help(
        "Risk levels to select, comma-separated: low, medium, high (e.g. low,medium). \
         Protected items, items not cleaned by moving to the Trash and items that cannot be \
         recreated are never selected [default: low]"
    )))]
    Clean {
        /// Directory to scan; nothing outside it is ever touched [default: the home directory]
        path: Option<PathBuf>,
        #[command(flatten)]
        filters: Filters,
        /// Shorthand for `--risk low,medium`; cannot be combined with --risk
        #[arg(long, conflicts_with = "risk")]
        include_medium: bool,
        /// Really move the selected items to the Trash, after you type `yes`
        /// [default: dry run, nothing is changed]
        #[arg(long)]
        execute: bool,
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
        #[arg(value_parser = parse_any_risk)]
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
    #[arg(long, value_name = "LEVELS", value_delimiter = ',', value_parser = parse_risk)]
    pub risk: Vec<RiskLevel>,

    /// Only items whose estimated reclaimable size is at least this: plain bytes, or a number
    /// with KB, MB, GB or TB (decimal: 1GB = 1,000,000,000 bytes; e.g. 500MB, 1.5GB)
    /// [default: no minimum]
    #[arg(long, value_name = "SIZE", value_parser = parse_size)]
    pub min_size: Option<u64>,

    /// Only candidates of this rule id (the `rule_id` field of `junk --json`); repeat the
    /// option for several rules. An unknown id is an error [default: every rule]
    #[arg(long, value_name = "ID")]
    pub rule: Vec<String>,
}

impl Filters {
    fn matches(&self, candidate: &JunkCandidate) -> bool {
        (self.risk.is_empty() || self.risk.contains(&candidate.risk))
            && bytes_of(candidate) >= self.min_size.unwrap_or(0)
            && (self.rule.is_empty() || self.rule.contains(&candidate.rule_id))
    }

    fn is_empty(&self) -> bool {
        self.risk.is_empty() && self.min_size.is_none() && self.rule.is_empty()
    }

    fn describe(&self) -> String {
        let risks: Vec<&str> = self.risk.iter().map(|&risk| risk_label(risk)).collect();
        format!(
            "Filters: risk = {}; min size = {}; rules = {}",
            if risks.is_empty() { "any".to_string() } else { risks.join(",") },
            self.min_size.map_or("none".to_string(), human),
            if self.rule.is_empty() { "any".to_string() } else { self.rule.join(",") }
        )
    }

    /// A typo in `--rule` must not silently select nothing.
    fn check_rules(&self, known: &RuleSet) -> CliResult<()> {
        for id in &self.rule {
            if !known.rules.iter().any(|rule| &rule.id == id) {
                let ids: Vec<&str> = known.rules.iter().map(|rule| rule.id.as_str()).collect();
                return Err(format!(
                    "unknown rule id `{id}`: nothing was selected for it. Known rule ids: {}",
                    ids.join(", ")
                )
                .into());
            }
        }
        Ok(())
    }
}

fn parse_any_risk(text: &str) -> Result<RiskLevel, String> {
    match text {
        "protected" => Ok(RiskLevel::Protected),
        _ => parse_risk(text).map_err(|_| "accepted levels are low, medium, high, protected".into()),
    }
}

fn parse_risk(text: &str) -> Result<RiskLevel, String> {
    match text {
        "low" => Ok(RiskLevel::Low),
        "medium" => Ok(RiskLevel::Medium),
        "high" => Ok(RiskLevel::High),
        _ => Err("accepted levels are low, medium, high".into()),
    }
}

/// Plain bytes, or a number with a decimal unit: `500MB`, `1.5gb`.
fn parse_size(text: &str) -> Result<u64, String> {
    let bad = || {
        format!(
            "`{text}` is not a size; use bytes or a number with KB, MB, GB or TB, \
             e.g. 500MB or 1.5GB"
        )
    };
    let text = text.trim();
    let split = text
        .find(|ch: char| !ch.is_ascii_digit() && ch != '.')
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let factor: u64 = match unit.trim().to_ascii_uppercase().as_str() {
        "" | "B" => return number.parse().map_err(|_| bad()),
        "KB" => 1_000,
        "MB" => 1_000_000,
        "GB" => 1_000_000_000,
        "TB" => 1_000_000_000_000,
        _ => return Err(bad()),
    };
    let bytes = number.parse::<f64>().map_err(|_| bad())? * factor as f64;
    if bytes >= u64::MAX as f64 {
        return Err(bad());
    }
    Ok(bytes.round() as u64)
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

    let rules_path = cli
        .rules
        .clone()
        .unwrap_or_else(|| UserRules::default_path(&home));

    match &cli.command {
        Command::Rules { action, json } => {
            cmd_rules(action.as_ref(), *json, &rules_path, &home, out)?;
            Ok(true)
        }
        Command::Scan { path, top } => {
            cmd_scan(&root_of(path)?, *top, platform, out)?;
            Ok(true)
        }
        Command::Junk { path, json, filters } => {
            let (rules, _) = effective_rules(&rules_path)?;
            filters.check_rules(&rules)?;
            cmd_junk(&root_of(path)?, &home, *json, filters, &rules, out)?;
            Ok(true)
        }
        Command::Clean {
            path,
            filters,
            include_medium,
            execute,
            yes,
        } => {
            let (rules, user) = effective_rules(&rules_path)?;
            filters.check_rules(&rules)?;
            let user_note = (!user.is_empty()).then(|| {
                format!(
                    "User rules in effect: {} ({} override(s), {} ignore(s), {} extra rule(s))",
                    rules_path.display(),
                    user.overrides().len(),
                    user.ignores().len(),
                    rules.rules.iter().filter(|rule| rule.user_defined).count()
                )
            });
            let risk_defaulted = filters.risk.is_empty() && !*include_medium;
            let mut filters = filters.clone();
            if *include_medium {
                filters.risk = vec![RiskLevel::Low, RiskLevel::Medium];
            } else if filters.risk.is_empty() {
                filters.risk = vec![RiskLevel::Low];
            }
            let opts = CleanOptions {
                filters,
                risk_defaulted,
                rules,
                user_note,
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

/// Built-in rules with the user's file applied, and the file's contents. Fails closed: a file
/// that cannot be read or applied is an error, never an empty file. Warnings go to stderr.
fn effective_rules(path: &Path) -> CliResult<(RuleSet, UserRules)> {
    let named = |err: RuleError| match err {
        // The other variants already start with the path.
        RuleError::Invalid(_) => format!("user rules file {}: {err}", path.display()),
        _ => format!("user rules file {err}"),
    };
    let user = UserRules::load(path).map_err(named)?;
    let (set, warnings) = RuleSet::builtin()?.with_user(&user).map_err(named)?;
    for warning in warnings {
        eprintln!("warning: {warning}");
    }
    Ok((set, user))
}

/// What `clean` may ever select, whatever the filters say: trashable, not irreplaceable and
/// not Protected.
fn cleanable(candidate: &JunkCandidate) -> bool {
    candidate.cleanup_strategy == CleanupStrategy::MoveToTrash
        && candidate.regenerability != Regenerability::NotRegenerable
        && candidate.risk != RiskLevel::Protected
}

/// The candidates `clean` selects, and how many more match the filters but are not cleanable.
fn select_for_clean(
    candidates: Vec<JunkCandidate>,
    filters: &Filters,
) -> (Vec<JunkCandidate>, usize) {
    let (selected, excluded): (Vec<_>, Vec<_>) = candidates
        .into_iter()
        .filter(|c| filters.matches(c))
        .partition(cleanable);
    (selected, excluded.len())
}

fn cmd_junk(
    root: &Path,
    home: &Path,
    json: bool,
    filters: &Filters,
    rules: &RuleSet,
    out: &mut dyn Write,
) -> CliResult<()> {
    let result = scan_with_progress(root);
    let mut candidates = detector::detect(&result.tree, rules, home);
    candidates.retain(|c| filters.matches(c));

    if json {
        warn_incomplete(&result, &mut std::io::stderr())?;
        return Ok(write_json(&candidates, out)?);
    }

    warn_incomplete(&result, out)?;
    if !filters.is_empty() {
        writeln!(out, "{}\n", filters.describe())?;
    }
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
    if !filters.is_empty() {
        return Ok(());
    }
    let default: Vec<_> = candidates
        .iter()
        .filter(|c| c.risk == RiskLevel::Low && cleanable(c))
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

const HIGH_RISK_WARNING: &str = "WARNING: HIGH RISK items are included (--risk high). They may \
hold data you cannot get back; check every line.";

struct CleanOptions {
    /// `risk` is never empty here: `run` fills in the default.
    filters: Filters,
    /// Neither `--risk` nor `--include-medium` was given.
    risk_defaulted: bool,
    rules: RuleSet,
    /// One line about the user's rules file, when it is not empty.
    user_note: Option<String>,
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
    let high = opts.filters.risk.contains(&RiskLevel::High);
    writeln!(out, "{}", opts.filters.describe())?;
    if let Some(note) = &opts.user_note {
        writeln!(out, "{note}")?;
    }
    if high {
        writeln!(out, "{HIGH_RISK_WARNING}")?;
    }
    writeln!(out)?;
    warn_incomplete(&result, out)?;
    let candidates = detector::detect(&result.tree, &opts.rules, home);
    // Risk levels that `--rule` alone would have reached, had the risk not defaulted to low.
    let mut other_risks: Vec<RiskLevel> = Vec::new();
    if opts.risk_defaulted && !opts.filters.rule.is_empty() {
        let any_risk = Filters {
            risk: Vec::new(),
            ..opts.filters.clone()
        };
        other_risks.extend(
            candidates
                .iter()
                .filter(|c| any_risk.matches(c) && cleanable(c))
                .map(|c| c.risk),
        );
        other_risks.sort();
        other_risks.dedup();
    }
    let (selected, excluded) = select_for_clean(candidates, &opts.filters);
    let plan = cleaner::plan(&result.tree, &selected);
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
    let note_excluded = |out: &mut dyn Write| {
        if excluded == 0 {
            return Ok(());
        }
        writeln!(
            out,
            "{excluded} matching item(s) are not cleaned automatically (managed / inspect only / \
             not regenerable); see `shift-out junk`."
        )
    };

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
        note_excluded(out)?;
        if high {
            writeln!(out, "{HIGH_RISK_WARNING}")?;
        }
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
    note_excluded(out)?;

    if !opts.yes && !plan.items.is_empty() {
        if high {
            writeln!(out, "\n{HIGH_RISK_WARNING}")?;
        }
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
    let (set, mut user) = effective_rules(file)?;
    let rule = |id: &str| set.rules.iter().find(|rule| rule.id == id);

    let changed = match action {
        None => return Ok(list_rules(&set, &user, json, file, out)?),
        Some(RulesAction::List { json: list_json }) => {
            return Ok(list_rules(&set, &user, json || *list_json, file, out)?);
        }
        Some(RulesAction::Path) => unreachable!("handled above"),
        Some(RulesAction::SetRisk { id, risk }) => {
            let rule = rule(id).ok_or_else(|| {
                format!("unknown rule id `{id}`: nothing was changed. See `shift-out rules` for the ids")
            })?;
            if rule.default_risk == RiskLevel::Protected {
                return Err(format!(
                    "`{id}` is a Protected rule; its risk cannot be changed. Nothing was changed"
                )
                .into());
            }
            user.set_risk(id, *risk);
            format!(
                "{id}: risk {} -> {} (default {})",
                risk_label(rule.risk),
                risk_label(*risk),
                risk_label(rule.default_risk)
            )
        }
        Some(RulesAction::Reset { id }) => {
            if !user.clear_risk(id) {
                writeln!(out, "No override for `{id}` in {}; nothing was changed.", file.display())?;
                return Ok(());
            }
            match rule(id) {
                Some(rule) => format!(
                    "{id}: override removed, risk is back to {}",
                    risk_label(rule.default_risk)
                ),
                None => format!("{id}: override removed"),
            }
        }
        Some(RulesAction::Ignore { path }) => {
            let path = ignore_path(path, home)?;
            if user.ignores().contains(&path) {
                writeln!(out, "{path} is already ignored; nothing was changed.")?;
                return Ok(());
            }
            user.add_ignore(&path)?;
            format!("Ignoring {path}")
        }
        Some(RulesAction::Unignore { path }) => {
            let written = path.to_string_lossy().into_owned();
            let stored = ignore_path(path, home)?;
            if !user.remove_ignore(&stored) && !user.remove_ignore(&written) {
                writeln!(out, "{stored} is not in the ignore list; nothing was changed.")?;
                return Ok(());
            }
            format!("No longer ignoring {stored}")
        }
    };
    // Never save a file that would then fail to load.
    RuleSet::builtin()?.with_user(&user)?;
    user.save(file)?;
    writeln!(out, "{changed}\nSaved {}", file.display())?;
    Ok(())
}

/// The form an ignore path is stored in: absolute, or `~/...` when it is under `home`.
/// Relative paths are resolved against the current directory. `..` is left in, so the core
/// rejects it.
fn ignore_path(path: &Path, home: &Path) -> CliResult<String> {
    let path = if path.starts_with("~") || path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    // Drops `.` components and trailing slashes.
    let path: PathBuf = path.components().collect();
    let path = match path.strip_prefix(home) {
        Ok(rest) if !rest.as_os_str().is_empty() => Path::new("~").join(rest),
        _ => path,
    };
    Ok(path
        .to_str()
        .ok_or_else(|| format!("{}: not valid UTF-8", path.display()))?
        .to_string())
}

fn list_rules(
    set: &RuleSet,
    user: &UserRules,
    json: bool,
    file: &Path,
    out: &mut dyn Write,
) -> std::io::Result<()> {
    let overrides = user.overrides();
    let overridden = |id: &str| overrides.iter().any(|(rule, _)| rule == id);
    let rules = set.list();
    let ignores = user.ignores();

    if json {
        writeln!(out, "{{")?;
        writeln!(out, "  \"file\": {},", json_str(&file.to_string_lossy()))?;
        writeln!(out, "  \"rules\": [")?;
        for (i, rule) in rules.iter().enumerate() {
            writeln!(
                out,
                "    {{\"id\": {}, \"name\": {}, \"category\": {}, \"default_risk\": {}, \
                 \"risk\": {}, \"overridden\": {}, \"user_defined\": {}}}{}",
                json_str(&rule.id),
                json_str(&rule.name),
                json_str(category_label(rule.category)),
                json_str(risk_label(rule.default_risk)),
                json_str(risk_label(rule.risk)),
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

    fn filters(risk: &[RiskLevel]) -> Filters {
        Filters {
            risk: risk.to_vec(),
            ..Filters::default()
        }
    }

    #[test]
    fn clean_selection_by_risk_regenerability_and_strategy() {
        use CleanupStrategy::*;
        use Regenerability::*;
        use RiskLevel::*;
        // (risk, regenerability, strategy, selected when its own risk level is asked for)
        let cases = [
            (Low, Regenerable, MoveToTrash, true),
            (Low, ConditionallyRegenerable, MoveToTrash, true),
            (Low, Unknown, MoveToTrash, true),
            (Low, NotRegenerable, MoveToTrash, false),
            (Medium, Regenerable, MoveToTrash, true),
            (Medium, NotRegenerable, MoveToTrash, false),
            (High, Regenerable, MoveToTrash, true),
            (High, ConditionallyRegenerable, MoveToTrash, true),
            (High, NotRegenerable, MoveToTrash, false),
            (High, Regenerable, InspectOnly, false),
            (High, Regenerable, PermanentDelete, false),
            (High, Regenerable, ManagedOperation(ManagedAction::DockerPrune), false),
            (Low, Regenerable, InspectOnly, false),
            (Low, Regenerable, PermanentDelete, false),
            (Low, Regenerable, ManagedOperation(ManagedAction::EmptyTrash), false),
            (Medium, Regenerable, ManagedOperation(ManagedAction::NpmCacheClean), false),
        ];
        for (risk, regenerability, strategy, expected) in cases {
            let c = candidate(risk, regenerability, strategy);
            let (selected, excluded) = select_for_clean(vec![c.clone()], &filters(&[risk]));
            assert_eq!(selected.len(), usize::from(expected), "{c:?}");
            assert_eq!(excluded, usize::from(!expected), "{c:?}");
            // Every level asked for at once gives the same answer.
            let (selected, _) = select_for_clean(vec![c.clone()], &filters(&[Low, Medium, High]));
            assert_eq!(selected.len(), usize::from(expected), "{c:?}");
            // A level that was not asked for is neither selected nor counted as excluded.
            let other = if risk == Low { Medium } else { Low };
            assert_eq!(select_for_clean(vec![c], &filters(&[other])), (Vec::new(), 0));
        }
    }

    #[test]
    fn protected_is_never_selected_even_if_the_filter_names_it() {
        use RiskLevel::*;
        let c = candidate(Protected, Regenerability::Regenerable, CleanupStrategy::MoveToTrash);
        for risk in [vec![], vec![Protected], vec![Low, Medium, High]] {
            let (selected, _) = select_for_clean(vec![c.clone()], &filters(&risk));
            assert!(selected.is_empty(), "{risk:?}");
        }
    }

    #[test]
    fn min_size_and_rule_filters() {
        let mut c = candidate(
            RiskLevel::Low,
            Regenerability::Regenerable,
            CleanupStrategy::MoveToTrash,
        );
        c.estimated_reclaimable_bytes = Some(1000);
        let with = |min_size, rule: &[&str]| Filters {
            risk: Vec::new(),
            min_size,
            rule: rule.iter().map(|id| id.to_string()).collect(),
        };
        assert!(with(None, &[]).matches(&c));
        assert!(with(Some(999), &[]).matches(&c));
        assert!(with(Some(1000), &[]).matches(&c), "exactly equal is included");
        assert!(!with(Some(1001), &[]).matches(&c));
        assert!(with(None, &["r"]).matches(&c));
        assert!(with(None, &["other", "r"]).matches(&c));
        assert!(!with(None, &["other"]).matches(&c));
        // Unknown size counts as 0.
        c.estimated_reclaimable_bytes = None;
        assert!(with(Some(0), &[]).matches(&c));
        assert!(!with(Some(1), &[]).matches(&c));
    }

    #[test]
    fn size_parsing() {
        for (text, bytes) in [
            ("0", 0),
            ("123456", 123_456),
            ("42B", 42),
            ("1KB", 1_000),
            ("500MB", 500_000_000),
            ("500mb", 500_000_000),
            ("1GB", 1_000_000_000),
            ("1.5gb", 1_500_000_000),
            ("1.5 GB", 1_500_000_000),
            ("0.5Kb", 500),
            ("2TB", 2_000_000_000_000),
        ] {
            assert_eq!(parse_size(text), Ok(bytes), "{text}");
        }
        for text in [
            "", "GB", "abc", "-1", "-1GB", "1.5", "1..5GB", "1XB", "1GiB", "1e3", "1 000", "inf",
            "nan", "99999999999999TB", "99999999999999999999999",
        ] {
            assert!(parse_size(text).is_err(), "{text:?} should be rejected");
        }
    }
}
