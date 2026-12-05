//! Text formatting shared by the views. Mirrors the CLI's wording and units.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use shift_out_core::app::{self, CleanupRun, Tally};
use shift_out_core::model::{
    CleanupStrategy, Disposal, ItemOutcome, JunkCandidate, Regenerability, RiskLevel,
};

use crate::quick_select::{Chip, ChipState};
use crate::session::Warnings;
use crate::ui::Check;

/// The label of the Junk Inspector's opt-in, a check box in the Filters dialog, also named
/// where it is the way out.
pub const INCLUDE_NOT_REGENERABLE: &str = "Include items that cannot be regenerated";

/// Decimal units, like Finder and the macOS storage settings.
pub fn human(bytes: u64) -> String {
    app::human_size(bytes)
}

/// A share of 0..=1 as a percentage with one decimal, like the CLI's `scan`.
pub fn percent(share: f32) -> String {
    format!("{:.1}%", share * 100.0)
}

pub fn tilde(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

pub fn utc(time: SystemTime) -> String {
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

/// How long before `now` something happened, in the largest whole unit.
pub fn ago(then: SystemTime, now: SystemTime) -> String {
    // A clock that went backwards reads as "just now".
    let secs = now.duration_since(then).map_or(0, |d| d.as_secs());
    let (count, unit) = match secs {
        0..60 => return "just now".to_string(),
        60..3600 => (secs / 60, "minute"),
        3600..86_400 => (secs / 3600, "hour"),
        _ => (secs / 86_400, "day"),
    };
    format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" })
}

pub fn elapsed(secs: u64) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

pub fn risk_label(risk: RiskLevel) -> &'static str {
    match risk {
        RiskLevel::Low => "Low",
        RiskLevel::Medium => "Medium",
        RiskLevel::High => "High",
        RiskLevel::Protected => "Protected",
    }
}

pub fn regenerability_text(regenerability: Regenerability) -> &'static str {
    match regenerability {
        Regenerability::Regenerable => "Regenerated automatically when needed",
        Regenerability::ConditionallyRegenerable => "Can be regenerated under some conditions",
        Regenerability::NotRegenerable => "Cannot be regenerated",
        Regenerability::Unknown => "Unknown",
    }
}

pub fn strategy_text(strategy: CleanupStrategy) -> String {
    match strategy {
        CleanupStrategy::Remove => "Remove its files".to_string(),
        CleanupStrategy::InspectOnly => "Inspect only".to_string(),
        CleanupStrategy::ManagedOperation(action) => format!(
            "Managed by {} (not run by this version)",
            app::managed_command(action)
        ),
    }
}

/// The size lines of the side panel, as (label, value): what removing the candidate is
/// estimated to free, its size on disk, and, when the two differ, the core's sentence about
/// the difference.
pub fn size_lines(candidate: &JunkCandidate) -> Vec<(&'static str, String)> {
    let mut lines = vec![
        ("Reclaimable", human(app::reclaimable_bytes(candidate))),
        ("Size on disk", human(app::size_on_disk_bytes(candidate))),
    ];
    lines.extend(app::shared_explanation(candidate).map(|text| ("Shared", text)));
    lines
}

/// The closing line of the Review screen: how many of the `listed` items the dry run says
/// would go, and the estimate of what that frees.
pub fn review_total(would: Tally, listed: usize) -> String {
    format!(
        "{} of {} would be deleted permanently, estimated to free {}.",
        would.items,
        items(listed),
        human(would.bytes)
    )
}

/// Why `candidate` cannot be selected: the core's sentence, followed by where this app's
/// opt-in is when the opt-in is the way out. `None` when it can be selected.
pub fn not_selectable_text(
    candidate: &JunkCandidate,
    include_not_regenerable: bool,
) -> Option<String> {
    let reason = app::exclusion_reason(candidate, include_not_regenerable)?;
    Some(if app::is_not_regenerable(candidate) {
        format!("{reason} Turn on \"{INCLUDE_NOT_REGENERABLE}\" in Filters.")
    } else {
        reason
    })
}

