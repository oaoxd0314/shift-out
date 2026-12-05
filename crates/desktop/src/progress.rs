//! The loading screen of a cleanup run: which of its three steps is on, what the one bar
//! shows, and the text beside it. The middle step is the update of the scan in memory, or a
//! rescan when the core asks for one. No UI types; `ui` draws what these functions return.

use std::path::Path;

use shift_out_core::model::CleanupProgress;

use crate::format::tilde;
use crate::session::Stage;

/// A step of a run. A run has three: removing, one of the two middle steps, finding junk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Removing,
    /// The middle step: the removed items are taken out of the scan in memory.
    UpdatingScan,
    /// The middle step when a fresh scan is required: the disk is walked again.
    Rescanning,
    FindingJunk,
}

/// The run a stage belongs to, as the loading screen shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Run {
    /// The step in progress.
    pub step: Step,
    /// The three steps of this run, in order. Until the core has answered, the middle one is
    /// the update in memory.
    pub steps: [Step; 3],
    /// Whether "Stop rescan" is offered: only while the disk is walked again, and while junk
    /// is found in what that walk returned.
    pub can_stop: bool,
}

impl Run {
    /// `None` outside a run.
    pub fn of(stage: &Stage) -> Option<Run> {
        let (step, rescan) = match stage {
            Stage::Removing { .. } => (Step::Removing, false),
            Stage::Updating => (Step::UpdatingScan, false),
            Stage::Rescanning => (Step::Rescanning, true),
            Stage::FindingJunk { rescanned } => (Step::FindingJunk, *rescanned),
            Stage::List | Stage::Review { .. } | Stage::Confirm { .. } | Stage::Details => {
                return None;
            }
        };
        let middle = match rescan {
            true => Step::Rescanning,
            false => Step::UpdatingScan,
        };
        Some(Run {
            step,
            steps: [Step::Removing, middle, Step::FindingJunk],
            can_stop: rescan,
        })
    }

    /// Where `step` stands in this run.
    pub fn state(&self, step: Step) -> StepState {
        step.state(self.step)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepState {
    Done,
    Current,
    Waiting,
}

impl Step {
    /// 1-based position, shown in front of the name. Both middle steps are the second.
    pub fn number(self) -> usize {
        match self {
            Step::Removing => 1,
            Step::UpdatingScan | Step::Rescanning => 2,
            Step::FindingJunk => 3,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Step::Removing => "Removing",
            Step::UpdatingScan => "Updating scan",
            Step::Rescanning => "Rescanning",
            Step::FindingJunk => "Finding junk",
        }
    }

    /// Where this step stands while `current` is the one running.
    pub fn state(self, current: Step) -> StepState {
        match self.number().cmp(&current.number()) {
            std::cmp::Ordering::Less => StepState::Done,
            std::cmp::Ordering::Equal => StepState::Current,
            std::cmp::Ordering::Greater => StepState::Waiting,
        }
    }
}

impl StepState {
    /// The state in words, written under the step's name: the state is never colour alone.
    pub fn text(self) -> &'static str {
        match self {
            StepState::Done => "done",
            StepState::Current => "in progress",
            StepState::Waiting => "waiting",
        }
    }
}

/// What the one bar of the loading screen shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Bar {
    /// A known share of the work, 0..=1.
    Determinate(f32),
    /// Work of unknown length: drawn as a moving block, with no number.
    Indeterminate,
}

impl Bar {
    /// The whole percentage to print beside the bar. `None` when the total is unknown: an
    /// indeterminate bar never shows a number.
    pub fn percent(self) -> Option<u32> {
        match self {
            Bar::Determinate(fraction) => Some((fraction * 100.0).floor() as u32),
            Bar::Indeterminate => None,
        }
    }
}

