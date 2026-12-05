//! Which candidates may be cleaned and which ones a filter selects. The one set of rules for
//! both clients; see `spec/cleanup.md`.

use crate::detector::RuleSet;
use crate::model::{CleanupStrategy, JunkCandidate, ManagedAction, Regenerability, RiskLevel};

/// The risk levels a filter lets through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RiskFilter {
    /// Every level, Protected included. What a listing shows.
    Any,
    /// Only these levels.
    Only(Vec<RiskLevel>),
}

impl RiskFilter {
    pub fn allows(&self, risk: RiskLevel) -> bool {
        match self {
            RiskFilter::Any => true,
            RiskFilter::Only(levels) => levels.contains(&risk),
        }
    }
}

/// Conditions joined with AND: risk, minimum size, rule ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filter {
    pub risks: RiskFilter,
    /// Estimated reclaimable bytes must be at least this (inclusive). 0 is no minimum.
    pub min_size: u64,
    /// Only candidates of these rule ids. Empty is every rule.
    pub rules: Vec<String>,
    /// The explicit opt-in for candidates that cannot be regenerated (e.g. logs).
    pub include_not_regenerable: bool,
}

impl Filter {
    /// What a cleanup selects when nobody asked for more: Low risk only.
    pub fn default_for_clean() -> Filter {
        Filter {
            risks: RiskFilter::Only(vec![RiskLevel::Low]),
            ..Filter::listing()
        }
    }

    /// Every candidate: what a listing shows.
    pub fn listing() -> Filter {
        Filter {
            risks: RiskFilter::Any,
            min_size: 0,
            rules: Vec::new(),
            include_not_regenerable: false,
        }
    }
}

/// Why a candidate cannot be cleaned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Exclusion {
    /// Protected risk. No option changes this.
    Protected,
    /// Its strategy is not `Remove`: a managed operation or inspect only. No option changes
    /// this.
    NotRemovable,
    /// It cannot be regenerated and the caller did not opt in.
    NotRegenerable,
}

/// The size every filter, sort order and total uses: what removing the candidate is estimated
/// to free. An unknown size counts as 0.
pub fn reclaimable_bytes(candidate: &JunkCandidate) -> u64 {
    candidate.estimated_reclaimable_bytes.unwrap_or(0)
}

/// The size the candidate takes on disk: the allocated size the file tree shows for it.
pub fn size_on_disk_bytes(candidate: &JunkCandidate) -> u64 {
    candidate.size_on_disk_bytes
}

/// The part of the size on disk that removing the candidate does not free: files that have a
/// hard link outside it. Size on disk minus the estimate; 0 when the estimate is unknown.
pub fn shared_bytes(candidate: &JunkCandidate) -> u64 {
    match candidate.estimated_reclaimable_bytes {
        Some(reclaimable) => candidate.size_on_disk_bytes.saturating_sub(reclaimable),
        None => 0,
    }
}

/// Why the estimate is smaller than the size on disk, as one sentence both clients show
/// unchanged; `None` when the two are the same.
pub fn shared_explanation(candidate: &JunkCandidate) -> Option<String> {
    let shared = shared_bytes(candidate);
    (shared > 0).then(|| {
        format!(
            "{} is shared with files outside this item through hard links and stays on disk.",
            human_size(shared)
        )
    })
}