// --- the Junk Inspector's toolbar and footer ---

/// The text of a risk chip, as (level, numbers): `Low` and `2 · 136.5 MB`, the candidates
/// the chip covers and what they are estimated to free. `0` alone when it covers nothing.
/// Whether they are selected is shown by the chip's check box, not in words.
pub fn chip_label(chip: &Chip) -> (&'static str, String) {
    let numbers = if chip.disabled() {
        "0".to_string()
    } else {
        format!("{} \u{b7} {}", chip.count, human(chip.bytes))
    };
    (risk_label(chip.risk), numbers)
}

/// The check box of a risk chip: empty, a bar for some, filled for all.
pub fn chip_check(state: ChipState) -> Check {
    match state {
        ChipState::None => Check::Off,
        ChipState::Some => Check::Partial,
        ChipState::All => Check::On,
    }
}

/// The selection total beside Review Cleanup: how many candidates are checked and what they
/// are estimated to free.
pub fn selection_text(count: usize, bytes: u64) -> String {
    format!("{count} selected \u{b7} {}", human(bytes))
}

/// Checked candidates the filter hides, in the row of active filter conditions.
pub fn hidden_text(hidden: usize) -> String {
    format!("{hidden} selected hidden")
}

// --- the Junk Inspector's side panel ---

/// What the side panel says while no row is selected.
pub const SIDE_PANEL_HINT: &str =
    "Select a row to see what it is, why it is listed and what cleaning it would do.";

