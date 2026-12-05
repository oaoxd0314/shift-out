//! Junk Inspector: candidate list with reasons, the dry-run review, the confirm dialog, the
//! loading screen of a run, and the result notice with its details.

use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{AnyElement, Context, Div, Stateful, Window, div, prelude::*, px, rgb, uniform_list};
use shift_out_core::app::CleanupRun;
use shift_out_core::cleaner::RunMode;
use shift_out_core::model::{CleanupReport, Disposal};
use shift_out_core::platform::Platform;
use shift_out_core::platform::macos::MacOs;

use crate::format::{
    self, INCLUDE_NOT_REGENERABLE, human, not_selectable_text, outcome_parts, regenerability_text,
    risk_label, strategy_text, tilde,
};
use crate::progress::{self, Bar, Run, Step};
use crate::quick_select::{self, ChipState, SIZE_STEPS};
use crate::session::{self, CleanupOutcome, Session, Stage, Warnings};
use crate::settings_view::{edit_error_text, rules_error_panel};
use crate::ui::{self, Button};
use crate::{ShiftOut, View};

/// The main action of the candidate list.
const REVIEW: &str = "Review Cleanup";
const ROW_HEIGHT: f32 = 30.0;
const OUTCOME_ROW_HEIGHT: f32 = 46.0;
/// Widths of the fixed columns of the candidate list, shared by its header and its rows.
/// The path column takes what is left.
const CHECK_WIDTH: f32 = 16.0;
/// Fits the header `RECLAIMABLE`, which is wider than any value below it.
const RECLAIMABLE_WIDTH: f32 = 100.0;
const RISK_WIDTH: f32 = 80.0;
const RULE_WIDTH: f32 = 230.0;
/// Two rows of rule chips; more scroll.
const RULE_FILTER_HEIGHT: f32 = 68.0;
/// Widest the loading screen of a run gets.
const RUN_PANEL_WIDTH: f32 = 680.0;
/// How often the window repaints while items are being removed and while the scan is being
/// updated.
const REMOVAL_REPAINT: Duration = Duration::from_millis(100);

/// The mark of a chip that is the option in use, so the state is not shown by colour alone.
fn active_mark() -> Div {
    div()
        .size(px(6.))
        .flex_none()
        .rounded_sm()
        .bg(rgb(ui::TEXT))
}

fn head(label: &'static str) -> Div {
    div()
        .text_xs()
        .text_color(rgb(ui::TEXT_SECONDARY))
        .child(label)
}

fn detail_line(label: &'static str, value: String) -> Div {
    div()
        .flex()
        .gap_3()
        .child(
            div()
                .w(px(110.))
                .flex_none()
                .text_color(rgb(ui::TEXT_SECONDARY))
                .child(label),
        )
        .child(div().flex_1().min_w(px(0.)).child(value))
}

impl ShiftOut {
    /// The dry run. Reads the disk, changes nothing.
    fn review_cleanup(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.session {
            self.message = session
                .review(&MacOs)
                .err()
                .or(session.history_error.clone());
        }
        cx.notify();
    }