/// A size in decimal units, like Finder and the macOS storage settings. The one formatter
/// both clients use.
pub fn human_size(bytes: u64) -> String {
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

/// Whether anyone may select `candidate`, by a filter or by hand.
pub fn cleanability(
    candidate: &JunkCandidate,
    include_not_regenerable: bool,
) -> Result<(), Exclusion> {
    if candidate.risk == RiskLevel::Protected {
        return Err(Exclusion::Protected);
    }
    if candidate.cleanup_strategy != CleanupStrategy::Remove {
        return Err(Exclusion::NotRemovable);
    }
    if candidate.regenerability == Regenerability::NotRegenerable && !include_not_regenerable {
        return Err(Exclusion::NotRegenerable);
    }
    Ok(())
}

/// True when `candidate` is cleanable only through the explicit opt-in for items that cannot
/// be regenerated. Clients warn about every such item in a selection.
pub fn is_not_regenerable(candidate: &JunkCandidate) -> bool {
    cleanability(candidate, false) == Err(Exclusion::NotRegenerable)
}

/// What the user runs or does instead for an item this tool does not clean itself.
pub fn managed_command(action: ManagedAction) -> &'static str {
    match action {
        ManagedAction::DockerPrune => "docker system prune",
        ManagedAction::SimctlDeleteUnavailable => "xcrun simctl delete unavailable",
        ManagedAction::TmutilDeleteLocalSnapshots => "tmutil deletelocalsnapshots",
        ManagedAction::PnpmStorePrune => "pnpm store prune",
        ManagedAction::NpmCacheClean => "npm cache clean --force",
        ManagedAction::EmptyTrash => "emptying the Trash in Finder",
    }
}

/// Why `candidate` cannot be selected, as one sentence both clients show unchanged; `None`
/// when it can. More precise than [`Exclusion`]: each cleanup strategy has its own text, and
/// a managed item names the command that cleans it.
pub fn exclusion_reason(
    candidate: &JunkCandidate,
    include_not_regenerable: bool,
) -> Option<String> {
    let reason = cleanability(candidate, include_not_regenerable).err()?;
    Some(match (reason, candidate.cleanup_strategy) {
        (Exclusion::Protected, _) => "Protected: shift-out never cleans it.".to_string(),
        (Exclusion::NotRegenerable, _) => "It cannot be regenerated: it is selected only when \
             items that cannot be regenerated are explicitly included."
            .to_string(),
        (_, CleanupStrategy::ManagedOperation(ManagedAction::EmptyTrash)) => {
            "It is freed by emptying the Trash in Finder, which shift-out does not do.".to_string()
        }
        (_, CleanupStrategy::ManagedOperation(action)) => format!(
            "It is cleaned by its own tool, not by removing its files: run `{}` yourself; \
             shift-out does not run it.",
            managed_command(action)
        ),
        (_, CleanupStrategy::InspectOnly) => {
            "Inspect only: shift-out lists it for you to look at and never cleans it.".to_string()
        }
        // Not reached: a candidate that is cleaned by removing its files is excluded only for
        // the two reasons above.
        (_, CleanupStrategy::Remove) => "It cannot be selected.".to_string(),
    })
}

/// Risk, size and rule only: which candidates a listing shows.
pub fn matches(candidate: &JunkCandidate, filter: &Filter) -> bool {
    filter.risks.allows(candidate.risk)
        && reclaimable_bytes(candidate) >= filter.min_size
        && (filter.rules.is_empty() || filter.rules.contains(&candidate.rule_id))
}

/// Indices into the candidate slice that was selected from, in its order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Selection {
    /// Candidates that match the filter and are cleanable.
    pub selected: Vec<usize>,
    /// Candidates that match the filter but are not cleanable, with the reason.
    pub excluded: Vec<(usize, Exclusion)>,
    /// True when a High risk candidate is selected. Clients warn before cleaning.
    pub includes_high: bool,
    /// The selected candidates that cannot be regenerated: a subset of `selected`, there only
    /// because of the opt-in. Clients warn about each one before cleaning.
    pub not_regenerable: Vec<usize>,
}

impl Selection {
    /// Files `index` under selected or excluded, by the cleanability rules alone.
    fn consider(&mut self, index: usize, candidate: &JunkCandidate, include_not_regenerable: bool) {
        match cleanability(candidate, include_not_regenerable) {
            Ok(()) => {
                self.includes_high |= candidate.risk == RiskLevel::High;
                if is_not_regenerable(candidate) {
                    self.not_regenerable.push(index);
                }
                self.selected.push(index);
            }
            Err(reason) => self.excluded.push((index, reason)),
        }
    }
}