/// Everything the side panel says about one candidate, in the order it is shown: what it
/// is, what cleaning it does, and why it cannot be selected when it cannot.
#[derive(Debug, Clone, PartialEq)]
pub struct Detail {
    /// The name of the rule that matched.
    pub title: String,
    pub risk: RiskLevel,
    /// The whole path, home as `~`.
    pub path: String,
    /// `Reclaimable` and `Size on disk`, then `Shared` with the core's sentence when the two
    /// differ.
    pub sizes: Vec<(&'static str, String)>,
    /// One entry per reason the rule matched.
    pub why: Vec<String>,
    pub side_effect: String,
    pub regenerable: &'static str,
    pub cleanup: String,
    /// The reason, when the candidate cannot be checked.
    pub not_selectable: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SidePanel {
    /// No row is selected.
    Hint(&'static str),
    Candidate(Box<Detail>),
}

/// The content of the side panel for the selected candidate, if any.
pub fn side_panel(
    candidate: Option<&JunkCandidate>,
    home: &Path,
    include_not_regenerable: bool,
) -> SidePanel {
    let Some(candidate) = candidate else {
        return SidePanel::Hint(SIDE_PANEL_HINT);
    };
    SidePanel::Candidate(Box::new(Detail {
        title: candidate.rule_name.clone(),
        risk: candidate.risk,
        path: tilde(&candidate.path, home),
        sizes: size_lines(candidate),
        why: candidate.reasons.clone(),
        side_effect: candidate.side_effect.clone(),
        regenerable: regenerability_text(candidate.regenerability),
        cleanup: strategy_text(candidate.cleanup_strategy),
        not_selectable: not_selectable_text(candidate, include_not_regenerable),
    }))
}

/// Label and, where there is one, the reason.
pub fn outcome_parts(outcome: &ItemOutcome) -> (&'static str, Option<&str>) {
    match outcome {
        ItemOutcome::Deleted => ("Deleted", None),
        ItemOutcome::WouldDelete => ("Would delete", None),
        ItemOutcome::Trashed => ("Trashed", None),
        ItemOutcome::WouldTrash => ("Would trash", None),
        ItemOutcome::Skipped(reason) => ("Skipped", Some(reason)),
        ItemOutcome::Failed(reason) => ("Failed", Some(reason)),
        ItemOutcome::NotExecuted(reason) => ("Not executed", Some(reason)),
    }
}

/// The disposal of a run as the History screen names it, like the CLI's `history`.
pub fn disposal_label(disposal: Disposal) -> &'static str {
    match disposal {
        Disposal::Delete => "Delete",
        Disposal::Trash => "Trash",
    }
}

/// "1 item", "3 items".
pub fn items(count: usize) -> String {
    format!("{count} {}", if count == 1 { "item" } else { "items" })
}

// --- the confirm dialog ---

pub const CONFIRM_CANCEL: &str = "Cancel";
pub const CONFIRM_TRASH: &str = "Move to Trash instead";
pub const CONFIRM_DELETE: &str = "Delete permanently";

/// The label of the review's remove button, which opens the confirm dialog.
pub fn remove_label(count: usize) -> String {
    format!("Remove {}…", items(count))
}

/// What the confirm dialog says before a real run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmText {
    pub title: String,
    /// The estimate of what the deletion frees, and what a permanent deletion means.
    pub body: String,
    /// One line per warning of the review, repeated here.
    pub warnings: Vec<String>,
    /// What the Trash alternative does and does not do.
    pub trash_hint: String,
}

pub fn confirm_text(would: Tally, warnings: Warnings) -> ConfirmText {
    let mut lines = Vec::new();
    if warnings.includes_high {
        lines.push(
            "High risk items are included: deleting them can lose data or break an app."
                .to_string(),
        );
    }
    if warnings.not_regenerable > 0 {
        lines.push(format!(
            "{} cannot be regenerated: nothing recreates {} after the deletion.",
            items(warnings.not_regenerable),
            if warnings.not_regenerable == 1 {
                "it"
            } else {
                "them"
            }
        ));
    }
    ConfirmText {
        title: format!("Delete {} permanently?", items(would.items)),
        body: format!(
            "Estimated to free {}. The items are deleted for good: they do not go to the Trash and cannot be restored.",
            human(would.bytes)
        ),
        warnings: lines,
        trash_hint: format!(
            "\"{CONFIRM_TRASH}\" keeps the items in the Trash. That frees no space until the Trash is emptied."
        ),
    }
}

// --- the result notice ---

/// What the notice above the candidate list says about the last real run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultNotice {
    /// What was removed and what that freed.
    pub headline: String,
    /// "2 skipped, 1 failed", when any item was not removed. The Details action goes with it.
    pub problems: Option<String>,
    /// The observed change of free space, then what could not be recorded or forgotten.
    pub lines: Vec<String>,
}