    /// The remove button of the review: opens the confirm dialog. Removes nothing.
    fn open_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.session {
            self.message = session.open_confirm().err();
            // Escape is a key event: it goes to whatever has the focus.
            window.focus(&self.focus);
        }
        cx.notify();
    }

    /// Cancel and Escape in the confirm dialog: back to the review, nothing changed.
    pub(crate) fn close_confirm(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.session
            && session.is_confirming()
        {
            session.close_confirm();
            cx.notify();
        }
    }

    /// Handler of the two run buttons of the confirm dialog, and of nothing else. The removal
    /// happens on the thread pool; the session stays in its removing stage, which refuses a
    /// second run, until the result comes back and the scan is updated.
    fn start_cleanup(&mut self, mode: RunMode, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else {
            return;
        };
        let job = match session.confirm(mode) {
            Ok(job) => job,
            Err(error) => {
                self.message = Some(error);
                cx.notify();
                return;
            }
        };
        self.message = None;
        // The worker leaves each progress value in the slot and goes on; the window reads
        // the slot when it repaints.
        let slot = Arc::new(Mutex::new(None));
        self.removal = Some(slot.clone());
        let run = cx.background_executor().spawn(async move {
            job.run(&MacOs, &mut |progress| {
                *slot.lock().unwrap() = Some(progress);
            })
        });
        cx.spawn(async move |this, cx| {
            let outcome = run.await;
            this.update(cx, |this, cx| this.finish_removal(outcome, cx))
                .ok();
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(REMOVAL_REPAINT).await;
                let removing = this.update(cx, |this, cx| {
                    cx.notify();
                    this.removing()
                });
                if !removing.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// The removal is over: the core works out the scan after it, in memory and on the
    /// thread pool, and junk is detected in that scan. The disk is not walked.
    fn finish_removal(&mut self, outcome: CleanupOutcome, cx: &mut Context<Self>) {
        self.removal = None;
        let Some(job) = self
            .session
            .as_mut()
            .and_then(|session| session.finish_removal(outcome))
        else {
            cx.notify();
            return;
        };
        let root = self
            .session
            .as_ref()
            .map_or(self.root.clone(), |s| s.root.clone());
        self.usage = MacOs.disk_usage(&root).ok();
        // Set by the worker once the scan is updated and junk detection has started.
        let detecting = Arc::new(AtomicBool::new(false));
        let flag = detecting.clone();
        let update = cx
            .background_executor()
            .spawn(async move { job.run(&mut || flag.store(true, Ordering::Relaxed)) });
        cx.spawn(async move |this, cx| {
            let updated = update.await;
            this.update(cx, |this, cx| this.finish_update(updated, cx))
                .ok();
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(REMOVAL_REPAINT).await;
                let updating = this.update(cx, |this, cx| {
                    cx.notify();
                    let Some(session) = &mut this.session else {
                        return false;
                    };
                    if session.is_updating() && detecting.load(Ordering::Relaxed) {
                        session.finding_junk();
                    }
                    session.is_updating()
                });
                if !updating.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// The update job is over. With a session, the updated scan goes on screen like any
    /// scan: the list is back. Without one the core asked for a fresh scan, and the rescan of
    /// the same root starts at once.
    fn finish_update(&mut self, updated: Option<Session>, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else {
            return;
        };
        if !session.is_updating() {
            return;
        }
        match updated {
            Some(updated) => self.show_session(updated),
            None => {
                if session.rescan_required() {
                    let root = session.root.clone();
                    self.scan(root, cx);
                }
            }
        }
        cx.notify();
    }

    /// "Never clean this": the candidate's path goes on the ignore list of the rules file.
    fn never_clean(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.session {
            let saved = session.never_clean(index);
            if saved.is_ok() {
                self.focused = None;
            }
            self.message = saved.err().map(|error| edit_error_text(&error));
        }
        cx.notify();
    }

    pub(crate) fn junk_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(session) = &self.session else {
            return ui::empty_state(
                "Junk is found in the same scan as the Disk Analyzer. Run a scan first.",
            )
            .child(
                ui::button("junk-scan", "Scan", Button::Primary, true).on_click(cx.listener(
                    |this, _, _, cx| {
                        let root = this.root.clone();
                        this.start_scan(root, cx);
                    },
                )),
            )
            .into_any_element();
        };
        if let Some(run) = Run::of(&session.stage) {
            return self.run_panel(session, run, cx);
        }
        // Fail closed: with a broken rules file there are no candidates and nothing to review.
        if let Some(error) = session.rules.blocked() {
            return div()
                .size_full()
                .px_6()
                .pb_4()
                .flex()
                .flex_col()
                .items_start()
                .gap_3()
                .child(rules_error_panel(error))
                .child(
                    ui::button("junk-settings", "Open Settings", Button::Secondary, true).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.view = View::Settings;
                            cx.notify();
                        }),
                    ),
                )
                .into_any_element();
        }
        let listing = session.stage == Stage::List;
        let body = match (&session.stage, session.last_cleanup()) {
            (
                Stage::Review {
                    report, warnings, ..
                }
                | Stage::Confirm {
                    report, warnings, ..
                },
                _,
            ) => self.review_screen(session, report, *warnings, cx),
            (Stage::Details, Some(run)) => self.details_screen(run, cx),
            _ => self.candidate_list(session, cx),
        };
        // Above the list: what the last cleanup did, and that this scan is from before it.
        let result = session
            .last_cleanup()
            .filter(|_| listing)
            .map(|run| self.result_notice(run, cx));
        let stale = (listing && session.is_stale()).then(|| self.stale_bar(cx));
        div()
            .size_full()
            .px_6()
            .pb_4()
            .flex()
            .flex_col()
            .gap_2()
            .children(session.rules.warnings().iter().cloned().map(ui::notice))
            .children(result)
            .children(stale)
            .child(div().flex_1().min_h(px(0.)).child(body))
            .into_any_element()
    }

    // --- the run ---

    /// The loading screen of a cleanup run: the three steps, one bar and what the step in
    /// progress is doing. It replaces the whole Junk Inspector until the list is back.
    fn run_panel(&self, session: &Session, run: Run, cx: &mut Context<Self>) -> AnyElement {
        let step = run.step;
        let removal = self
            .removal
            .as_ref()
            .and_then(|slot| slot.lock().unwrap().clone());
        let bar = progress::bar(step, removal.as_ref());
        let title = match &session.stage {
            Stage::Removing {
                disposal: Disposal::Delete,
                count,
            } => format!("Deleting {} permanently…", format::items(*count)),
            Stage::Removing {
                disposal: Disposal::Trash,
                count,
            } => format!("Moving {} to the Trash…", format::items(*count)),
            Stage::Updating => "Updating the scan…".to_string(),
            Stage::FindingJunk { rescanned: false } => {
                "Finding junk in the updated scan…".to_string()
            }
            Stage::FindingJunk { rescanned: true } => "Finding junk in the new scan…".to_string(),
            _ => "Rescanning…".to_string(),
        };
        // Beside the bar: the count of a removal and its percentage; no number otherwise.
        let status = match step {
            Step::Removing => progress::removal_text(removal.as_ref()),
            Step::UpdatingScan => {
                "Taking the removed items out of the scan; the disk is not scanned again"
                    .to_string()
            }
            Step::Rescanning => "Scanning: the total is not known until it ends".to_string(),
            Step::FindingJunk if run.can_stop => {
                "Matching the rules against the new scan".to_string()
            }
            Step::FindingJunk => "Matching the rules against the updated scan".to_string(),
        };
        let percent = match bar {
            Bar::Determinate(_) => bar.percent().map(|percent| format!("{percent}%")),
            Bar::Indeterminate => None,
        };
        let lines: Vec<Div> = match (step, &self.running) {
            (Step::Removing, _) => {
                let current = removal.and_then(|p| p.current).map_or_else(
                    || "…".to_string(),
                    |path| progress::path_text(&path, &session.home, progress::PATH_CHARS),
                );
                vec![ui::labelled_line("Current item", current)]
            }
            (Step::Rescanning, Some(running)) => self.scan_lines(running),
            _ => Vec::new(),
        };
        let footer = match step {
            Step::Removing => div().text_color(rgb(ui::TEXT_SECONDARY)).child(
                "A removal cannot be cancelled. Scanning, rule changes and closing the window wait until it has finished.",
            ),
            // Nothing to stop: the scan is updated in memory.
            _ if !run.can_stop => div().text_color(rgb(ui::TEXT_SECONDARY)).child(
                "The removal is done. The list comes back as soon as the scan is updated.",
            ),
            _ => div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    ui::button("stop-rescan", "Stop rescan", Button::Secondary, true)
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_scan(cx))),
                )
                .child(div().text_color(rgb(ui::TEXT_SECONDARY)).child(
                    "The removal is done. Stopping only skips the rescan: the list stays out of date until the next scan.",
                )),
        };
        div()
            .size_full()
            .px_6()
            .flex()
            .flex_col()
            .justify_center()
            .child(
                div()
                    .w_full()
                    .max_w(px(RUN_PANEL_WIDTH))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(div().text_xl().child(title))
                    .child(ui::step_indicator(run))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(ui::progress_bar("run-bar", bar))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_4()
                                    .child(status)
                                    .children(percent),
                            ),
                    )
                    .child(div().flex().flex_col().gap_2().children(lines))
                    .child(footer),
            )
            .into_any_element()
    }

    // --- confirm dialog ---

    /// The confirm dialog, while the session has it open. Laid over the whole window by the
    /// root; its two run buttons are the only way a real run starts.
    pub(crate) fn confirm_dialog(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let session = self.session.as_ref().filter(|s| s.is_confirming())?;
        let text = format::confirm_text(session.would_remove(), session.warnings());
        let mut body = vec![div().child(text.body).into_any_element()];
        body.extend(text.warnings.into_iter().map(|line| {
            div()
                .text_color(rgb(ui::WARNING))
                .child(format!("Warning: {line}"))
                .into_any_element()
        }));
        body.push(
            div()
                .text_color(rgb(ui::TEXT_SECONDARY))
                .child(text.trash_hint)
                .into_any_element(),
        );
        let actions =
            vec![
                ui::button(
                    "confirm-cancel",
                    format::CONFIRM_CANCEL,
                    Button::Secondary,
                    true,
                )
                .on_click(cx.listener(|this, _, _, cx| this.close_confirm(cx))),
                ui::button(
                    "confirm-trash",
                    format::CONFIRM_TRASH,
                    Button::Secondary,
                    true,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.start_cleanup(RunMode::Real(Disposal::Trash), cx)
                })),
                ui::button(
                    "confirm-delete",
                    format::CONFIRM_DELETE,
                    Button::Danger,
                    true,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.start_cleanup(RunMode::Real(Disposal::Delete), cx)
                })),
            ];
        Some(ui::modal("confirm-dialog", text.title, body, actions))
    }

    // --- result notice ---

    /// What the last cleanup did, above the candidate list until it is dismissed.
    fn result_notice(&self, run: &CleanupRun, cx: &mut Context<Self>) -> Div {
        let notice = format::result_notice(run);
        let problems = notice.problems.map(|problems| {
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(div().text_color(rgb(ui::WARNING)).child(problems))
                .child(
                    ui::button("result-details", "Details", Button::Secondary, true).on_click(
                        cx.listener(|this, _, _, cx| {
                            if let Some(session) = &mut this.session {
                                session.open_details();
                            }
                            cx.notify();
                        }),
                    ),
                )
        });
        div()
            .flex_none()
            .px_3()
            .py_2()
            .rounded_md()
            .bg(rgb(ui::SURFACE))
            .border_1()
            .border_color(rgb(ui::BORDER_STRONG))
            .flex()
            .items_start()
            .justify_between()
            .gap_4()
            .child(
                div()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(notice.headline)
                    .children(problems)
                    .children(
                        notice
                            .lines
                            .into_iter()
                            .map(|line| div().text_color(rgb(ui::TEXT_SECONDARY)).child(line)),
                    ),
            )
            .child(
                ui::button("result-dismiss", "Dismiss", Button::Secondary, true).on_click(
                    cx.listener(|this, _, _, cx| {
                        if let Some(session) = &mut this.session {
                            session.dismiss_notice();
                        }
                        cx.notify();
                    }),
                ),
            )
    }

    /// The scan on screen is from before the last cleanup: nothing can be cleaned from it.
    fn stale_bar(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_3()
            .child(
                ui::button("stale-rescan", "Rescan", Button::Primary, true).on_click(
                    cx.listener(|this, _, _, cx| {
                        let root = this.root.clone();
                        this.start_scan(root, cx);
                    }),
                ),
            )
            .child(div().text_color(rgb(ui::WARNING)).child(
                "This list is out of date: it is from the scan before the cleanup. Rescan before cleaning again.",
            ))
    }

    // --- list ---

    fn candidate_list(&self, session: &Session, cx: &mut Context<Self>) -> Div {
        if session.candidates.is_empty() {
            return ui::empty_state("No junk candidates were found in this scan.");
        }
        let (count, bytes) = session.selection_total();
        let can_review = count > 0 && !session.is_stale();
        let visible = quick_select::visible(session).len();
        let hidden = quick_select::hidden_selected(session);
        let totals = session.risk_totals().map(|(risk, count, bytes)| {
            div()
                .flex()
                .gap_1()
                .child(
                    div()
                        .text_color(ui::risk_color(risk))
                        .child(risk_label(risk)),
                )
                .child(
                    div()
                        .text_color(rgb(ui::TEXT_SECONDARY))
                        .child(format!("{count} · {}", human(bytes))),
                )
        });

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.quick_bar(session, count > 0, cx))
            .child(
                div()
                    .h(px(24.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().w(px(CHECK_WIDTH)).flex_none())
                    .child(
                        head("RECLAIMABLE")
                            .w(px(RECLAIMABLE_WIDTH))
                            .flex_none()
                            .flex()
                            .justify_end(),
                    )
                    .child(head("RISK").w(px(RISK_WIDTH)).flex_none())
                    .child(head("RULE").w(px(RULE_WIDTH)).flex_none())
                    .child(head("PATH").flex_1().min_w(px(0.))),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .when(visible == 0, |d| {
                        d.child(
                            div()
                                .px_2()
                                .text_color(rgb(ui::TEXT_SECONDARY))
                                .child("No candidates match the reclaimable size and rule filters."),
                        )
                    })
                    .child(
                        uniform_list(
                            "junk-rows",
                            visible,
                            cx.processor(|this, range: Range<usize>, _, cx| {
                                this.junk_rows(range, cx)
                            }),
                        )
                        .h_full(),
                    ),
            )
            .child(self.detail_panel(session, cx))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_4()
                            .child(
                                div()
                                    .text_color(rgb(ui::TEXT_SECONDARY))
                                    .child("Reclaimable by risk"),
                            )
                            .children(totals),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_3()
                            .when(hidden > 0, |d| {
                                d.child(div().text_color(rgb(ui::WARNING)).child(format!(
                                    "{hidden} selected {} hidden by filters",
                                    if hidden == 1 { "item" } else { "items" }
                                )))
                            })
                            .child(format!("{count} selected · {} reclaimable", human(bytes)))
                            .child(
                                ui::button("review", REVIEW, Button::Primary, can_review).when(
                                    can_review,
                                    |b| {
                                        b.on_click(
                                            cx.listener(|this, _, _, cx| this.review_cleanup(cx)),
                                        )
                                    },
                                ),
                            ),
                    ),
            )
    }

    /// Three rows: the risk quick-select chips with Clear; the size steps with the "cannot be
    /// regenerated" switch; the rule chips. Together they are the session's one filter, and a
    /// risk chip covers only the rows that filter shows.
    fn quick_bar(&self, session: &Session, any_selected: bool, cx: &mut Context<Self>) -> Div {
        let chip_box = || {
            div()
                .flex_none()
                .px_2()
                .py_1()
                .flex()
                .items_center()
                .gap_2()
                .rounded_md()
                .border_1()
                .border_color(rgb(ui::BORDER))
        };
        let chip = || {
            chip_box()
                .cursor_pointer()
                .hover(|style| style.bg(rgb(ui::SURFACE_HOVER)))
        };
        let label = |text: &'static str| {
            div()
                .flex_none()
                .py_1()
                .text_color(rgb(ui::TEXT_SECONDARY))
                .child(text)
        };
        let risks = quick_select::chips(session)
            .into_iter()
            .enumerate()
            .map(|(n, chip_data)| {
                let risk = chip_data.risk;
                if chip_data.disabled() {
                    // Nothing of this risk in the rows shown: kept in place, not clickable.
                    return chip_box()
                        .id(("risk-chip", n))
                        .text_color(rgb(ui::TEXT_DISABLED))
                        .child(
                            div()
                                .size(px(16.))
                                .flex_none()
                                .rounded_sm()
                                .border_1()
                                .border_color(rgb(ui::BORDER)),
                        )
                        .child(risk_label(risk))
                        .child("0 items");
                }
                // Same box as the row checkbox: empty, a bar for some, filled for all.
                let mark = div()
                    .size(px(16.))
                    .flex_none()
                    .rounded_sm()
                    .border_1()
                    .border_color(rgb(ui::BORDER_STRONG))
                    .flex()
                    .items_center()
                    .justify_center();
                let (mark, state) = match chip_data.state {
                    ChipState::None => (mark, "none selected"),
                    ChipState::Some => (
                        mark.child(div().w(px(8.)).h(px(2.)).bg(rgb(ui::TEXT))),
                        "some selected",
                    ),
                    ChipState::All => (
                        mark.bg(rgb(ui::ACCENT))
                            .border_color(rgb(ui::ACCENT))
                            .child(div().size(px(6.)).rounded_sm().bg(rgb(ui::ON_ACCENT))),
                        "all selected",
                    ),
                };
                chip()
                    .id(("risk-chip", n))
                    .child(mark)
                    .child(
                        div()
                            .text_color(ui::risk_color(risk))
                            .child(risk_label(risk)),
                    )
                    .child(div().text_color(rgb(ui::TEXT_SECONDARY)).child(format!(
                        "{} {} · {} reclaimable · {state}",
                        chip_data.count,
                        if chip_data.count == 1 {
                            "item"
                        } else {
                            "items"
                        },
                        human(chip_data.bytes)
                    )))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(session) = &mut this.session {
                            for ix in quick_select::chip_toggles(session, risk) {
                                session.toggle(ix);
                            }
                        }
                        cx.notify();
                    }))
            });
        // An option chip: the one in use carries the mark and the tint.
        let option = |active: bool| {
            chip()
                .when(active, |d| {
                    d.bg(ui::selected())
                        .border_color(rgb(ui::ACCENT))
                        .child(active_mark())
                })
                .when(!active, |d| d.text_color(rgb(ui::TEXT_SECONDARY)))
        };
        let min_size = session.filter().min_size;
        let sizes = SIZE_STEPS.into_iter().enumerate().map(|(n, step)| {
            option(min_size == step)
                .id(("size-filter", n))
                .child(quick_select::size_label(step))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(session) = &mut this.session {
                        session.set_min_size(step);
                    }
                    cx.notify();
                }))
        });
        let include = session.filter().include_not_regenerable;
        let include_switch = chip()
            .id("include-not-regenerable")
            .child(
                div()
                    .size(px(16.))
                    .flex_none()
                    .rounded_sm()
                    .border_1()
                    .border_color(rgb(ui::BORDER_STRONG))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(include, |d| {
                        d.bg(rgb(ui::ACCENT))
                            .border_color(rgb(ui::ACCENT))
                            .child(div().size(px(6.)).rounded_sm().bg(rgb(ui::ON_ACCENT)))
                    }),
            )
            .child(INCLUDE_NOT_REGENERABLE)
            .child(div().text_color(rgb(ui::TEXT_SECONDARY)).child(if include {
                "· On"
            } else {
                "· Off"
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(session) = &mut this.session {
                    session.set_include_not_regenerable(!include);
                }
                cx.notify();
            }));
        let all_rules = option(session.filter().rules.is_empty())
            .id("rule-filter-all")
            .child("All rules")
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(session) = &mut this.session {
                    session.clear_rule_filter();
                }
                cx.notify();
            }));
        let rules = quick_select::rule_chips(session)
            .into_iter()
            .enumerate()
            .map(|(n, rule)| {
                let id = rule.id.clone();
                option(rule.active)
                    .id(("rule-filter", n))
                    .child(rule.id)
                    .child(
                        div()
                            .text_color(rgb(ui::TEXT_SECONDARY))
                            .child(rule.count.to_string()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(session) = &mut this.session {
                            session.toggle_rule(&id);
                        }
                        cx.notify();
                    }))
            });
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(label("Select"))
                    .children(risks)
                    .child(
                        ui::button("clear-selection", "Clear", Button::Secondary, any_selected)
                            .when(any_selected, |b| {
                                b.on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(session) = &mut this.session {
                                        for ix in quick_select::clear_toggles(session) {
                                            session.toggle(ix);
                                        }
                                    }
                                    cx.notify();
                                }))
                            }),
                    )
                    .child(label("Select applies to the rows shown")),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(label("Reclaimable"))
                            .children(sizes),
                    )
                    .child(include_switch),
            )
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(label("Rules"))
                    .child(
                        div()
                            .id("rule-filter")
                            .flex_1()
                            .min_w(px(0.))
                            .max_h(px(RULE_FILTER_HEIGHT))
                            .overflow_y_scroll()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(all_rules)
                            .children(rules),
                    ),
            )
    }

    fn junk_rows(&self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(session) = &self.session else {
            return Vec::new();
        };
        // `range` counts the rows the filter shows; `ix` stays the candidate's index.
        let visible = quick_select::visible(session);
        range
            .filter_map(|row| visible.get(row).copied())
            .filter_map(|ix| session.candidates.get(ix).map(|candidate| (ix, candidate)))
            .map(|(ix, candidate)| {
                let selectable = session.cleanability(ix).is_ok();
                let checked = session.is_checked(ix);
                let checkbox = div()
                    .id(("check", ix))
                    .size(px(CHECK_WIDTH))
                    .flex_none()
                    .rounded_sm()
                    .border_1()
                    .flex()
                    .items_center()
                    .justify_center();
                let checkbox = if selectable {
                    checkbox
                        .border_color(rgb(ui::BORDER_STRONG))
                        .cursor_pointer()
                        .hover(|style| style.border_color(rgb(ui::TEXT)))
                        .when(checked, |d| {
                            d.bg(rgb(ui::ACCENT))
                                .border_color(rgb(ui::ACCENT))
                                .child(div().size(px(6.)).rounded_sm().bg(rgb(ui::ON_ACCENT)))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(session) = &mut this.session {
                                session.toggle(ix);
                            }
                            this.focused = Some(ix);
                            cx.notify();
                        }))
                } else {
                    // Not checkable; the detail panel states why.
                    checkbox.border_color(rgb(ui::BORDER)).bg(rgb(ui::SURFACE))
                };
                div()
                    .id(("junk-row", ix))
                    // A row is the root of its own layout in `uniform_list`: without this
                    // it is only as wide as its content.
                    .w_full()
                    .h(px(ROW_HEIGHT))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_3()
                    .rounded_sm()
                    .cursor_pointer()
                    .when(self.focused == Some(ix), |d| d.bg(ui::selected()))
                    .hover(|style| style.bg(rgb(ui::SURFACE_HOVER)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.focused = Some(ix);
                        cx.notify();
                    }))
                    .child(checkbox)
                    .child(
                        div()
                            .w(px(RECLAIMABLE_WIDTH))
                            .flex_none()
                            .flex()
                            .justify_end()
                            .child(human(session::bytes_of(candidate))),
                    )
                    .child(
                        div()
                            .w(px(RISK_WIDTH))
                            .flex_none()
                            .text_color(ui::risk_color(candidate.risk))
                            .child(risk_label(candidate.risk)),
                    )
                    .child(
                        div()
                            .w(px(RULE_WIDTH))
                            .flex_none()
                            .truncate()
                            .child(candidate.rule_name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_color(rgb(ui::TEXT_SECONDARY))
                            .child(tilde(&candidate.path, &session.home)),
                    )
                    .into_any_element()
            })
            .collect()
    }

    fn detail_panel(&self, session: &Session, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = div()
            .id("junk-detail")
            .flex_none()
            .h(px(170.))
            .p_3()
            .rounded_md()
            .bg(rgb(ui::SURFACE))
            .border_1()
            .border_color(rgb(ui::BORDER))
            .flex()
            .flex_col()
            .gap_1()
            .overflow_y_scroll();
        let focused = self
            .focused
            .and_then(|ix| session.candidates.get(ix).map(|candidate| (ix, candidate)));
        let Some((index, candidate)) = focused else {
            return panel.child(
                div()
                    .text_color(rgb(ui::TEXT_SECONDARY))
                    .child("Select a row to see why it is listed and what cleaning it would do."),
            );
        };
        // After a cleanup the list is out of date and is not detected again until the rescan.
        let can_ignore = !session.is_stale();
        panel
            .child(div().child(tilde(&candidate.path, &session.home)))
            .children(
                format::size_lines(candidate)
                    .into_iter()
                    .map(|(label, value)| detail_line(label, value)),
            )
            .children(
                candidate
                    .reasons
                    .iter()
                    .map(|reason| detail_line("Why", reason.clone())),
            )
            .child(detail_line("Side effect", candidate.side_effect.clone()))
            .child(detail_line(
                "Regenerable",
                regenerability_text(candidate.regenerability).into(),
            ))
            .child(detail_line(
                "Cleanup",
                strategy_text(candidate.cleanup_strategy),
            ))
            .children(
                not_selectable_text(candidate, session.filter().include_not_regenerable)
                    .map(|reason| detail_line("Not selectable", reason)),
            )
            .child(
                div()
                    .pt_1()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        ui::button("never-clean", "Never clean this", Button::Secondary, can_ignore)
                            .when(can_ignore, |b| {
                                b.on_click(
                                    cx.listener(move |this, _, _, cx| this.never_clean(index, cx)),
                                )
                            }),
                    )
                    .child(div().text_color(rgb(ui::TEXT_SECONDARY)).child(
                        "Adds this path to the ignore list of the rules file. Remove it again in Settings.",
                    )),
            )
    }

    // --- review and result ---

    fn outcome_list(&self, report: &CleanupReport, cx: &mut Context<Self>) -> Div {
        div().flex_1().min_h(px(0.)).child(
            uniform_list(
                "outcome-rows",
                report.results.len(),
                cx.processor(|this, range: Range<usize>, _, _| this.outcome_rows(range)),
            )
            .h_full(),
        )
    }

    fn outcome_rows(&self, range: Range<usize>) -> Vec<AnyElement> {
        let Some((session, report)) = self
            .session
            .as_ref()
            .and_then(|s| s.report().map(|r| (s, r)))
        else {
            return Vec::new();
        };
        range
            .filter_map(|ix| report.results.get(ix))
            .map(|(item, outcome)| {
                let (label, reason) = outcome_parts(outcome);
                let effect = session.side_effect_of(&item.path).unwrap_or("not recorded");
                let second = match reason {
                    Some(reason) => format!("Reason: {reason} · Side effect: {effect}"),
                    None => format!("Side effect: {effect}"),
                };
                // Selected through the opt-in: said in words on the item's own row.
                let irreplaceable = session.is_not_regenerable(&item.path).then(|| {
                    div()
                        .flex_none()
                        .text_color(rgb(ui::WARNING))
                        .child("Cannot be regenerated ·")
                });
                div()
                    .w_full()
                    .h(px(OUTCOME_ROW_HEIGHT))
                    .px_2()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .w(px(100.))
                                    .flex_none()
                                    .text_color(ui::outcome_color(outcome))
                                    .child(label),
                            )
                            .child(
                                div()
                                    .w(px(80.))
                                    .flex_none()
                                    .flex()
                                    .justify_end()
                                    .child(human(item.bytes)),
                            )
                            .child(
                                div()
                                    .w(px(80.))
                                    .flex_none()
                                    .text_color(ui::risk_color(item.risk))
                                    .child(risk_label(item.risk)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .child(tilde(&item.path, &session.home)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .text_xs()
                            .children(irreplaceable)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_color(rgb(ui::TEXT_SECONDARY))
                                    .child(second),
                            ),
                    )
                    .into_any_element()
            })
            .collect()
    }

    /// The dry run of a permanent deletion: what would happen to each item, the warnings,
    /// and the button that opens the confirm dialog. Nothing here removes anything.
    fn review_screen(
        &self,
        session: &Session,
        report: &CleanupReport,
        warnings: Warnings,
        cx: &mut Context<Self>,
    ) -> Div {
        let would = session.would_remove();
        // With the dialog open the screen behind it is covered; its buttons are off as well.
        let idle = !session.is_confirming();
        let can_run = would.items > 0 && idle;
        // A scan that was not taken in this launch: say how old the list is.
        let saved_scan = session.scan.from_saved.then(|| {
            ui::notice(format!(
                "These items come from a saved scan taken {} ({} UTC), not from a scan in this session. Each item is checked against the disk again before it is removed; anything that changed since is skipped.",
                format::ago(session.scan.scanned_at, std::time::SystemTime::now()),
                format::utc(session.scan.scanned_at),
            ))
        });
        let high = warnings.includes_high.then(|| {
            ui::alert(
                ui::DANGER,
                "Warning: High risk items are selected",
                "The rows marked High are not ordinary caches: cleaning them can lose data or break an app. Check each one before you continue.",
            )
        });
        let irreplaceable = (warnings.not_regenerable > 0).then(|| {
            ui::alert(
                ui::WARNING,
                format!(
                    "{} of these items cannot be regenerated",
                    warnings.not_regenerable
                ),
                "Nothing recreates them once they are deleted. They are marked \"Cannot be regenerated\" in the list.",
            )
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_xl().child("Review cleanup"))
            .child(div().text_color(rgb(ui::TEXT_SECONDARY)).child(
                "This was a dry run: nothing has been changed. These are the items and what would happen to each.",
            ))
            .children(saved_scan)
            .children(high)
            .children(irreplaceable)
            .child(self.outcome_list(report, cx))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(format::review_total(would, report.results.len()))
                    .child(
                        div()
                            .flex()
                            .gap_3()
                            .child(
                                ui::button("review-cancel", "Cancel", Button::Secondary, idle)
                                    .when(idle, |b| {
                                        b.on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(session) = &mut this.session {
                                                session.cancel_review();
                                            }
                                            cx.notify();
                                        }))
                                    }),
                            )
                            .child(
                                ui::button(
                                    "review-remove",
                                    format::remove_label(would.items),
                                    Button::Danger,
                                    can_run,
                                )
                                .when(can_run, |b| {
                                    b.on_click(cx.listener(|this, _, window, cx| {
                                        this.open_confirm(window, cx)
                                    }))
                                }),
                            ),
                    ),
            )
    }

    /// The per-item results of the last cleanup. Reached only from the result notice.
    fn details_screen(&self, run: &CleanupRun, cx: &mut Context<Self>) -> Div {
        let notice = format::result_notice(run);
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        ui::button("details-back", "Back", Button::Secondary, true).on_click(
                            cx.listener(|this, _, _, cx| {
                                if let Some(session) = &mut this.session {
                                    session.close_details();
                                }
                                cx.notify();
                            }),
                        ),
                    )
                    .child(div().text_xl().child("Cleanup result")),
            )
            .child(self.outcome_list(&run.report, cx))
            .child(notice.headline)
            .children(
                notice
                    .problems
                    .map(|problems| div().text_color(rgb(ui::WARNING)).child(problems)),
            )
    }
}