/// The candidates `filter` selects for cleaning: those that match it and are cleanable.
pub fn select(candidates: &[JunkCandidate], filter: &Filter) -> Selection {
    let mut selection = Selection::default();
    for (index, candidate) in candidates.iter().enumerate() {
        if matches(candidate, filter) {
            selection.consider(index, candidate, filter.include_not_regenerable);
        }
    }
    selection
}

/// The selection of a hand-picked set: `picked` are indices into `candidates`, in any order.
/// Being picked is never enough: the cleanability rules are applied again, so `selected` holds
/// only cleanable candidates and the rest of `picked` is in `excluded`. Indices outside
/// `candidates` and repeats are dropped.
pub fn select_among(
    candidates: &[JunkCandidate],
    picked: &[usize],
    include_not_regenerable: bool,
) -> Selection {
    let mut picked: Vec<usize> = picked
        .iter()
        .copied()
        .filter(|&index| index < candidates.len())
        .collect();
    picked.sort_unstable();
    picked.dedup();
    let mut selection = Selection::default();
    for index in picked {
        selection.consider(index, &candidates[index], include_not_regenerable);
    }
    selection
}

/// A rule id of a filter that is not in the effective rule set.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "unknown rule id `{id}`: nothing was selected for it. Known rule ids: {}",
    .known.join(", ")
)]
pub struct UnknownRule {
    pub id: String,
    pub known: Vec<String>,
}

/// A typo in a rule filter must not silently select nothing.
pub fn validate_rule_ids(filter: &Filter, rules: &RuleSet) -> Result<(), UnknownRule> {
    match filter
        .rules
        .iter()
        .find(|id| !rules.rules.iter().any(|rule| &rule.id == *id))
    {
        Some(id) => Err(UnknownRule {
            id: id.clone(),
            known: rules.rules.iter().map(|rule| rule.id.clone()).collect(),
        }),
        None => Ok(()),
    }
}

/// The text that could not be read as a size.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` is not a size; use bytes or a number with KB, MB, GB or TB, e.g. 500MB or 1.5GB")]
pub struct SizeError(pub String);

/// Plain bytes, or a number with a decimal unit: `500MB`, `1.5gb`.
pub fn parse_size(text: &str) -> Result<u64, SizeError> {
    let bad = || SizeError(text.to_string());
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

/// The text that could not be read as a risk level.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RiskError {
    /// From [`parse_risks`].
    #[error("`{0}` is not a risk level to filter by; accepted levels are low, medium, high")]
    NotAFilterLevel(String),
    /// From [`parse_risk_level`].
    #[error("`{0}` is not a risk level; accepted levels are low, medium, high, protected")]
    NotALevel(String),
}

/// One risk level by name, Protected included: what a rule can be set to.
pub fn parse_risk_level(text: &str) -> Result<RiskLevel, RiskError> {
    match text.trim() {
        "low" => Ok(RiskLevel::Low),
        "medium" => Ok(RiskLevel::Medium),
        "high" => Ok(RiskLevel::High),
        "protected" => Ok(RiskLevel::Protected),
        other => Err(RiskError::NotALevel(other.to_string())),
    }
}

