//! Junk Inspector quick selection and filters as the screen shows them: the state of each
//! chip, the rows a click toggles, the rows the filter leaves visible. No UI types.
//!
//! Nothing here decides what may be selected. The session's filter is one
//! `shift_out_core::app::Filter`; a risk chip is that filter with its risk level put in, and
//! what it covers is `app::select` of it: the same candidates `shift-out clean` selects for
//! `--risk`, `--min-size`, `--rule` and `--include-not-regenerable`. The functions return
//! candidate indexes for `Session::toggle`, which keeps its own guard.

use shift_out_core::app::{self, Filter, RiskFilter};
use shift_out_core::model::RiskLevel;

use crate::session::{self, RISKS, Session};

/// The minimum sizes the size chips offer, in bytes (decimal units, like `format::human`).
/// 0 is "All".
pub const SIZE_STEPS: [u64; 7] = [
    0,
    10_000_000,
    100_000_000,
    500_000_000,
    1_000_000_000,
    5_000_000_000,
    10_000_000_000,
];

pub fn size_label(min_size: u64) -> String {
    match min_size {
        0 => "All".to_string(),
        bytes if bytes % 1_000_000_000 == 0 => format!("\u{2265} {} GB", bytes / 1_000_000_000),
        bytes => format!("\u{2265} {} MB", bytes / 1_000_000),
    }
}

/// The filter a click on the chip of `risk` selects with: the session's filter, narrowed to
/// that level.
pub fn chip_filter(session: &Session, risk: RiskLevel) -> Filter {
    Filter {
        risks: RiskFilter::Only(vec![risk]),
        ..session.filter().clone()
    }
}

/// The candidates the chip of `risk` covers.
fn covered(session: &Session, risk: RiskLevel) -> Vec<usize> {
    app::select(&session.candidates, &chip_filter(session, risk)).selected
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ChipState {
    None,
    Some,
    All,
}

/// One risk level's quick-select chip. Counts only the candidates of that risk that the
/// filter shows and that may be cleaned.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Chip {
    pub risk: RiskLevel,
    pub count: usize,
    pub bytes: u64,
    pub state: ChipState,
}

impl Chip {
    /// Nothing of this risk passes the filter, so a click would do nothing.
    pub fn disabled(&self) -> bool {
        self.count == 0
    }
}

/// A chip for every risk level that has at least one cleanable candidate, whatever the size
/// and rule filters, so the chips stay put when those change. Its numbers and state cover
/// only what the filter shows.
pub fn chips(session: &Session) -> Vec<Chip> {
    RISKS
        .into_iter()
        .filter_map(|risk| {
            let anywhere = Filter {
                min_size: 0,
                rules: Vec::new(),
                ..chip_filter(session, risk)
            };
            if app::select(&session.candidates, &anywhere)
                .selected
                .is_empty()
            {
                return None;
            }
            let covered = covered(session, risk);
            let checked = covered
                .iter()
                .filter(|&&index| session.is_checked(index))
                .count();
            Some(Chip {
                risk,
                count: covered.len(),
                bytes: covered
                    .iter()
                    .map(|&index| session::bytes_of(&session.candidates[index]))
                    .sum(),
                state: match checked {
                    0 => ChipState::None,
                    n if n == covered.len() => ChipState::All,
                    _ => ChipState::Some,
                },
            })
        })
        .collect()
}

/// Indexes to toggle when the chip of `risk` is clicked: the unchecked candidates it covers,
/// or all of them when every one is already checked. Rows the filter hides are never included.
pub fn chip_toggles(session: &Session, risk: RiskLevel) -> Vec<usize> {
    let covered = covered(session, risk);
    let all_checked = covered.iter().all(|&index| session.is_checked(index));
    covered
        .into_iter()
        .filter(|&index| all_checked || !session.is_checked(index))
        .collect()
}

/// Indexes to toggle for "Clear": everything that is checked, hidden rows included.
pub fn clear_toggles(session: &Session) -> Vec<usize> {
    (0..session.candidates.len())
        .filter(|&index| session.is_checked(index))
        .collect()
}

/// Indexes of the rows the filter shows, in list order. Selection plays no part.
pub fn visible(session: &Session) -> Vec<usize> {
    (0..session.candidates.len())
        .filter(|&index| app::matches(&session.candidates[index], session.filter()))
        .collect()
}

/// How many checked candidates the filter hides. They stay selected and are still reviewed.
pub fn hidden_selected(session: &Session) -> usize {
    (0..session.candidates.len())
        .filter(|&index| {
            session.is_checked(index) && !app::matches(&session.candidates[index], session.filter())
        })
        .count()
}