/// The share of a removal that is done: by bytes, by items when the plan has no bytes, full
/// when the run is over. Nothing received yet is 0.
pub fn removal_fraction(progress: Option<&CleanupProgress>) -> f32 {
    let Some(p) = progress else {
        return 0.0;
    };
    // The closing call; also the only call of an empty plan.
    if p.current.is_none() && p.done >= p.total {
        return 1.0;
    }
    let fraction = if p.bytes_total > 0 {
        p.bytes_done as f64 / p.bytes_total as f64
    } else if p.total > 0 {
        p.done as f64 / p.total as f64
    } else {
        0.0
    };
    fraction.clamp(0.0, 1.0) as f32
}

/// The bar of `step`. Only a removal knows its total.
pub fn bar(step: Step, removal: Option<&CleanupProgress>) -> Bar {
    match step {
        Step::Removing => Bar::Determinate(removal_fraction(removal)),
        Step::UpdatingScan | Step::Rescanning | Step::FindingJunk => Bar::Indeterminate,
    }
}

/// "Removing 3 of 12": the item in hand, counted from 1.
pub fn removal_text(progress: Option<&CleanupProgress>) -> String {
    match progress {
        None => "Starting…".to_string(),
        Some(p) if p.current.is_none() => format!("Removed {} of {}", p.done, p.total),
        Some(p) => format!("Removing {} of {}", (p.done + 1).min(p.total), p.total),
    }
}

/// Characters of a path shown on the loading screen.
pub const PATH_CHARS: usize = 72;

/// `text` cut in the middle to at most `max` characters, keeping both ends: the start says
/// where a path is, the end which item it is.
pub fn middle_truncate(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    if max == 0 {
        return String::new();
    }
    // One character is the ellipsis; the tail gets the extra one of an odd rest.
    let keep = max - 1;
    let head = keep / 2;
    let tail = keep - head;
    let start: String = text.chars().take(head).collect();
    let end: String = text.chars().skip(count - tail).collect();
    format!("{start}…{end}")
}

/// A path for the loading screen: home as `~`, cut in the middle.
pub fn path_text(path: &Path, home: &Path, max: usize) -> String {
    middle_truncate(&tilde(path, home), max)
}

/// Width of the moving block of an indeterminate bar, as a share of the track.
pub const BLOCK: f32 = 0.3;

