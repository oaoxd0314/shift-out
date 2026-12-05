//! Junk Inspector quick selection and size filter: which checkboxes a chip flips, the state a
//! chip shows, and which rows a size filter leaves visible. No UI types.
//!
//! Nothing here selects anything itself. The functions return candidate indexes for
//! `Session::toggle`, which keeps its own guard on what is selectable.

use shift_out_core::model::RiskLevel;

use crate::session::{self, RISKS, Session};

/// What the chips and the filter need to know about one candidate, in list order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Item {
    pub risk: RiskLevel,
    pub bytes: u64,
    pub selectable: bool,
    pub checked: bool,
}

pub fn items(session: &Session) -> Vec<Item> {
    session
        .candidates
        .iter()
        .enumerate()
        .map(|(ix, candidate)| {
            let selectable = session::blocked(candidate).is_none();
            Item {
                risk: candidate.risk,
                bytes: session::bytes_of(candidate),
                selectable,
                checked: selectable && session.is_checked(ix),
            }
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ChipState {
    None,
    Some,
    All,
}

/// One risk level's quick-select chip. Counts only the selectable candidates of that risk.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Chip {
    pub risk: RiskLevel,
    pub count: usize,
    pub bytes: u64,
    pub state: ChipState,
}

fn selectable_of(items: &[Item], risk: RiskLevel) -> impl Iterator<Item = (usize, &Item)> {
    items
        .iter()
        .enumerate()
        .filter(move |(_, item)| item.selectable && item.risk == risk)
}

/// A chip for every risk level that has at least one selectable candidate.
pub fn chips(items: &[Item]) -> Vec<Chip> {
    RISKS
        .into_iter()
        .filter_map(|risk| {
            let count = selectable_of(items, risk).count();
            let checked = selectable_of(items, risk)
                .filter(|(_, item)| item.checked)
                .count();
            (count > 0).then(|| Chip {
                risk,
                count,
                bytes: selectable_of(items, risk).map(|(_, item)| item.bytes).sum(),
                state: match checked {
                    0 => ChipState::None,
                    n if n == count => ChipState::All,
                    _ => ChipState::Some,
                },
            })
        })
        .collect()
}

/// Indexes to toggle when the chip of `risk` is clicked: the unchecked selectable candidates
/// of that risk, or all of them when every one is already checked.
pub fn chip_toggles(items: &[Item], risk: RiskLevel) -> Vec<usize> {
    let all_checked = selectable_of(items, risk).all(|(_, item)| item.checked);
    selectable_of(items, risk)
        .filter(|(_, item)| all_checked || !item.checked)
        .map(|(ix, _)| ix)
        .collect()
}

/// Indexes to toggle for "Clear": everything that is checked.
pub fn clear_toggles(items: &[Item]) -> Vec<usize> {
    (0..items.len()).filter(|&ix| items[ix].checked).collect()
}

/// Decimal units, like `format::human`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum SizeFilter {
    #[default]
    All,
    AtLeast1Gb,
    AtLeast100Mb,
}

pub const SIZE_FILTERS: [SizeFilter; 3] = [
    SizeFilter::All,
    SizeFilter::AtLeast1Gb,
    SizeFilter::AtLeast100Mb,
];

impl SizeFilter {
    pub fn label(self) -> &'static str {
        match self {
            SizeFilter::All => "All",
            SizeFilter::AtLeast1Gb => "\u{2265} 1 GB",
            SizeFilter::AtLeast100Mb => "\u{2265} 100 MB",
        }
    }

    fn min_bytes(self) -> u64 {
        match self {
            SizeFilter::All => 0,
            SizeFilter::AtLeast1Gb => 1_000_000_000,
            SizeFilter::AtLeast100Mb => 100_000_000,
        }
    }
}

/// Indexes of the rows the filter shows, in list order. Selection plays no part.
pub fn visible(items: &[Item], filter: SizeFilter) -> Vec<usize> {
    (0..items.len())
        .filter(|&ix| items[ix].bytes >= filter.min_bytes())
        .collect()
}