/// Comma-separated levels: `low`, `low,medium`. Protected is not accepted: nothing selects it.
pub fn parse_risks(text: &str) -> Result<RiskFilter, RiskError> {
    let mut levels = Vec::new();
    for part in text.split(',') {
        levels.push(match parse_risk_level(part) {
            Ok(RiskLevel::Protected) | Err(_) => {
                return Err(RiskError::NotAFilterLevel(part.trim().to_string()));
            }
            Ok(level) => level,
        });
    }
    levels.sort();
    levels.dedup();
    Ok(RiskFilter::Only(levels))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use crate::model::{JunkCategory, ManagedAction};

    use CleanupStrategy::{InspectOnly, ManagedOperation, Remove};
    use Regenerability::{ConditionallyRegenerable, NotRegenerable, Regenerable, Unknown};
    use RiskLevel::{High, Low, Medium, Protected};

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
            size_on_disk_bytes: 0,
            cleanup_strategy,
        }
    }

    fn sized(risk: RiskLevel, rule: &str, bytes: Option<u64>) -> JunkCandidate {
        JunkCandidate {
            rule_id: rule.into(),
            estimated_reclaimable_bytes: bytes,
            ..candidate(risk, Regenerable, Remove)
        }
    }

    fn only(levels: &[RiskLevel]) -> Filter {
        Filter {
            risks: RiskFilter::Only(levels.to_vec()),
            ..Filter::listing()
        }
    }

    /// Every option that widens a selection, at once.
    fn everything() -> Filter {
        Filter {
            include_not_regenerable: true,
            ..Filter::listing()
        }
    }

    #[test]
    fn cleanable_is_remove_and_not_protected() {
        let managed = ManagedOperation(ManagedAction::DockerPrune);
        // (risk, regenerability, strategy, verdict without the opt-in, verdict with it)
        let cases = [
            (Low, Regenerable, Remove, Ok(()), Ok(())),
            (Low, ConditionallyRegenerable, Remove, Ok(()), Ok(())),
            (Low, Unknown, Remove, Ok(()), Ok(())),
            (Medium, Regenerable, Remove, Ok(()), Ok(())),
            (High, Regenerable, Remove, Ok(()), Ok(())),
            (
                Low,
                NotRegenerable,
                Remove,
                Err(Exclusion::NotRegenerable),
                Ok(()),
            ),
            (
                High,
                NotRegenerable,
                Remove,
                Err(Exclusion::NotRegenerable),
                Ok(()),
            ),
            (
                Low,
                Regenerable,
                InspectOnly,
                Err(Exclusion::NotRemovable),
                Err(Exclusion::NotRemovable),
            ),
            (
                Medium,
                Regenerable,
                managed,
                Err(Exclusion::NotRemovable),
                Err(Exclusion::NotRemovable),
            ),
            (
                Protected,
                Regenerable,
                Remove,
                Err(Exclusion::Protected),
                Err(Exclusion::Protected),
            ),
            // The reason that no option lifts comes first.
            (
                Protected,
                NotRegenerable,
                InspectOnly,
                Err(Exclusion::Protected),
                Err(Exclusion::Protected),
            ),
            (
                High,
                NotRegenerable,
                InspectOnly,
                Err(Exclusion::NotRemovable),
                Err(Exclusion::NotRemovable),
            ),
        ];
        for (risk, regenerability, strategy, without, with) in cases {
            let c = candidate(risk, regenerability, strategy);
            assert_eq!(cleanability(&c, false), without, "{c:?}");
            assert_eq!(cleanability(&c, true), with, "{c:?}");
        }
    }

    #[test]
    fn never_cleanable_candidates_are_not_selected_with_every_option_on() {
        let candidates = [
            candidate(Protected, Regenerable, Remove),
            candidate(
                Low,
                Regenerable,
                ManagedOperation(ManagedAction::EmptyTrash),
            ),
            candidate(Low, Regenerable, InspectOnly),
            candidate(High, NotRegenerable, InspectOnly),
        ];
        let named = Filter {
            risks: RiskFilter::Only(vec![Low, Medium, High, Protected]),
            ..everything()
        };
        for filter in [everything(), named] {
            let selection = select(&candidates, &filter);
            assert_eq!(selection.selected, Vec::<usize>::new());
            assert!(!selection.includes_high);
            assert_eq!(
                selection.excluded,
                [
                    (0, Exclusion::Protected),
                    (1, Exclusion::NotRemovable),
                    (2, Exclusion::NotRemovable),
                    (3, Exclusion::NotRemovable),
                ]
            );
        }
    }

    #[test]
    fn default_selection_is_low_only() {
        let candidates = [
            candidate(Low, Regenerable, Remove),
            candidate(Medium, Regenerable, Remove),
            candidate(High, Regenerable, Remove),
            candidate(Low, NotRegenerable, Remove),
            candidate(Low, Regenerable, InspectOnly),
            candidate(Protected, Regenerable, Remove),
        ];
        let selection = select(&candidates, &Filter::default_for_clean());
        assert_eq!(selection.selected, [0]);
        assert!(!selection.includes_high);
        // Only what matched the filter is reported as excluded: the Low ones.
        assert_eq!(
            selection.excluded,
            [(3, Exclusion::NotRegenerable), (4, Exclusion::NotRemovable)]
        );
    }

    #[test]
    fn a_selection_holds_only_the_risk_levels_asked_for() {
        let candidates = [
            candidate(Low, Regenerable, Remove),
            candidate(Medium, Regenerable, Remove),
            candidate(High, Regenerable, Remove),
        ];
        for (levels, selected, includes_high) in [
            (vec![Low], vec![0], false),
            (vec![Medium], vec![1], false),
            (vec![Low, Medium], vec![0, 1], false),
            (vec![High], vec![2], true),
            (vec![Low, Medium, High], vec![0, 1, 2], true),
            (vec![], vec![], false),
        ] {
            let selection = select(&candidates, &only(&levels));
            assert_eq!(selection.selected, selected, "{levels:?}");
            assert_eq!(selection.includes_high, includes_high, "{levels:?}");
            assert!(selection.excluded.is_empty());
        }
    }

    #[test]
    fn high_is_flagged_only_when_a_high_candidate_is_selected() {
        // Asked for, but the only High candidate is inspect only.
        let candidates = [
            candidate(Low, Regenerable, Remove),
            candidate(High, Regenerable, InspectOnly),
        ];
        let selection = select(&candidates, &only(&[Low, High]));
        assert_eq!(selection.selected, [0]);
        assert!(!selection.includes_high);
    }

    #[test]
    fn not_regenerable_needs_the_opt_in() {
        let candidates = [
            candidate(Low, NotRegenerable, Remove),
            candidate(Low, Regenerable, Remove),
        ];
        let without = select(&candidates, &Filter::default_for_clean());
        assert_eq!(without.selected, [1]);
        assert_eq!(without.excluded, [(0, Exclusion::NotRegenerable)]);

        let with = select(
            &candidates,
            &Filter {
                include_not_regenerable: true,
                ..Filter::default_for_clean()
            },
        );
        assert_eq!(with.selected, [0, 1]);
        assert!(with.excluded.is_empty());
    }

    #[test]
    fn size_threshold_is_inclusive_and_unknown_size_is_zero() {
        const GB: u64 = 1_000_000_000;
        let min = |min_size| Filter {
            min_size,
            ..Filter::listing()
        };
        let exact = sized(Low, "r", Some(GB));
        assert!(matches(&exact, &min(0)));
        assert!(matches(&exact, &min(GB - 1)));
        assert!(matches(&exact, &min(GB)), "exactly equal is included");
        assert!(!matches(&exact, &min(GB + 1)));

        let unknown = sized(Low, "r", None);
        assert_eq!(reclaimable_bytes(&unknown), 0);
        assert!(matches(&unknown, &min(0)));
        assert!(!matches(&unknown, &min(1)));

        let candidates = [
            sized(Low, "r", Some(GB)),
            sized(Low, "r", Some(GB - 1)),
            unknown,
        ];
        assert_eq!(select(&candidates, &min(GB)).selected, [0]);
    }

    #[test]
    fn rule_filter_keeps_only_the_named_rules() {
        let c = sized(Low, "r", Some(1000));
        let rules = |ids: &[&str]| Filter {
            rules: ids.iter().map(|id| id.to_string()).collect(),
            ..Filter::listing()
        };
        assert!(matches(&c, &rules(&[])));
        assert!(matches(&c, &rules(&["r"])));
        assert!(matches(&c, &rules(&["other", "r"])));
        assert!(!matches(&c, &rules(&["other"])));
    }

    #[test]
    fn filters_compose_with_and() {
        // One candidate per combination of (risk ok, size ok, rule ok).
        let candidates = [
            sized(Low, "a", Some(500)),    // all three
            sized(Medium, "a", Some(500)), // wrong risk
            sized(Low, "a", Some(499)),    // too small
            sized(Low, "b", Some(500)),    // wrong rule
            sized(Medium, "b", Some(1)),   // nothing
        ];
        let filter = Filter {
            risks: RiskFilter::Only(vec![Low]),
            min_size: 500,
            rules: vec!["a".into()],
            include_not_regenerable: false,
        };
        let listed: Vec<usize> = (0..candidates.len())
            .filter(|&ix| matches(&candidates[ix], &filter))
            .collect();
        assert_eq!(listed, [0]);
        assert_eq!(select(&candidates, &filter).selected, [0]);

        // Dropping one condition at a time lets exactly one more through.
        let any_risk = Filter {
            risks: RiskFilter::Any,
            ..filter.clone()
        };
        assert_eq!(select(&candidates, &any_risk).selected, [0, 1]);
        let any_size = Filter {
            min_size: 0,
            ..filter.clone()
        };
        assert_eq!(select(&candidates, &any_size).selected, [0, 2]);
        let any_rule = Filter {
            rules: Vec::new(),
            ..filter
        };
        assert_eq!(select(&candidates, &any_rule).selected, [0, 3]);
    }

    #[test]
    fn listing_matches_every_candidate_protected_included() {
        for c in [
            candidate(Protected, NotRegenerable, InspectOnly),
            candidate(High, Regenerable, InspectOnly),
            candidate(Low, Regenerable, Remove),
        ] {
            assert!(matches(&c, &Filter::listing()));
        }
        // `matches` ignores cleanability: a listing shows what a cleanup would leave out.
        let logs = candidate(Low, NotRegenerable, Remove);
        assert!(matches(&logs, &Filter::default_for_clean()));
    }

    #[test]
    fn unknown_rule_id_is_an_error_naming_the_known_ids() {
        let rules = RuleSet::builtin().unwrap();
        let with = |ids: &[&str]| Filter {
            rules: ids.iter().map(|id| id.to_string()).collect(),
            ..Filter::listing()
        };
        assert_eq!(validate_rule_ids(&with(&[]), &rules), Ok(()));
        assert_eq!(validate_rule_ids(&with(&["app-caches"]), &rules), Ok(()));

        let err = validate_rule_ids(&with(&["app-caches", "app-cache"]), &rules).unwrap_err();
        assert_eq!(err.id, "app-cache");
        assert_eq!(err.known.len(), rules.rules.len());
        assert!(err.known.contains(&"app-caches".to_string()));
        let text = err.to_string();
        assert!(text.starts_with("unknown rule id `app-cache`"), "{text}");
        assert!(text.contains("Known rule ids: ") && text.contains("app-caches"));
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
            "",
            "GB",
            "abc",
            "-1",
            "-1GB",
            "1.5",
            "1..5GB",
            "1XB",
            "1GiB",
            "1e3",
            "1 000",
            "inf",
            "nan",
            "99999999999999TB",
            "99999999999999999999999",
        ] {
            assert_eq!(parse_size(text), Err(SizeError(text.into())), "{text:?}");
        }
        assert_eq!(
            parse_size("1GiB").unwrap_err().to_string(),
            "`1GiB` is not a size; use bytes or a number with KB, MB, GB or TB, \
             e.g. 500MB or 1.5GB"
        );
    }

    #[test]
    fn risk_parsing() {
        for (text, levels) in [
            ("low", vec![Low]),
            ("low,medium", vec![Low, Medium]),
            ("high, low", vec![Low, High]),
            ("medium,medium", vec![Medium]),
            ("low,medium,high", vec![Low, Medium, High]),
        ] {
            assert_eq!(parse_risks(text), Ok(RiskFilter::Only(levels)), "{text}");
        }
        for text in ["", "protected", "low,protected", "Low", "low,", "any", "lo"] {
            assert!(parse_risks(text).is_err(), "{text:?} should be rejected");
        }
        assert_eq!(
            parse_risks("low,protected"),
            Err(RiskError::NotAFilterLevel("protected".into()))
        );
        assert_eq!(
            parse_risks("lo").unwrap_err().to_string(),
            "`lo` is not a risk level to filter by; accepted levels are low, medium, high"
        );
    }

    #[test]
    fn risk_level_parsing_accepts_protected() {
        for (text, level) in [
            ("low", Low),
            ("medium", Medium),
            ("high", High),
            ("protected", Protected),
            (" high ", High),
        ] {
            assert_eq!(parse_risk_level(text), Ok(level), "{text}");
        }
        for text in ["", "Low", "low,medium", "any", "prot"] {
            assert_eq!(
                parse_risk_level(text),
                Err(RiskError::NotALevel(text.into())),
                "{text:?}"
            );
        }
        assert_eq!(
            parse_risk_level("urgent").unwrap_err().to_string(),
            "`urgent` is not a risk level; accepted levels are low, medium, high, protected"
        );
    }

    #[test]
    fn selection_names_the_selected_items_that_needed_the_opt_in() {
        let candidates = [
            candidate(Low, NotRegenerable, Remove),
            candidate(Low, Regenerable, Remove),
            candidate(High, NotRegenerable, Remove),
            candidate(Low, NotRegenerable, InspectOnly),
            candidate(Protected, NotRegenerable, Remove),
        ];
        // Only the first and third are cleanable through the opt-in; the last two are never
        // cleanable, so the opt-in is not what keeps them out.
        let flags: Vec<bool> = candidates.iter().map(is_not_regenerable).collect();
        assert_eq!(flags, [true, false, true, false, false]);

        let without = select(&candidates, &Filter::listing());
        assert_eq!(without.selected, [1]);
        assert_eq!(without.not_regenerable, Vec::<usize>::new());

        let with = select(&candidates, &everything());
        assert_eq!(with.selected, [0, 1, 2]);
        assert_eq!(with.not_regenerable, [0, 2]);
        assert!(
            with.not_regenerable
                .iter()
                .all(|ix| with.selected.contains(ix))
        );

        // The filter still applies: a Low-only selection does not report the High one.
        let low = select(
            &candidates,
            &Filter {
                include_not_regenerable: true,
                ..Filter::default_for_clean()
            },
        );
        assert_eq!(low.not_regenerable, [0]);
    }

    #[test]
    fn select_among_never_returns_what_may_not_be_cleaned() {
        let candidates = [
            candidate(Low, Regenerable, Remove),
            candidate(Protected, Regenerable, Remove),
            candidate(
                Medium,
                Regenerable,
                ManagedOperation(ManagedAction::DockerPrune),
            ),
            candidate(Low, Regenerable, InspectOnly),
            candidate(Low, NotRegenerable, Remove),
            candidate(High, Regenerable, Remove),
            candidate(Medium, Regenerable, Remove),
        ];
        let all: Vec<usize> = (0..candidates.len()).collect();

        // Everything picked, by hand: only the cleanable ones come back.
        for include in [false, true] {
            let selection = select_among(&candidates, &all, include);
            for &ix in &selection.selected {
                assert_eq!(cleanability(&candidates[ix], include), Ok(()), "{ix}");
            }
            assert_eq!(
                selection.selected.len() + selection.excluded.len(),
                candidates.len()
            );
        }
        let without = select_among(&candidates, &all, false);
        assert_eq!(without.selected, [0, 5, 6]);
        assert!(without.includes_high);
        assert_eq!(without.not_regenerable, Vec::<usize>::new());
        assert_eq!(
            without.excluded,
            [
                (1, Exclusion::Protected),
                (2, Exclusion::NotRemovable),
                (3, Exclusion::NotRemovable),
                (4, Exclusion::NotRegenerable),
            ]
        );
        let with = select_among(&candidates, &all, true);
        assert_eq!(with.selected, [0, 4, 5, 6]);
        assert_eq!(with.not_regenerable, [4]);

        // Only what was picked is considered; order, repeats and stale indices do not matter.
        let some = select_among(&candidates, &[6, 0, 99, 1, 0], true);
        assert_eq!(some.selected, [0, 6]);
        assert_eq!(some.excluded, [(1, Exclusion::Protected)]);
        assert!(!some.includes_high);
        assert_eq!(select_among(&candidates, &[], true), Selection::default());

        // Picking everything is the listing filter's selection.
        assert_eq!(with, select(&candidates, &everything()));
    }

    #[test]
    fn exclusion_reason_is_precise_per_strategy() {
        let reason = |c: &JunkCandidate, include| exclusion_reason(c, include);

        assert_eq!(reason(&candidate(Low, Regenerable, Remove), false), None);
        assert_eq!(
            reason(&candidate(Protected, Regenerable, InspectOnly), true).unwrap(),
            "Protected: shift-out never cleans it."
        );

        let logs = candidate(Low, NotRegenerable, Remove);
        assert!(
            reason(&logs, false)
                .unwrap()
                .starts_with("It cannot be regenerated")
        );
        assert_eq!(reason(&logs, true), None);

        // The strategies `Exclusion::NotRemovable` folds each have their own text.
        let docker = candidate(
            Medium,
            Regenerable,
            ManagedOperation(ManagedAction::DockerPrune),
        );
        let inspect = candidate(Low, Regenerable, InspectOnly);
        let texts: Vec<String> = [&docker, &inspect]
            .map(|c| {
                assert_eq!(cleanability(c, true), Err(Exclusion::NotRemovable));
                reason(c, true).unwrap()
            })
            .into();
        assert!(
            texts[0].contains("run `docker system prune` yourself"),
            "{}",
            texts[0]
        );
        assert!(texts[1].starts_with("Inspect only"), "{}", texts[1]);
        assert!(!texts[0].contains("Trash"), "{}", texts[0]);

        // Every managed item names its own command.
        for action in [
            ManagedAction::DockerPrune,
            ManagedAction::SimctlDeleteUnavailable,
            ManagedAction::TmutilDeleteLocalSnapshots,
            ManagedAction::PnpmStorePrune,
            ManagedAction::NpmCacheClean,
        ] {
            let text = reason(
                &candidate(Low, Regenerable, ManagedOperation(action)),
                false,
            );
            let text = text.unwrap();
            assert!(
                text.contains(&format!("`{}`", managed_command(action))),
                "{text}"
            );
        }
        let trash = candidate(
            Low,
            Regenerable,
            ManagedOperation(ManagedAction::EmptyTrash),
        );
        assert_eq!(
            reason(&trash, false).unwrap(),
            "It is freed by emptying the Trash in Finder, which shift-out does not do."
        );
    }

    #[test]
    fn shared_is_the_size_on_disk_without_the_estimate() {
        let with = |estimate: Option<u64>, on_disk: u64| JunkCandidate {
            size_on_disk_bytes: on_disk,
            ..sized(Low, "r", estimate)
        };
        let equal = with(Some(5000), 5000);
        assert_eq!((size_on_disk_bytes(&equal), shared_bytes(&equal)), (5000, 0));
        assert_eq!(shared_explanation(&equal), None);

        let shared = with(Some(1_000_000), 3_500_000);
        assert_eq!(reclaimable_bytes(&shared), 1_000_000);
        assert_eq!(size_on_disk_bytes(&shared), 3_500_000);
        assert_eq!(shared_bytes(&shared), 2_500_000);
        assert_eq!(
            shared_explanation(&shared).as_deref(),
            Some(
                "2.5 MB is shared with files outside this item through hard links and stays \
                 on disk."
            )
        );

        // Nothing is reclaimable: the whole size on disk is shared.
        let all = with(Some(0), 4096);
        assert_eq!(shared_bytes(&all), 4096);
        assert!(shared_explanation(&all).is_some());

        // An unknown estimate says nothing about sharing.
        let unknown = with(None, 4096);
        assert_eq!((reclaimable_bytes(&unknown), shared_bytes(&unknown)), (0, 0));
        assert_eq!(shared_explanation(&unknown), None);
    }

    #[test]
    fn human_size_uses_decimal_units() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(999), "999 B");
        assert_eq!(human_size(1500), "1.5 KB");
        assert_eq!(human_size(999_960_000), "1.0 GB");
        assert_eq!(human_size(398_000_000_000), "398.0 GB");
    }
}