/// Left edge and width of the moving block, as shares of the track, at `phase` (0..=1) of
/// one pass. The block enters from the left edge and leaves through the right one, so the
/// visible part always lies inside the track.
pub fn indeterminate_block(phase: f32) -> (f32, f32) {
    let phase = phase.clamp(0.0, 1.0);
    // The block's left edge travels from -BLOCK to 1.
    let left = -BLOCK + phase * (1.0 + BLOCK);
    let right = left + BLOCK;
    let (left, right) = (left.max(0.0), right.min(1.0));
    (left, (right - left).max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn at(done: usize, total: usize, bytes_done: u64, bytes_total: u64) -> CleanupProgress {
        CleanupProgress {
            done,
            total,
            current: (done < total).then(|| PathBuf::from("/x")),
            bytes_done,
            bytes_total,
        }
    }

    #[test]
    fn removal_fraction_is_by_bytes() {
        assert_eq!(removal_fraction(Some(&at(0, 4, 0, 1000))), 0.0);
        assert_eq!(removal_fraction(Some(&at(1, 4, 250, 1000))), 0.25);
        // One huge item done out of four: the bar follows the bytes, not the count.
        assert_eq!(removal_fraction(Some(&at(1, 4, 900, 1000))), 0.9);
        assert_eq!(removal_fraction(Some(&at(3, 4, 1000, 1000))), 1.0);
    }

    #[test]
    fn removal_fraction_falls_back_to_the_item_count_without_bytes() {
        assert_eq!(removal_fraction(Some(&at(0, 4, 0, 0))), 0.0);
        assert_eq!(removal_fraction(Some(&at(1, 4, 0, 0))), 0.25);
        assert_eq!(removal_fraction(Some(&at(3, 4, 0, 0))), 0.75);
    }

    #[test]
    fn removal_fraction_of_nothing_received_an_empty_plan_and_the_final_call() {
        assert_eq!(removal_fraction(None), 0.0);
        // An empty plan sends only the closing call.
        assert_eq!(removal_fraction(Some(&at(0, 0, 0, 0))), 1.0);
        // The closing call is full even when skipped items left bytes uncounted.
        assert_eq!(removal_fraction(Some(&at(4, 4, 600, 1000))), 1.0);
        assert_eq!(removal_fraction(Some(&at(4, 4, 0, 0))), 1.0);
        // Never outside 0..=1, whatever arrives.
        assert_eq!(removal_fraction(Some(&at(1, 4, 5000, 1000))), 1.0);
    }

    #[test]
    fn removal_text_counts_the_item_in_hand_from_one() {
        assert_eq!(removal_text(None), "Starting…");
        assert_eq!(removal_text(Some(&at(0, 12, 0, 10))), "Removing 1 of 12");
        assert_eq!(removal_text(Some(&at(2, 12, 0, 10))), "Removing 3 of 12");
        assert_eq!(removal_text(Some(&at(11, 12, 0, 10))), "Removing 12 of 12");
        assert_eq!(removal_text(Some(&at(12, 12, 10, 10))), "Removed 12 of 12");
        assert_eq!(removal_text(Some(&at(0, 0, 0, 0))), "Removed 0 of 0");
    }

    #[test]
    fn each_stage_of_a_run_is_one_step_and_the_others_are_none() {
        use shift_out_core::model::Disposal;
        let removing = Stage::Removing {
            disposal: Disposal::Delete,
            count: 2,
        };
        let finding = |rescanned| Stage::FindingJunk { rescanned };
        assert_eq!(step_of(&removing), Some(Step::Removing));
        assert_eq!(step_of(&Stage::Updating), Some(Step::UpdatingScan));
        assert_eq!(step_of(&Stage::Rescanning), Some(Step::Rescanning));
        assert_eq!(step_of(&finding(false)), Some(Step::FindingJunk));
        assert_eq!(step_of(&finding(true)), Some(Step::FindingJunk));
        assert_eq!(step_of(&Stage::List), None);
        assert_eq!(step_of(&Stage::Details), None);
        assert_eq!(Run::of(&Stage::List), None);
        assert_eq!(Run::of(&Stage::Details), None);
    }

    fn step_of(stage: &Stage) -> Option<Step> {
        Run::of(stage).map(|run| run.step)
    }

    fn labels(run: Run) -> [String; 3] {
        run.steps
            .map(|step| format!("{} {}", step.number(), step.name()))
    }

    #[test]
    fn the_middle_step_is_named_for_what_happens() {
        use shift_out_core::model::Disposal;
        let removing = Stage::Removing {
            disposal: Disposal::Delete,
            count: 2,
        };
        let updating = ["1 Removing", "2 Updating scan", "3 Finding junk"];
        let rescanning = ["1 Removing", "2 Rescanning", "3 Finding junk"];
        // The update in memory is what a run does unless the core asks for a fresh scan.
        for stage in [
            removing,
            Stage::Updating,
            Stage::FindingJunk { rescanned: false },
        ] {
            let run = Run::of(&stage).unwrap();
            assert_eq!(labels(run), updating, "{stage:?}");
            assert!(!run.can_stop, "{stage:?}: there is no rescan to stop");
        }
        for stage in [Stage::Rescanning, Stage::FindingJunk { rescanned: true }] {
            let run = Run::of(&stage).unwrap();
            assert_eq!(labels(run), rescanning, "{stage:?}");
            assert!(run.can_stop, "{stage:?}");
        }
    }

    #[test]
    fn step_states_for_each_phase() {
        use StepState::{Current, Done, Waiting};
        let states = |stage: Stage| {
            let run = Run::of(&stage).unwrap();
            run.steps.map(|step| run.state(step))
        };
        let removing = Stage::Removing {
            disposal: shift_out_core::model::Disposal::Delete,
            count: 1,
        };
        let phases = [
            (removing, [Current, Waiting, Waiting]),
            (Stage::Updating, [Done, Current, Waiting]),
            (Stage::Rescanning, [Done, Current, Waiting]),
            (
                Stage::FindingJunk { rescanned: false },
                [Done, Done, Current],
            ),
            (
                Stage::FindingJunk { rescanned: true },
                [Done, Done, Current],
            ),
        ];
        // Exactly one step is current in every phase, and each state has its own word.
        for (stage, expected) in phases {
            assert_eq!(states(stage), expected);
        }
        assert_eq!(
            [Done, Current, Waiting].map(StepState::text),
            ["done", "in progress", "waiting"]
        );
    }

    #[test]
    fn only_the_removal_has_a_percentage() {
        let half = at(1, 2, 50, 100);
        assert_eq!(bar(Step::Removing, Some(&half)), Bar::Determinate(0.5));
        assert_eq!(bar(Step::Removing, Some(&half)).percent(), Some(50));
        assert_eq!(bar(Step::Removing, None).percent(), Some(0));
        // The other steps have no total: no number, even when a removal progress is around.
        for step in [Step::UpdatingScan, Step::Rescanning, Step::FindingJunk] {
            for progress in [None, Some(&half)] {
                assert_eq!(bar(step, progress), Bar::Indeterminate);
                assert_eq!(bar(step, progress).percent(), None);
            }
        }
        // 99.9% is not shown as 100% before the run is over.
        assert_eq!(Bar::Determinate(0.999).percent(), Some(99));
        assert_eq!(Bar::Determinate(1.0).percent(), Some(100));
    }

    #[test]
    fn middle_truncate_keeps_both_ends() {
        assert_eq!(middle_truncate("short", 10), "short");
        assert_eq!(middle_truncate("exactly-10", 10), "exactly-10");
        assert_eq!(middle_truncate("abcdefghijklmnop", 9), "abcd…mnop");
        assert_eq!(middle_truncate("abcdefghijklmnop", 8), "abc…mnop");
        assert_eq!(middle_truncate("abcdef", 1), "…");
        assert_eq!(middle_truncate("abcdef", 0), "");
        // Counted in characters, not bytes: multi-byte names are not split.
        let cut = middle_truncate("資料夾/快取/很長的名稱/檔案.bin", 9);
        assert_eq!(cut.chars().count(), 9);
        assert!(cut.starts_with("資料夾/") && cut.ends_with(".bin"));
    }

    #[test]
    fn path_text_shows_home_as_tilde_and_cuts_the_middle() {
        let home = Path::new("/Users/me");
        assert_eq!(
            path_text(Path::new("/Users/me/Library/Caches/a"), home, 40),
            "~/Library/Caches/a"
        );
        let long = Path::new("/Users/me/Library/Caches/com.example.app/some/deep/folder/blob.bin");
        let text = path_text(long, home, 30);
        assert_eq!(text.chars().count(), 30);
        assert!(text.starts_with("~/Library/"), "{text}");
        assert!(text.ends_with("blob.bin"), "{text}");
        assert!(text.contains('…'));
        // Outside home: the absolute path, cut the same way.
        let outside = path_text(Path::new("/private/var/folders/zz/cache/data"), home, 20);
        assert!(outside.starts_with("/private"), "{outside}");
        assert_eq!(outside.chars().count(), 20);
    }

    #[test]
    fn indeterminate_block_stays_inside_the_track() {
        assert_eq!(indeterminate_block(0.0), (0.0, 0.0));
        let (left, width) = indeterminate_block(0.5);
        assert!((width - BLOCK).abs() < 1e-6, "full width mid-pass: {width}");
        assert!(left > 0.0 && left + width < 1.0);
        let (left, width) = indeterminate_block(1.0);
        assert!(
            (left - 1.0).abs() < 1e-6 && width < 1e-6,
            "gone: {left} {width}"
        );
        let mut previous = 0.0;
        for step in 0..=100 {
            let (left, width) = indeterminate_block(step as f32 / 100.0);
            assert!(left >= 0.0 && width >= 0.0 && left + width <= 1.0 + 1e-6);
            assert!(left >= previous, "the block only moves forward");
            previous = left;
        }
    }
}