/// How many checked candidates the filter hides. They stay selected and are still reviewed.
pub fn hidden_selected(items: &[Item], filter: SizeFilter) -> usize {
    items
        .iter()
        .filter(|item| item.checked && item.bytes < filter.min_bytes())
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicBool;

    use shift_out_core::model::{
        CleanupStrategy, JunkCandidate, JunkCategory, ManagedAction, Regenerability,
    };
    use shift_out_core::scanner::{self, ScanOptions};

    use CleanupStrategy::{InspectOnly, ManagedOperation, MoveToTrash, PermanentDelete};
    use RiskLevel::{High, Low, Medium, Protected};

    const MB100: u64 = 100_000_000;
    const GB: u64 = 1_000_000_000;

    /// Largest first, which is the order the session keeps. Selectable: 0, 1, 3 (Low) and
    /// 2, 5 (Medium). Checked by default: the Low ones.
    const CANDIDATES: &[(RiskLevel, CleanupStrategy, u64)] = &[
        (Low, MoveToTrash, GB + 1),
        (Low, MoveToTrash, GB),
        (Medium, MoveToTrash, GB - 1),
        (Low, MoveToTrash, MB100),
        (Medium, InspectOnly, MB100),
        (Medium, MoveToTrash, MB100 - 1),
        (Medium, ManagedOperation(ManagedAction::NpmCacheClean), 5000),
        (Low, PermanentDelete, 4000),
        (High, MoveToTrash, 3000),
        (Protected, MoveToTrash, 2000),
    ];

    /// A real session over an empty scan; the candidates are never reviewed or cleaned.
    fn session() -> Session {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().to_path_buf();
        let result = scanner::scan(
            &root,
            &ScanOptions::default(),
            &AtomicBool::new(false),
            &mut |_| {},
        );
        let candidates = CANDIDATES
            .iter()
            .enumerate()
            .map(|(ix, &(risk, cleanup_strategy, bytes))| JunkCandidate {
                node_id: result.tree.root_id,
                path: PathBuf::from(format!("/nowhere/{ix}")),
                rule_id: format!("test-{ix}"),
                rule_name: format!("Test rule {ix}"),
                category: JunkCategory::Other,
                risk,
                reasons: Vec::new(),
                side_effect: String::new(),
                regenerability: Regenerability::Regenerable,
                estimated_reclaimable_bytes: Some(bytes),
                cleanup_strategy,
            })
            .collect();
        Session::with_candidates(
            root.clone(),
            root,
            dir.path().join("db"),
            result,
            candidates,
            crate::rules::Rules::load(dir.path().join("rules.local.toml")),
        )
    }

    fn apply(session: &mut Session, ids: Vec<usize>) {
        for ix in ids {
            session.toggle(ix);
        }
    }

    fn click(session: &mut Session, risk: RiskLevel) {
        let ids = chip_toggles(&items(session), risk);
        apply(session, ids);
    }

    fn checked(session: &Session) -> Vec<usize> {
        (0..session.candidates.len())
            .filter(|&ix| session.is_checked(ix))
            .collect()
    }

    fn chip(session: &Session, risk: RiskLevel) -> Chip {
        *chips(&items(session))
            .iter()
            .find(|chip| chip.risk == risk)
            .unwrap()
    }

    #[test]
    fn chips_exist_only_for_risks_with_selectable_candidates() {
        let session = session();
        let chips = chips(&items(&session));

        assert_eq!(
            chips.iter().map(|chip| chip.risk).collect::<Vec<_>>(),
            [Low, Medium]
        );
        // Count and size leave out the candidates that are not selectable.
        assert_eq!((chips[0].count, chips[0].bytes), (3, 2 * GB + 1 + MB100));
        assert_eq!((chips[1].count, chips[1].bytes), (2, GB - 1 + MB100 - 1));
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
    fn chip_on_a_partial_selection_selects_the_rest() {
        let mut session = session();
        session.toggle(1);
        assert_eq!(checked(&session), [0, 3]);

        assert_eq!(chip_toggles(&items(&session), Low), [1]);
        click(&mut session, Low);
        assert_eq!(checked(&session), [0, 1, 3]);
    }

    #[test]
    fn chips_never_select_candidates_that_are_not_selectable() {
        let mut session = session();
        let not_selectable = [4, 6, 7, 8, 9];
        for &ix in &not_selectable {
            assert!(session::blocked(&session.candidates[ix]).is_some());
        }

        for risk in RISKS {
            let ids = chip_toggles(&items(&session), risk);
            assert!(ids.iter().all(|ix| !not_selectable.contains(ix)));
            apply(&mut session, ids);
            assert!(
                checked(&session)
                    .iter()
                    .all(|ix| !not_selectable.contains(ix))
            );
        }
        // High and Protected have no chip and nothing to toggle.
        assert!(chip_toggles(&items(&session), High).is_empty());
        assert!(chip_toggles(&items(&session), Protected).is_empty());
        // Every chip clicked once from the default: Low off, Medium on.
        assert_eq!(checked(&session), [2, 5]);
        assert_eq!(session.selection_total().0, 2);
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
    fn size_filter_includes_exactly_the_boundary() {
        let session = session();
        let items = items(&session);

        assert_eq!(
            visible(&items, SizeFilter::All),
            (0..10).collect::<Vec<_>>()
        );
        // Index 1 is exactly 1 GB, index 2 is one byte less.
        assert_eq!(visible(&items, SizeFilter::AtLeast1Gb), [0, 1]);
        // Indexes 3 and 4 are exactly 100 MB, index 5 is one byte less.
        assert_eq!(visible(&items, SizeFilter::AtLeast100Mb), [0, 1, 2, 3, 4]);
    }

    #[test]
    fn filter_does_not_change_the_selection_and_counts_what_it_hides() {
        let mut session = session();
        click(&mut session, Medium);
        let before = session.selection_total();
        let items = items(&session);

        assert_eq!(hidden_selected(&items, SizeFilter::All), 0);
        // Checked: 0, 1, 2, 3, 5.
        assert_eq!(hidden_selected(&items, SizeFilter::AtLeast100Mb), 1);
        assert_eq!(hidden_selected(&items, SizeFilter::AtLeast1Gb), 3);
        // Hidden rows that are not checked do not count.
        session.toggle(5);
        assert_eq!(
            hidden_selected(&super::items(&session), SizeFilter::AtLeast100Mb),
            0
        );
        session.toggle(5);
        // The summary and Review read the session, which no filter touches.
        assert_eq!(session.selection_total(), before);
        assert_eq!(before.0, 5);
    }

    #[test]
    fn clear_empties_the_selection() {
        let mut session = session();
        click(&mut session, Medium);
        assert_eq!(session.selection_total().0, 5);

        let ids = clear_toggles(&items(&session));
        assert_eq!(ids, [0, 1, 2, 3, 5]);
        apply(&mut session, ids);
        assert_eq!(session.selection_total(), (0, 0));
        assert!(clear_toggles(&items(&session)).is_empty());
    }
}