pub fn result_notice(run: &CleanupRun) -> ResultNotice {
    let summary = &run.summary;
    let headline = match run.report.disposal {
        Disposal::Delete => format!(
            "Deleted {}, {} freed",
            items(summary.deleted.items),
            human(run.freed_bytes())
        ),
        Disposal::Trash => format!(
            "Moved {} to the Trash; space is freed when the Trash is emptied",
            items(summary.trashed.items)
        ),
    };
    let problems: Vec<String> = [
        (summary.skipped, "skipped"),
        (summary.failed, "failed"),
        (summary.not_executed, "not executed"),
    ]
    .iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, what)| format!("{count} {what}"))
    .collect();
    let mut lines = Vec::new();
    if let Some(change) = run.available_change {
        lines.push(format!(
            "Observed change in available space: {}{} (an observation: other processes and snapshots affect it too).",
            if change < 0 { "-" } else { "+" },
            human(change.unsigned_abs() as u64)
        ));
    }
    if let Some(error) = &run.history_error {
        lines.push(format!(
            "The run could not be written to the history: {error}"
        ));
    }
    if let Some(error) = &run.saved_scan_error {
        lines.push(format!("The saved scan could not be removed: {error}"));
    }
    ResultNotice {
        headline,
        problems: (!problems.is_empty()).then(|| problems.join(", ")),
        lines,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn confirm_text_states_the_permanent_deletion_and_repeats_the_warnings() {
        let would = Tally {
            items: 12,
            bytes: 3_400_000_000,
        };
        let plain = confirm_text(would, Warnings::default());
        assert_eq!(plain.title, "Delete 12 items permanently?");
        assert_eq!(
            plain.body,
            "Estimated to free 3.4 GB. The items are deleted for good: they do not go to the Trash and cannot be restored."
        );
        assert!(plain.warnings.is_empty());
        assert_eq!(
            plain.trash_hint,
            "\"Move to Trash instead\" keeps the items in the Trash. That frees no space until the Trash is emptied."
        );

        let one = Tally {
            items: 1,
            bytes: 10,
        };
        let warned = confirm_text(
            one,
            Warnings {
                includes_high: true,
                not_regenerable: 1,
            },
        );
        assert_eq!(warned.title, "Delete 1 item permanently?");
        assert_eq!(
            warned.warnings,
            [
                "High risk items are included: deleting them can lose data or break an app.",
                "1 item cannot be regenerated: nothing recreates it after the deletion.",
            ]
        );
        let two = confirm_text(
            would,
            Warnings {
                includes_high: false,
                not_regenerable: 2,
            },
        );
        assert_eq!(
            two.warnings,
            ["2 items cannot be regenerated: nothing recreates them after the deletion."]
        );
        assert_eq!(remove_label(12), "Remove 12 items…");
        assert_eq!(remove_label(1), "Remove 1 item…");
    }

    fn sized(estimate: Option<u64>, on_disk: u64) -> JunkCandidate {
        JunkCandidate {
            node_id: 0,
            path: "/x".into(),
            rule_id: "r".into(),
            rule_name: "R".into(),
            category: shift_out_core::model::JunkCategory::Cache,
            risk: RiskLevel::Low,
            reasons: Vec::new(),
            side_effect: String::new(),
            regenerability: Regenerability::Regenerable,
            estimated_reclaimable_bytes: estimate,
            size_on_disk_bytes: on_disk,
            cleanup_strategy: CleanupStrategy::Remove,
        }
    }

    #[test]
    fn size_lines_show_both_sizes_and_the_explanation_only_when_they_differ() {
        // Part of the folder is hard-linked from outside it: both numbers, then the core's
        // sentence about the difference.
        let shared = sized(Some(1_200_000_000), 4_700_000_000);
        assert_eq!(
            size_lines(&shared),
            [
                ("Reclaimable", "1.2 GB".to_string()),
                ("Size on disk", "4.7 GB".to_string()),
                (
                    "Shared",
                    "3.5 GB is shared with files outside this item through hard links and stays on disk."
                        .to_string()
                ),
            ]
        );
        assert_eq!(
            size_lines(&shared)[2].1,
            app::shared_explanation(&shared).unwrap()
        );
        // An ordinary candidate: the two sizes, equal, and nothing to explain.
        assert_eq!(
            size_lines(&sized(Some(2_500_000), 2_500_000)),
            [
                ("Reclaimable", "2.5 MB".to_string()),
                ("Size on disk", "2.5 MB".to_string()),
            ]
        );
    }

    fn chip(count: usize, bytes: u64, state: ChipState) -> Chip {
        Chip {
            risk: RiskLevel::Low,
            count,
            bytes,
            state,
        }
    }

    #[test]
    fn chip_label_is_the_level_the_count_and_the_estimate() {
        let text = |chip: &Chip| {
            let (level, numbers) = chip_label(chip);
            format!("{level} {numbers}")
        };
        // The same words whatever is selected: the state is the check box.
        for (state, check) in [
            (ChipState::None, Check::Off),
            (ChipState::Some, Check::Partial),
            (ChipState::All, Check::On),
        ] {
            let chip = chip(2, 136_500_000, state);
            assert_eq!(text(&chip), "Low 2 \u{b7} 136.5 MB");
            assert_eq!(chip_check(state), check);
            assert!(!chip.disabled());
        }
        assert_eq!(text(&chip(1, 999, ChipState::None)), "Low 1 \u{b7} 999 B");
        let medium = Chip {
            risk: RiskLevel::Medium,
            ..chip(10, 21_100_000_000, ChipState::Some)
        };
        assert_eq!(text(&medium), "Medium 10 \u{b7} 21.1 GB");
        let high = Chip {
            risk: RiskLevel::High,
            ..chip(2, 14_500_000_000, ChipState::All)
        };
        assert_eq!(text(&high), "High 2 \u{b7} 14.5 GB");
        // Nothing of the level under the filter: disabled, and the label says 0.
        let empty = chip(0, 0, ChipState::None);
        assert!(empty.disabled());
        assert_eq!(text(&empty), "Low 0");
        assert_eq!(chip_check(empty.state), Check::Off);
    }

    #[test]
    fn footer_and_summary_totals_carry_no_extra_words() {
        assert_eq!(
            selection_text(14, 35_700_000_000),
            "14 selected \u{b7} 35.7 GB"
        );
        assert_eq!(selection_text(0, 0), "0 selected \u{b7} 0 B");
        assert_eq!(hidden_text(3), "3 selected hidden");
        assert_eq!(hidden_text(1), "1 selected hidden");
    }

    fn described(mut candidate: JunkCandidate) -> JunkCandidate {
        candidate.path = "/Users/me/.local/share/pnpm/store".into();
        candidate.rule_name = "pnpm Store (XDG location)".into();
        candidate.risk = RiskLevel::Medium;
        candidate.reasons = vec!["pnpm content-addressable store".into()];
        candidate.side_effect = "Packages are downloaded again.".into();
        candidate.regenerability = Regenerability::ConditionallyRegenerable;
        candidate
    }

    fn detail(candidate: &JunkCandidate, include: bool) -> Detail {
        match side_panel(Some(candidate), Path::new("/Users/me"), include) {
            SidePanel::Candidate(detail) => *detail,
            SidePanel::Hint(hint) => panic!("a hint for a candidate: {hint}"),
        }
    }

    #[test]
    fn side_panel_describes_an_ordinary_candidate_in_full() {
        let candidate = described(sized(Some(33_600_000_000), 33_600_000_000));
        assert_eq!(
            detail(&candidate, false),
            Detail {
                title: "pnpm Store (XDG location)".to_string(),
                risk: RiskLevel::Medium,
                path: "~/.local/share/pnpm/store".to_string(),
                sizes: vec![
                    ("Reclaimable", "33.6 GB".to_string()),
                    ("Size on disk", "33.6 GB".to_string()),
                ],
                why: vec!["pnpm content-addressable store".to_string()],
                side_effect: "Packages are downloaded again.".to_string(),
                regenerable: "Can be regenerated under some conditions",
                cleanup: "Remove its files".to_string(),
                not_selectable: None,
            }
        );
        // The opt-in changes nothing for a candidate that can be selected without it.
        assert_eq!(detail(&candidate, true), detail(&candidate, false));
    }

    #[test]
    fn side_panel_adds_shared_only_when_the_sizes_differ() {
        let shared = detail(&described(sized(Some(1_200_000_000), 4_700_000_000)), false);
        assert_eq!(
            shared.sizes,
            [
                ("Reclaimable", "1.2 GB".to_string()),
                ("Size on disk", "4.7 GB".to_string()),
                (
                    "Shared",
                    "3.5 GB is shared with files outside this item through hard links and stays on disk."
                        .to_string()
                ),
            ]
        );
        let equal = detail(&described(sized(Some(5000), 5000)), false);
        assert_eq!(equal.sizes.len(), 2);
        assert!(equal.sizes.iter().all(|(label, _)| *label != "Shared"));
    }

    #[test]
    fn side_panel_gives_the_reason_only_for_a_candidate_that_cannot_be_selected() {
        let mut logs = described(sized(Some(5000), 5000));
        logs.regenerability = Regenerability::NotRegenerable;
        // Out of reach without the opt-in: the core's sentence, then where the opt-in is.
        let reason = detail(&logs, false).not_selectable.unwrap();
        assert_eq!(
            reason,
            format!(
                "{} Turn on \"Include items that cannot be regenerated\" in Filters.",
                app::exclusion_reason(&logs, false).unwrap()
            )
        );
        // With the opt-in it can be selected, and there is nothing to say.
        assert_eq!(detail(&logs, true).not_selectable, None);

        // Never selectable: the core's sentence alone, whatever the opt-in.
        let mut inspect = described(sized(Some(5000), 5000));
        inspect.cleanup_strategy = CleanupStrategy::InspectOnly;
        for include in [false, true] {
            assert_eq!(
                detail(&inspect, include).not_selectable,
                app::exclusion_reason(&inspect, include)
            );
            assert!(detail(&inspect, include).not_selectable.is_some());
        }
        assert_eq!(detail(&inspect, false).cleanup, "Inspect only");
    }

    #[test]
    fn side_panel_without_a_selected_row_is_the_hint() {
        assert_eq!(
            side_panel(None, Path::new("/Users/me"), false),
            SidePanel::Hint(
                "Select a row to see what it is, why it is listed and what cleaning it would do."
            )
        );
        assert_eq!(
            side_panel(None, Path::new("/Users/me"), true),
            SidePanel::Hint(SIDE_PANEL_HINT)
        );
    }

    #[test]
    fn review_total_is_worded_as_an_estimate() {
        let would = Tally {
            items: 2,
            bytes: 3_400_000_000,
        };
        assert_eq!(
            review_total(would, 3),
            "2 of 3 items would be deleted permanently, estimated to free 3.4 GB."
        );
    }

    #[test]
    fn strategy_and_disposal_wording_follows_the_cli() {
        assert_eq!(strategy_text(CleanupStrategy::Remove), "Remove its files");
        assert_eq!(disposal_label(Disposal::Delete), "Delete");
        assert_eq!(disposal_label(Disposal::Trash), "Trash");
        assert_eq!(outcome_parts(&ItemOutcome::Deleted).0, "Deleted");
        assert_eq!(outcome_parts(&ItemOutcome::WouldDelete).0, "Would delete");
    }

    #[test]
    fn human_uses_decimal_units() {
        assert_eq!(human(999), "999 B");
        assert_eq!(human(1500), "1.5 KB");
        assert_eq!(human(398_000_000_000), "398.0 GB");
    }

    #[test]
    fn percent_has_one_decimal() {
        assert_eq!(percent(0.0), "0.0%");
        assert_eq!(percent(0.5714), "57.1%");
        assert_eq!(percent(1.0), "100.0%");
    }

    #[test]
    fn tilde_shortens_only_paths_under_home() {
        let home = Path::new("/Users/me");
        assert_eq!(tilde(Path::new("/Users/me"), home), "~");
        assert_eq!(
            tilde(Path::new("/Users/me/Library/Caches"), home),
            "~/Library/Caches"
        );
        assert_eq!(tilde(Path::new("/private/var/vm"), home), "/private/var/vm");
    }

    #[test]
    fn ago_uses_the_largest_whole_unit() {
        let then = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let after = |secs: u64| ago(then, then + Duration::from_secs(secs));
        assert_eq!(after(0), "just now");
        assert_eq!(after(59), "just now");
        assert_eq!(after(60), "1 minute ago");
        assert_eq!(after(3599), "59 minutes ago");
        assert_eq!(after(3600), "1 hour ago");
        assert_eq!(after(3 * 3600 + 20), "3 hours ago");
        assert_eq!(after(86_400), "1 day ago");
        assert_eq!(after(9 * 86_400), "9 days ago");
        assert_eq!(ago(then, then - Duration::from_secs(500)), "just now");
    }

    #[test]
    fn utc_formats_a_known_instant() {
        let time = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        assert_eq!(utc(time), "2023-11-14 22:13:20");
    }
}