/// One rule's chip in the rule filter.
#[derive(Debug, Clone, PartialEq)]
pub struct RuleChip {
    pub id: String,
    /// Candidates of this rule at the current size step.
    pub count: usize,
    /// In the rule filter.
    pub active: bool,
}

/// A chip for every rule that has a candidate in this scan, in list order (the rule of the
/// largest candidate first), whatever the size step.
pub fn rule_chips(session: &Session) -> Vec<RuleChip> {
    let mut chips: Vec<RuleChip> = Vec::new();
    for candidate in &session.candidates {
        if chips.iter().any(|chip| chip.id == candidate.rule_id) {
            continue;
        }
        let of_rule = Filter {
            rules: vec![candidate.rule_id.clone()],
            ..session.filter().clone()
        };
        chips.push(RuleChip {
            id: candidate.rule_id.clone(),
            count: session
                .candidates
                .iter()
                .filter(|other| app::matches(other, &of_rule))
                .count(),
            active: session.filter().rules.contains(&candidate.rule_id),
        });
    }
    chips
}

/// One part of the session's filter that narrows the list or widens what may be checked.
/// The row of active filter conditions shows one removable tag for each.
#[derive(Debug, Clone, PartialEq)]
pub enum Condition {
    /// A size step other than "All".
    MinSize(u64),
    /// A rule id in the rule filter.
    Rule(String),
    /// The opt-in for items that cannot be regenerated.
    NotRegenerable,
}

impl Condition {
    /// The text of its tag.
    pub fn label(&self) -> String {
        match self {
            Condition::MinSize(bytes) => size_label(*bytes),
            Condition::Rule(id) => id.clone(),
            Condition::NotRegenerable => "Not regenerable".to_string(),
        }
    }
}

/// The conditions `filter` carries: the size step, then each rule in the order it was
/// added, then the opt-in. Empty for the filter of a new session.
pub fn conditions(filter: &Filter) -> Vec<Condition> {
    let mut conditions = Vec::new();
    if filter.min_size > 0 {
        conditions.push(Condition::MinSize(filter.min_size));
    }
    conditions.extend(filter.rules.iter().cloned().map(Condition::Rule));
    if filter.include_not_regenerable {
        conditions.push(Condition::NotRegenerable);
    }
    conditions
}

/// The label of the button that opens the Filters dialog: it counts the active conditions.
pub fn filters_label(active: usize) -> String {
    match active {
        0 => "Filters".to_string(),
        count => format!("Filters \u{b7} {count}"),
    }
}

/// A click on a condition's tag: the condition is taken out of the session's filter and the
/// rest of the filter stays. The session's own setters do it, so that turning the opt-in
/// off unchecks what only it made checkable.
pub fn remove(session: &mut Session, condition: &Condition) {
    match condition {
        Condition::MinSize(_) => session.set_min_size(0),
        Condition::Rule(id) => {
            if session.filter().rules.contains(id) {
                session.toggle_rule(id);
            }
        }
        Condition::NotRegenerable => session.set_include_not_regenerable(false),
    }
}

