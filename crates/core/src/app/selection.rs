//! Which candidates may be cleaned and which ones a filter selects. The one set of rules for
//! both clients; see `spec/cleanup.md`.

use crate::detector::RuleSet;
use crate::model::{CleanupStrategy, JunkCandidate, Regenerability, RiskLevel};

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
    /// Its strategy is a managed operation, inspect only or permanent delete. No option
    /// changes this.
    NotMovedToTrash,
    /// It cannot be regenerated and the caller did not opt in.
    NotRegenerable,
}

/// The size every filter and total uses. An unknown size counts as 0.
pub fn reclaimable_bytes(candidate: &JunkCandidate) -> u64 {
    candidate.estimated_reclaimable_bytes.unwrap_or(0)
}

/// Whether anyone may select `candidate`, by a filter or by hand.
pub fn cleanability(
    candidate: &JunkCandidate,
    include_not_regenerable: bool,
) -> Result<(), Exclusion> {
    if candidate.risk == RiskLevel::Protected {
        return Err(Exclusion::Protected);
    }
    if candidate.cleanup_strategy != CleanupStrategy::MoveToTrash {
        return Err(Exclusion::NotMovedToTrash);
    }
    if candidate.regenerability == Regenerability::NotRegenerable && !include_not_regenerable {
        return Err(Exclusion::NotRegenerable);
    }
    Ok(())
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
}

/// The candidates `filter` selects for cleaning: those that match it and are cleanable.
pub fn select(candidates: &[JunkCandidate], filter: &Filter) -> Selection {
    let mut selection = Selection::default();
    for (index, candidate) in candidates.iter().enumerate() {
        if !matches(candidate, filter) {
            continue;
        }
        match cleanability(candidate, filter.include_not_regenerable) {
            Ok(()) => {
                selection.includes_high |= candidate.risk == RiskLevel::High;
                selection.selected.push(index);
            }
            Err(reason) => selection.excluded.push((index, reason)),
        }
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

/// The level that could not be read as a risk filter.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` is not a risk level to filter by; accepted levels are low, medium, high")]
pub struct RiskError(pub String);

/// Comma-separated levels: `low`, `low,medium`. Protected is not accepted: nothing selects it.
pub fn parse_risks(text: &str) -> Result<RiskFilter, RiskError> {
    let mut levels = Vec::new();
    for part in text.split(',') {
        levels.push(match part.trim() {
            "low" => RiskLevel::Low,
            "medium" => RiskLevel::Medium,
            "high" => RiskLevel::High,
            other => return Err(RiskError(other.to_string())),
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

    use CleanupStrategy::{InspectOnly, ManagedOperation, MoveToTrash, PermanentDelete};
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
            cleanup_strategy,
        }
    }

    fn sized(risk: RiskLevel, rule: &str, bytes: Option<u64>) -> JunkCandidate {
        JunkCandidate {
            rule_id: rule.into(),
            estimated_reclaimable_bytes: bytes,
            ..candidate(risk, Regenerable, MoveToTrash)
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
    fn cleanable_is_move_to_trash_and_not_protected() {
        let managed = ManagedOperation(ManagedAction::DockerPrune);
        // (risk, regenerability, strategy, verdict without the opt-in, verdict with it)
        let cases = [
            (Low, Regenerable, MoveToTrash, Ok(()), Ok(())),
            (Low, ConditionallyRegenerable, MoveToTrash, Ok(()), Ok(())),
            (Low, Unknown, MoveToTrash, Ok(()), Ok(())),
            (Medium, Regenerable, MoveToTrash, Ok(()), Ok(())),
            (High, Regenerable, MoveToTrash, Ok(()), Ok(())),
            (
                Low,
                NotRegenerable,
                MoveToTrash,
                Err(Exclusion::NotRegenerable),
                Ok(()),
            ),
            (
                High,
                NotRegenerable,
                MoveToTrash,
                Err(Exclusion::NotRegenerable),
                Ok(()),
            ),
            (
                Low,
                Regenerable,
                InspectOnly,
                Err(Exclusion::NotMovedToTrash),
                Err(Exclusion::NotMovedToTrash),
            ),
            (
                Low,
                Regenerable,
                PermanentDelete,
                Err(Exclusion::NotMovedToTrash),
                Err(Exclusion::NotMovedToTrash),
            ),
            (
                Medium,
                Regenerable,
                managed,
                Err(Exclusion::NotMovedToTrash),
                Err(Exclusion::NotMovedToTrash),
            ),
            (
                Protected,
                Regenerable,
                MoveToTrash,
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
                Err(Exclusion::NotMovedToTrash),
                Err(Exclusion::NotMovedToTrash),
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
            candidate(Protected, Regenerable, MoveToTrash),
            candidate(
                Low,
                Regenerable,
                ManagedOperation(ManagedAction::EmptyTrash),
            ),
            candidate(Low, Regenerable, InspectOnly),
            candidate(Low, Regenerable, PermanentDelete),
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
                    (1, Exclusion::NotMovedToTrash),
                    (2, Exclusion::NotMovedToTrash),
                    (3, Exclusion::NotMovedToTrash),
                    (4, Exclusion::NotMovedToTrash),
                ]
            );
        }
    }

    #[test]
    fn default_selection_is_low_only() {
        let candidates = [
            candidate(Low, Regenerable, MoveToTrash),
            candidate(Medium, Regenerable, MoveToTrash),
            candidate(High, Regenerable, MoveToTrash),
            candidate(Low, NotRegenerable, MoveToTrash),
            candidate(Low, Regenerable, InspectOnly),
            candidate(Protected, Regenerable, MoveToTrash),
        ];
        let selection = select(&candidates, &Filter::default_for_clean());
        assert_eq!(selection.selected, [0]);
        assert!(!selection.includes_high);
        // Only what matched the filter is reported as excluded: the Low ones.
        assert_eq!(
            selection.excluded,
            [
                (3, Exclusion::NotRegenerable),
                (4, Exclusion::NotMovedToTrash)
            ]
        );
    }

    #[test]
    fn a_selection_holds_only_the_risk_levels_asked_for() {
        let candidates = [
            candidate(Low, Regenerable, MoveToTrash),
            candidate(Medium, Regenerable, MoveToTrash),
            candidate(High, Regenerable, MoveToTrash),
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
            candidate(Low, Regenerable, MoveToTrash),
            candidate(High, Regenerable, InspectOnly),
        ];
        let selection = select(&candidates, &only(&[Low, High]));
        assert_eq!(selection.selected, [0]);
        assert!(!selection.includes_high);
    }

    #[test]
    fn not_regenerable_needs_the_opt_in() {
        let candidates = [
            candidate(Low, NotRegenerable, MoveToTrash),
            candidate(Low, Regenerable, MoveToTrash),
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
            candidate(High, Regenerable, PermanentDelete),
            candidate(Low, Regenerable, MoveToTrash),
        ] {
            assert!(matches(&c, &Filter::listing()));
        }
        // `matches` ignores cleanability: a listing shows what a cleanup would leave out.
        let logs = candidate(Low, NotRegenerable, MoveToTrash);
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
            Err(RiskError("protected".into()))
        );
    }
}