/// "Reset": every condition is taken out.
pub fn reset(session: &mut Session) {
    for condition in conditions(session.filter()) {
        remove(session, &condition);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicBool;

    use shift_out_core::app::{DataPaths, Exclusion, Rules, ScanSource};
    use shift_out_core::model::{
        CleanupStrategy, JunkCandidate, JunkCategory, ManagedAction, Regenerability,
    };
    use shift_out_core::scanner::ScanOptions;

    use CleanupStrategy::{InspectOnly, ManagedOperation, Remove};
    use Regenerability::{NotRegenerable, Regenerable};
    use RiskLevel::{High, Low, Medium, Protected};

    const MB100: u64 = 100_000_000;
    const GB: u64 = 1_000_000_000;

    /// Largest first, which is the order the session keeps. Cleanable without the opt-in:
    /// 0, 1, 3 (Low), 2, 5 (Medium), 9 (High); with it also 6 (Low) and 11 (High). Never: 4, 7,
    /// 8, 10. Checked by default: 0, 1, 3.
    const CANDIDATES: &[(RiskLevel, CleanupStrategy, Regenerability, &str, u64)] = &[
        (Low, Remove, Regenerable, "cache", GB + 1),
        (Low, Remove, Regenerable, "cache", GB),
        (Medium, Remove, Regenerable, "build", GB - 1),
        (Low, Remove, Regenerable, "build", MB100),
        (Medium, InspectOnly, Regenerable, "build", MB100),
        (Medium, Remove, Regenerable, "cache", MB100 - 1),
        (Low, Remove, NotRegenerable, "logs", 50_000_000),
        (
            Medium,
            ManagedOperation(ManagedAction::NpmCacheClean),
            Regenerable,
            "tool",
            5000,
        ),
        (Low, InspectOnly, Regenerable, "tool", 4000),
        (High, Remove, Regenerable, "cache", 3000),
        (Protected, Remove, Regenerable, "system", 2000),
        (High, Remove, NotRegenerable, "logs", 1000),
    ];
    const NEVER: [usize; 4] = [4, 7, 8, 10];
    const NOT_REGENERABLE: [usize; 2] = [6, 11];

    /// A real session over the scan of an empty tempdir, with the app's data in the same
    /// tempdir; the candidates are never reviewed or cleaned.
    fn session() -> Session {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().join("home");
        std::fs::create_dir(&root).unwrap();
        let paths = DataPaths {
            history_db: dir.path().join("history.db"),
            rules_file: dir.path().join("rules.local.toml"),
            scan_cache_dir: dir.path().join("scan-cache"),
        };
        let scan = app::scan(
            &paths,
            &root,
            ScanSource::Fresh,
            &ScanOptions::default(),
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
        let candidates = CANDIDATES
            .iter()
            .enumerate()
            .map(
                |(ix, &(risk, cleanup_strategy, regenerability, rule, bytes))| JunkCandidate {
                    node_id: scan.tree.root_id,
                    path: PathBuf::from(format!("/nowhere/{ix}")),
                    rule_id: rule.to_string(),
                    rule_name: format!("Test rule {rule}"),
                    category: JunkCategory::Other,
                    risk,
                    reasons: Vec::new(),
                    side_effect: String::new(),
                    regenerability,
                    estimated_reclaimable_bytes: Some(bytes),
                    size_on_disk_bytes: bytes,
                    cleanup_strategy,
                },
            )
            .collect();
        let rules = Rules::load(&paths.rules_file);
        Session::with_candidates(root.clone(), root, paths, scan, candidates, rules)
    }

    fn apply(session: &mut Session, ids: Vec<usize>) {
        for ix in ids {
            session.toggle(ix);
        }
    }

    fn click(session: &mut Session, risk: RiskLevel) {
        let ids = chip_toggles(session, risk);
        apply(session, ids);
    }

    fn clear(session: &mut Session) {
        let ids = clear_toggles(session);
        apply(session, ids);
    }

    fn checked(session: &Session) -> Vec<usize> {
        (0..session.candidates.len())
            .filter(|&ix| session.is_checked(ix))
            .collect()
    }

    fn chip(session: &Session, risk: RiskLevel) -> Chip {
        *chips(session)
            .iter()
            .find(|chip| chip.risk == risk)
            .unwrap()
    }

    fn risks_with_a_chip(session: &Session) -> Vec<RiskLevel> {
        chips(session).iter().map(|chip| chip.risk).collect()
    }

    /// Size step, rule chips and switch, set the way the view sets them.
    fn set_filter(session: &mut Session, min_size: u64, rules: &[&str], include: bool) {
        session.set_min_size(min_size);
        session.clear_rule_filter();
        for rule in rules {
            session.toggle_rule(rule);
        }
        session.set_include_not_regenerable(include);
    }

    #[test]
    fn default_checked_set_is_the_core_default_selection() {
        let session = session();
        assert_eq!(
            checked(&session),
            app::select(&session.candidates, &Filter::default_for_clean()).selected
        );
        assert_eq!(checked(&session), [0, 1, 3]);
    }

    #[test]
    fn chips_exist_only_for_risks_with_cleanable_candidates() {
        let mut session = session();
        let chips = chips(&session);

        // High has a cleanable candidate (9), so it has a chip. Protected never has one.
        assert_eq!(risks_with_a_chip(&session), [Low, Medium, High]);
        // Count and size leave out the candidates that may not be cleaned.
        assert_eq!((chips[0].count, chips[0].bytes), (3, 2 * GB + 1 + MB100));
        assert_eq!((chips[1].count, chips[1].bytes), (2, GB - 1 + MB100 - 1));
        assert_eq!((chips[2].count, chips[2].bytes), (1, 3000));

        // A level whose only cleanable candidate goes away loses its chip.
        session.candidates.remove(9);
        assert_eq!(risks_with_a_chip(&session), [Low, Medium]);
        // With the opt-in the not-regenerable High candidate brings it back.
        session.set_include_not_regenerable(true);
        assert_eq!(risks_with_a_chip(&session), [Low, Medium, High]);
    }

    #[test]
    fn chip_selects_all_of_its_risk_then_deselects_all() {
        let mut session = session();
        assert_eq!(checked(&session), [0, 1, 3]);

        click(&mut session, Medium);
        assert_eq!(checked(&session), [0, 1, 2, 3, 5]);

        click(&mut session, Medium);
        assert_eq!(checked(&session), [0, 1, 3]);

        // Low starts fully selected, so the first click deselects it.
        click(&mut session, Low);
        assert_eq!(checked(&session), Vec::<usize>::new());
    }

    #[test]
    fn high_chip_selects_the_high_candidates_that_are_removable() {
        let mut session = session();
        assert_eq!(chip(&session, High).state, ChipState::None);

        click(&mut session, High);
        assert_eq!(checked(&session), [0, 1, 3, 9]);
        assert_eq!(chip(&session, High).state, ChipState::All);
        assert_eq!(session.cleanability(9), Ok(()));

        click(&mut session, High);
        assert_eq!(checked(&session), [0, 1, 3]);
    }

    #[test]
    fn chip_on_a_partial_selection_selects_the_rest() {
        let mut session = session();
        session.toggle(1);
        assert_eq!(checked(&session), [0, 3]);

        assert_eq!(chip_toggles(&session, Low), [1]);
        click(&mut session, Low);
        assert_eq!(checked(&session), [0, 1, 3]);
    }

    #[test]
    fn nothing_selects_what_may_never_be_cleaned_with_everything_on() {
        let mut session = session();
        for &ix in &NEVER {
            for include in [false, true] {
                session.set_include_not_regenerable(include);
                assert!(
                    matches!(
                        session.cleanability(ix),
                        Err(Exclusion::Protected | Exclusion::NotRemovable)
                    ),
                    "{ix}"
                );
            }
        }

        for include in [false, true] {
            for step in SIZE_STEPS {
                set_filter(&mut session, step, &[], include);
                for risk in RISKS {
                    let ids = chip_toggles(&session, risk);
                    assert!(ids.iter().all(|ix| !NEVER.contains(ix)));
                    apply(&mut session, ids);
                    assert!(checked(&session).iter().all(|ix| !NEVER.contains(ix)));
                }
                // Protected has no chip and nothing to toggle.
                assert!(chip_toggles(&session, Protected).is_empty());
                assert!(!risks_with_a_chip(&session).contains(&Protected));
            }
        }
        // By hand neither.
        for &ix in &NEVER {
            session.toggle(ix);
            assert!(!session.is_checked(ix));
        }
    }

    #[test]
    fn not_regenerable_is_out_of_reach_until_the_switch_is_on() {
        let mut session = session();

        // Off: no chip covers them at any size, and a click on the row does nothing.
        for step in SIZE_STEPS {
            session.set_min_size(step);
            for risk in RISKS {
                let ids = chip_toggles(&session, risk);
                assert!(ids.iter().all(|ix| !NOT_REGENERABLE.contains(ix)));
            }
        }
        session.set_min_size(0);
        for &ix in &NOT_REGENERABLE {
            assert_eq!(session.cleanability(ix), Err(Exclusion::NotRegenerable));
            session.toggle(ix);
            assert!(!session.is_checked(ix));
        }
        assert_eq!(chip(&session, Low).count, 3);
        assert_eq!(chip(&session, High).count, 1);

        // On: the chips count and select them, and the rows can be checked by hand.
        session.set_include_not_regenerable(true);
        assert_eq!(checked(&session), [0, 1, 3], "the switch selects nothing");
        assert_eq!(chip(&session, Low).count, 4);
        assert_eq!(chip(&session, Low).state, ChipState::Some);
        assert_eq!(chip(&session, High).count, 2);
        click(&mut session, Low);
        assert_eq!(checked(&session), [0, 1, 3, 6]);
        session.toggle(11);
        assert_eq!(checked(&session), [0, 1, 3, 6, 11]);
        assert_eq!(session.selection_total().0, 5);

        // Off again: exactly those are unchecked.
        session.set_include_not_regenerable(false);
        assert_eq!(checked(&session), [0, 1, 3]);
        assert_eq!(session.selection_total().0, 3);
        assert_eq!(chip(&session, Low).state, ChipState::All);
    }

    #[test]
    fn chip_state_is_none_some_or_all() {
        let mut session = session();
        assert_eq!(chip(&session, Low).state, ChipState::All);
        assert_eq!(chip(&session, Medium).state, ChipState::None);

        session.toggle(2);
        assert_eq!(chip(&session, Medium).state, ChipState::Some);
        session.toggle(5);
        assert_eq!(chip(&session, Medium).state, ChipState::All);

        session.toggle(0);
        assert_eq!(chip(&session, Low).state, ChipState::Some);
        click(&mut session, Low);
        assert_eq!(chip(&session, Low).state, ChipState::All);
        click(&mut session, Low);
        assert_eq!(chip(&session, Low).state, ChipState::None);
    }

    #[test]
    fn chip_under_a_size_step_describes_only_what_the_step_shows() {
        let mut session = session();
        let chip_at = |session: &mut Session, risk, step| {
            session.set_min_size(step);
            chip(session, risk)
        };

        // Low: 0 and 1 are at least 1 GB (1 is exactly 1 GB), 3 is exactly 100 MB.
        let low = chip_at(&mut session, Low, GB);
        assert_eq!((low.count, low.bytes), (2, 2 * GB + 1));
        assert_eq!(low.state, ChipState::All);
        let low = chip_at(&mut session, Low, MB100);
        assert_eq!((low.count, low.bytes), (3, 2 * GB + 1 + MB100));
        // Medium: 2 is one byte under 1 GB, 5 is one byte under 100 MB. Index 4 is exactly
        // 100 MB but not cleanable.
        let medium = chip_at(&mut session, Medium, MB100);
        assert_eq!((medium.count, medium.bytes), (1, GB - 1));
        assert_eq!(medium.state, ChipState::None);

        // The state follows the shown rows only: 3 is unchecked but hidden at 1 GB.
        session.toggle(3);
        assert_eq!(chip_at(&mut session, Low, GB).state, ChipState::All);
        assert_eq!(chip_at(&mut session, Low, MB100).state, ChipState::Some);
        session.toggle(0);
        assert_eq!(chip_at(&mut session, Low, GB).state, ChipState::Some);
        session.toggle(1);
        assert_eq!(chip_at(&mut session, Low, GB).state, ChipState::None);
    }

    #[test]
    fn chip_under_a_size_step_selects_and_deselects_only_what_the_step_shows() {
        let mut session = session();
        clear(&mut session);

        session.set_min_size(GB);
        click(&mut session, Low);
        assert_eq!(checked(&session), [0, 1]);
        session.set_min_size(0);
        assert_eq!(chip(&session, Low).state, ChipState::Some);

        // 3 is exactly 100 MB and is included; 5 is one byte less and is not.
        session.set_min_size(MB100);
        click(&mut session, Medium);
        click(&mut session, Low);
        assert_eq!(checked(&session), [0, 1, 2, 3]);

        // Everything shown at 1 GB is checked, so the click deselects it; hidden 2 and 3
        // stay selected.
        session.set_min_size(GB);
        click(&mut session, Low);
        assert_eq!(checked(&session), [2, 3]);
        assert_eq!(hidden_selected(&session), 2);
        assert_eq!(chip(&session, Low).state, ChipState::None);
        click(&mut session, Low);
        assert_eq!(checked(&session), [0, 1, 2, 3]);
    }

    #[test]
    fn chip_with_nothing_under_the_filter_is_disabled_and_toggles_nothing() {
        let mut session = session();
        session.toggle(2);
        let before = checked(&session);

        // Medium and High still have their chips, in the same place, with nothing to act on.
        session.set_min_size(GB);
        let chips = chips(&session);
        assert_eq!(risks_with_a_chip(&session), [Low, Medium, High]);
        assert!(!chips[0].disabled());
        assert!(chips[1].disabled() && chips[2].disabled());
        assert_eq!((chips[1].count, chips[1].bytes), (0, 0));
        // The hidden checked row does not show in the state.
        assert_eq!(chips[1].state, ChipState::None);

        assert!(chip_toggles(&session, Medium).is_empty());
        click(&mut session, Medium);
        assert_eq!(checked(&session), before);

        session.set_min_size(MB100);
        assert!(!chip(&session, Medium).disabled());
        // The same under a rule filter: no cleanable High candidate is in `build`.
        set_filter(&mut session, 0, &["build"], false);
        assert_eq!(risks_with_a_chip(&session), [Low, Medium, High]);
        assert!(chip(&session, High).disabled());
        assert!(chip_toggles(&session, High).is_empty());
    }

    #[test]
    fn size_steps_include_exactly_the_boundary() {
        let mut session = session();

        assert_eq!(visible(&session), (0..12).collect::<Vec<_>>());
        // Index 1 is exactly 1 GB, index 2 is one byte less.
        session.set_min_size(GB);
        assert_eq!(visible(&session), [0, 1]);
        // Indexes 3 and 4 are exactly 100 MB, index 5 is one byte less.
        session.set_min_size(MB100);
        assert_eq!(visible(&session), [0, 1, 2, 3, 4]);
        session.set_min_size(10 * GB);
        assert!(visible(&session).is_empty());
        // Rows that may not be cleaned are still listed.
        session.set_min_size(10_000_000);
        assert_eq!(visible(&session), [0, 1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn size_steps_are_the_presets_in_ascending_order() {
        let labels: Vec<String> = SIZE_STEPS.into_iter().map(size_label).collect();
        assert_eq!(
            labels,
            [
                "All",
                "\u{2265} 10 MB",
                "\u{2265} 100 MB",
                "\u{2265} 500 MB",
                "\u{2265} 1 GB",
                "\u{2265} 5 GB",
                "\u{2265} 10 GB"
            ]
        );
        assert!(SIZE_STEPS.windows(2).all(|pair| pair[0] < pair[1]));
        // Each step is the byte count the CLI reads from the same text.
        for (step, text) in SIZE_STEPS
            .into_iter()
            .zip(["0", "10MB", "100MB", "500MB", "1GB", "5GB", "10GB"])
        {
            assert_eq!(app::parse_size(text), Ok(step));
        }
    }

    #[test]
    fn filter_does_not_change_the_selection_and_counts_what_it_hides() {
        let mut session = session();
        click(&mut session, Medium);
        let before = session.selection_total();
        assert_eq!(checked(&session), [0, 1, 2, 3, 5]);

        assert_eq!(hidden_selected(&session), 0);
        session.set_min_size(MB100);
        assert_eq!(hidden_selected(&session), 1);
        session.set_min_size(GB);
        assert_eq!(hidden_selected(&session), 3);
        // Hidden rows that are not checked do not count.
        session.set_min_size(MB100);
        session.toggle_rule("cache");
        // Shown: 0, 1 (cache, at least 100 MB). Hidden and checked: 2, 3, 5.
        assert_eq!(visible(&session), [0, 1]);
        assert_eq!(hidden_selected(&session), 3);
        // The summary and Review read the session, which no filter touches.
        assert_eq!(checked(&session), [0, 1, 2, 3, 5]);
        assert_eq!(session.selection_total(), before);
        assert_eq!(before.0, 5);
    }

    #[test]
    fn clear_empties_the_selection() {
        let mut session = session();
        click(&mut session, Medium);
        assert_eq!(session.selection_total().0, 5);

        // Clear takes no filter: the rows a filter hides go with the rest.
        set_filter(&mut session, GB, &["cache"], false);
        assert_eq!(clear_toggles(&session), [0, 1, 2, 3, 5]);
        clear(&mut session);
        assert_eq!(session.selection_total(), (0, 0));
        assert!(clear_toggles(&session).is_empty());
        assert_eq!(hidden_selected(&session), 0);
    }

    #[test]
    fn rule_chips_list_the_rules_of_this_scan_with_their_counts() {
        let mut session = session();
        let listed = |session: &Session| -> Vec<(String, usize, bool)> {
            rule_chips(session)
                .into_iter()
                .map(|chip| (chip.id, chip.count, chip.active))
                .collect()
        };
        let row = |id: &str, count, active| (id.to_string(), count, active);

        // In list order (the rule of the largest candidate first), every candidate counted,
        // cleanable or not.
        assert_eq!(
            listed(&session),
            [
                row("cache", 4, false),
                row("build", 3, false),
                row("logs", 2, false),
                row("tool", 2, false),
                row("system", 1, false),
            ]
        );

        // The chips stay put under a size step and show how many rows each would list.
        session.set_min_size(MB100);
        session.toggle_rule("build");
        assert_eq!(
            listed(&session),
            [
                row("cache", 2, false),
                row("build", 3, true),
                row("logs", 0, false),
                row("tool", 0, false),
                row("system", 0, false),
            ]
        );
        assert_eq!(visible(&session), [2, 3, 4]);

        session.toggle_rule("logs");
        session.toggle_rule("build");
        assert_eq!(session.filter().rules, ["logs"]);
        session.clear_rule_filter();
        assert!(rule_chips(&session).iter().all(|chip| !chip.active));
    }

    #[test]
    fn chips_act_only_on_rows_passing_the_size_and_the_rule_filter() {
        let mut session = session();
        clear(&mut session);

        // `cache` rows: 0, 1 (Low), 5 (Medium), 9 (High). At 100 MB only 0 and 1 are left.
        set_filter(&mut session, MB100, &["cache"], false);
        assert_eq!(visible(&session), [0, 1]);
        assert_eq!(chip(&session, Low).count, 2);
        assert!(chip(&session, Medium).disabled());
        for risk in RISKS {
            click(&mut session, risk);
        }
        assert_eq!(checked(&session), [0, 1]);

        // Two rules: their rows together, still within the size step.
        set_filter(&mut session, MB100, &["cache", "build"], false);
        assert_eq!(visible(&session), [0, 1, 2, 3, 4]);
        click(&mut session, Medium);
        assert_eq!(checked(&session), [0, 1, 2]);
        click(&mut session, Low);
        assert_eq!(checked(&session), [0, 1, 2, 3]);

        // Deselecting through a narrower filter leaves the rows it hides.
        set_filter(&mut session, 0, &["build"], false);
        click(&mut session, Low);
        assert_eq!(checked(&session), [0, 1, 2]);
        assert_eq!(hidden_selected(&session), 2);
    }

    #[test]
    fn a_chip_selects_exactly_what_the_core_selects_for_the_same_filter() {
        let no_rules: &[&str] = &[];
        let rule_sets: [&[&str]; 5] = [
            no_rules,
            &["cache"],
            &["build", "logs"],
            &["logs", "tool", "system"],
            &["cache", "build", "logs", "tool", "system"],
        ];
        let mut combinations = 0;
        for include in [false, true] {
            for min_size in SIZE_STEPS.into_iter().chain([1, 3000, GB - 1]) {
                for rules in rule_sets {
                    for risk in RISKS {
                        // The UI: set the filter controls, then click the chip.
                        let mut session = session();
                        clear(&mut session);
                        set_filter(&mut session, min_size, rules, include);
                        click(&mut session, risk);

                        // The CLI: the same filter, written out independently.
                        let filter = Filter {
                            risks: RiskFilter::Only(vec![risk]),
                            min_size,
                            rules: rules.iter().map(|rule| rule.to_string()).collect(),
                            include_not_regenerable: include,
                        };
                        let selection = app::select(&session.candidates, &filter);
                        assert_eq!(checked(&session), selection.selected, "{filter:?}");
                        assert_eq!(chip_filter(&session, risk), filter);
                        combinations += 1;
                    }
                }
            }
        }
        assert_eq!(combinations, 2 * 10 * 5 * 4);

        // Several chips: the union of the levels, like `--risk low,medium,high`.
        let mut session = session();
        clear(&mut session);
        set_filter(&mut session, 3000, &["cache", "logs"], true);
        for risk in [Low, Medium, High] {
            click(&mut session, risk);
        }
        let filter = Filter {
            risks: RiskFilter::Only(vec![Low, Medium, High]),
            min_size: 3000,
            rules: vec!["cache".into(), "logs".into()],
            include_not_regenerable: true,
        };
        let selection = app::select(&session.candidates, &filter);
        assert_eq!(checked(&session), selection.selected);
        assert_eq!(checked(&session), [0, 1, 5, 6, 9]);
        assert!(selection.includes_high);
    }

    #[test]
    fn rows_shown_are_the_rows_the_core_lists_for_the_filter() {
        let mut session = session();
        set_filter(&mut session, 3000, &["cache", "tool"], false);
        let filter = Filter {
            risks: RiskFilter::Any,
            min_size: 3000,
            rules: vec!["cache".into(), "tool".into()],
            include_not_regenerable: false,
        };
        assert_eq!(*session.filter(), filter);
        let listed: Vec<usize> = (0..session.candidates.len())
            .filter(|&ix| app::matches(&session.candidates[ix], &filter))
            .collect();
        assert_eq!(visible(&session), listed);
        assert_eq!(visible(&session), [0, 1, 5, 7, 8, 9]);
    }

    fn filter(min_size: u64, rules: &[&str], include: bool) -> Filter {
        Filter {
            risks: RiskFilter::Any,
            min_size,
            rules: rules.iter().map(|rule| rule.to_string()).collect(),
            include_not_regenerable: include,
        }
    }

    fn rule(id: &str) -> Condition {
        Condition::Rule(id.to_string())
    }

    #[test]
    fn conditions_list_what_the_filter_carries() {
        // The filter of a new session carries nothing.
        assert_eq!(conditions(session().filter()), []);
        assert_eq!(conditions(&filter(0, &[], false)), []);

        assert_eq!(
            conditions(&filter(GB, &[], false)),
            [Condition::MinSize(GB)]
        );
        // One condition per rule, in the order the rules were added.
        assert_eq!(
            conditions(&filter(0, &["logs", "cache"], false)),
            [rule("logs"), rule("cache")]
        );
        assert_eq!(
            conditions(&filter(0, &[], true)),
            [Condition::NotRegenerable]
        );
        assert_eq!(
            conditions(&filter(MB100, &["cache", "build"], true)),
            [
                Condition::MinSize(MB100),
                rule("cache"),
                rule("build"),
                Condition::NotRegenerable,
            ]
        );
    }

    #[test]
    fn condition_tags_and_the_filters_button_are_labelled() {
        assert_eq!(Condition::MinSize(GB).label(), "\u{2265} 1 GB");
        assert_eq!(Condition::MinSize(MB100).label(), "\u{2265} 100 MB");
        assert_eq!(rule("npm-cache").label(), "npm-cache");
        assert_eq!(Condition::NotRegenerable.label(), "Not regenerable");

        assert_eq!(filters_label(0), "Filters");
        assert_eq!(filters_label(1), "Filters \u{b7} 1");
        assert_eq!(filters_label(2), "Filters \u{b7} 2");
        // The button counts the conditions: each rule is one.
        let all = filter(MB100, &["cache", "build"], true);
        assert_eq!(filters_label(conditions(&all).len()), "Filters \u{b7} 4");
        assert_eq!(
            filters_label(conditions(&filter(0, &[], false)).len()),
            "Filters"
        );
    }

    #[test]
    fn removing_a_condition_leaves_the_rest_of_the_filter() {
        // The filter a session has after `condition` is removed from (min_size, rules, include).
        let after = |min_size: u64, rules: &[&str], include: bool, condition: Condition| {
            let mut session = session();
            set_filter(&mut session, min_size, rules, include);
            assert_eq!(*session.filter(), filter(min_size, rules, include));
            remove(&mut session, &condition);
            session.filter().clone()
        };
        let all = |condition| after(MB100, &["cache", "build"], true, condition);
        assert_eq!(
            all(Condition::MinSize(MB100)),
            filter(0, &["cache", "build"], true)
        );
        assert_eq!(all(rule("cache")), filter(MB100, &["build"], true));
        assert_eq!(all(rule("build")), filter(MB100, &["cache"], true));
        assert_eq!(
            all(Condition::NotRegenerable),
            filter(MB100, &["cache", "build"], false)
        );
        // A rule that is not in the filter: nothing changes, and it is not added.
        assert_eq!(all(rule("logs")), filter(MB100, &["cache", "build"], true));
        // Each kind alone leaves the filter of a new session.
        let none = filter(0, &[], false);
        assert_eq!(after(GB, &[], false, Condition::MinSize(GB)), none);
        assert_eq!(after(0, &["logs"], false, rule("logs")), none);
        assert_eq!(after(0, &[], true, Condition::NotRegenerable), none);
        assert_eq!(*session().filter(), none);
    }

    #[test]
    fn removing_the_opt_in_unchecks_what_it_allowed_and_reset_removes_every_condition() {
        let mut session = session();
        set_filter(&mut session, 0, &["cache", "logs"], true);
        // A rule that is not in the filter is not added by removing it.
        remove(&mut session, &rule("build"));
        assert_eq!(session.filter().rules, ["cache", "logs"]);

        // Taking the opt-in out unchecks what only it made checkable; the rest stays checked.
        click(&mut session, Low);
        assert_eq!(checked(&session), [0, 1, 3, 6]);
        remove(&mut session, &Condition::NotRegenerable);
        assert_eq!(checked(&session), [0, 1, 3]);

        set_filter(&mut session, GB, &["cache", "build"], true);
        reset(&mut session);
        assert_eq!(*session.filter(), filter(0, &[], false));
        assert_eq!(conditions(session.filter()), []);
        // Reset is not Clear: what is checked and may still be checked stays checked.
        assert_eq!(checked(&session), [0, 1, 3]);
    }
}
