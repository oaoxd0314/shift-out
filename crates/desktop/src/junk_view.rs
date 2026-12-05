//! Junk Inspector: candidate list with its toolbar and side panel, the Filters dialog, the
//! dry-run review, the confirm dialog, the loading screen of a run, and the result notice
//! with its details.

use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{
    AnyElement, Context, Div, MouseDownEvent, Stateful, Window, div, prelude::*, px, rgb,
    uniform_list,
};
use shift_out_core::app::CleanupRun;
use shift_out_core::cleaner::RunMode;
use shift_out_core::model::{CleanupReport, Disposal};
use shift_out_core::platform::Platform;
use shift_out_core::platform::macos::MacOs;

use crate::format::{
    self, INCLUDE_NOT_REGENERABLE, SidePanel, human, outcome_parts, risk_label, tilde,
};
use crate::junk_layout::{
    CHECK_WIDTH, COLUMN_GAP, CONTENT_PAD_X, CONTROL_HEIGHT, GAP, JUNK_PAD_BOTTOM,
    LIST_HEADER_HEIGHT, RECLAIMABLE_WIDTH, RISK_WIDTH, ROW_HEIGHT, ROW_PAD_X, RULE_WIDTH,
    SIDE_PANEL_GAP, SIDE_PANEL_WIDTH, SUMMARY_HEIGHT, TEXT_SIZE, fit_path, path_width,
};
use crate::progress::{self, Bar, Run, Step};
use crate::quick_select::{self, Condition, SIZE_STEPS};
use crate::session::{self, CleanupOutcome, Session, Stage, Warnings};
use crate::settings_view::{edit_error_text, rules_error_panel};
use crate::ui::{self, Button};
use crate::{ShiftOut, View};

/// The main action of the candidate list.
const REVIEW: &str = "Review Cleanup";
const OUTCOME_ROW_HEIGHT: f32 = 46.0;
/// Width of the label column of the side panel's "label  value" lines.
const DETAIL_LABEL_WIDTH: f32 = 96.0;
/// Width of the Filters dialog: the seven size steps fit in one row.
const FILTERS_DIALOG_WIDTH: f32 = 620.0;
/// The rule list of the Filters dialog shows ten rows; more scroll.
const RULE_LIST_HEIGHT: f32 = 280.0;
const RULE_ROW_HEIGHT: f32 = 28.0;
/// Widest a rule's name gets in the rule list; its id takes the rest of the row.
const RULE_NAME_WIDTH: f32 = 320.0;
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

/// A "label  value" line of the side panel; a long value wraps in its own column.
fn detail_line(label: &'static str, value: String) -> Div {
    div()
        .flex()
        .gap_3()
        .child(
            div()
                .w(px(DETAIL_LABEL_WIDTH))
                .flex_none()
                .text_color(rgb(ui::TEXT_SECONDARY))
                .child(label),
        )
        .child(div().flex_1().min_w(px(0.)).child(value))
}

/// A block of the side panel for text that needs the whole width: the label, in the colour
/// token `tone`, with the text added underneath by the caller.
fn stacked(label: &'static str, tone: u32) -> Div {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_color(rgb(tone)).child(label))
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
            .px(px(CONTENT_PAD_X))
            .pb(px(JUNK_PAD_BOTTOM))
            .flex()
            .flex_col()
            .gap(px(GAP))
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

    /// The list screen: on the left the toolbar, the row of active filter conditions when
    /// there are any, and the candidate list, which takes all the height that is left; on the
    /// right the side panel about the selected row; the selection total and Review Cleanup
    /// underneath both.
    fn candidate_list(&self, session: &Session, cx: &mut Context<Self>) -> Div {
        if session.candidates.is_empty() {
            return ui::empty_state("No junk candidates were found in this scan.");
        }
        let (count, bytes) = session.selection_total();
        let can_review = count > 0 && !session.is_stale();
        let visible = quick_select::visible(session).len();
        let conditions = quick_select::conditions(session.filter());
        let active = conditions.len();
        let summary = (active > 0).then(|| self.filter_summary(session, conditions, cx));

        let list = div()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .flex_col()
            .gap(px(GAP))
            .child(self.toolbar(session, active, count > 0, cx))
            .children(summary)
            .child(
                div()
                    .flex_none()
                    .h(px(LIST_HEADER_HEIGHT))
                    .px(px(ROW_PAD_X))
                    .flex()
                    .items_center()
                    .gap(px(COLUMN_GAP))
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
                                .px(px(ROW_PAD_X))
                                .text_color(rgb(ui::TEXT_SECONDARY))
                                .child(
                                    "No candidates match the reclaimable size and rule filters.",
                                ),
                        )
                    })
                    .child(
                        uniform_list(
                            "junk-rows",
                            visible,
                            cx.processor(|this, range: Range<usize>, window, cx| {
                                this.junk_rows(range, window, cx)
                            }),
                        )
                        .h_full(),
                    ),
            );

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(GAP))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .gap(px(SIDE_PANEL_GAP))
                    .child(list)
                    .child(self.side_panel(session, cx)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_3()
                    .child(format::selection_text(count, bytes))
                    .child(
                        ui::button("review", REVIEW, Button::Primary, can_review)
                            .when(can_review, |b| {
                                b.on_click(cx.listener(|this, _, _, cx| this.review_cleanup(cx)))
                            }),
                    ),
            )
    }

    /// The risk chips with Clear, which wrap, and the button that opens the Filters dialog.
    /// A chip covers only the rows the session's filter shows; its check box says whether
    /// none, some or all of them are selected.
    fn toolbar(
        &self,
        session: &Session,
        active: usize,
        any_selected: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let frame = || {
            div()
                .flex_none()
                .h(px(CONTROL_HEIGHT))
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .rounded_md()
                .border_1()
                .border_color(rgb(ui::BORDER))
        };
        let risks = quick_select::chips(session)
            .into_iter()
            .enumerate()
            .map(|(n, chip)| {
                let risk = chip.risk;
                let (level, numbers) = format::chip_label(&chip);
                if chip.disabled() {
                    // Nothing of this risk in the rows shown: kept in place, not clickable.
                    return frame()
                        .id(("risk-chip", n))
                        .text_color(rgb(ui::TEXT_DISABLED))
                        .child(ui::check_box_disabled())
                        .child(div().flex().gap_1().child(level).child(numbers));
                }
                frame()
                    .id(("risk-chip", n))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(ui::SURFACE_HOVER)))
                    .child(ui::check_box(format::chip_check(chip.state)))
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .child(div().text_color(ui::risk_color(risk)).child(level))
                            .child(numbers),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(session) = &mut this.session {
                            for ix in quick_select::chip_toggles(session, risk) {
                                session.toggle(ix);
                            }
                        }
                        cx.notify();
                    }))
            });
        let clear =
            ui::text_button("clear-selection", "Clear", any_selected).when(any_selected, |b| {
                b.on_click(cx.listener(|this, _, _, cx| {
                    if let Some(session) = &mut this.session {
                        for ix in quick_select::clear_toggles(session) {
                            session.toggle(ix);
                        }
                    }
                    cx.notify();
                }))
            });
        // With conditions in force the button counts them and takes the accent edge.
        let filters = ui::button(
            "open-filters",
            quick_select::filters_label(active),
            Button::Secondary,
            true,
        )
        .when(active > 0, |b| b.border_color(rgb(ui::ACCENT)))
        .on_click(cx.listener(|this, _, window, cx| this.open_filters(window, cx)));
        div()
            .flex_none()
            .flex()
            .items_start()
            .gap(px(GAP))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(GAP))
                    .children(risks)
                    .child(clear),
            )
            .child(filters)
    }

    /// One removable tag per condition of the filter, then how many checked candidates the
    /// filter hides, and Reset. Shown only while the filter has a condition.
    fn filter_summary(
        &self,
        session: &Session,
        conditions: Vec<Condition>,
        cx: &mut Context<Self>,
    ) -> Div {
        let hidden = quick_select::hidden_selected(session);
        let tags = conditions.into_iter().enumerate().map(|(n, condition)| {
            ui::removable_tag(("filter-tag", n), condition.label()).on_click(cx.listener(
                move |this, _, _, cx| {
                    if let Some(session) = &mut this.session {
                        quick_select::remove(session, &condition);
                    }
                    cx.notify();
                },
            ))
        });
        div()
            .flex_none()
            .h(px(SUMMARY_HEIGHT))
            .flex()
            .items_center()
            .gap(px(GAP))
            .child(
                // One line: more tags than fit scroll sideways.
                div()
                    .id("filter-tags")
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(px(GAP))
                    .overflow_x_scroll()
                    .children(tags),
            )
            .when(hidden > 0, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_color(rgb(ui::WARNING))
                        .child(format::hidden_text(hidden)),
                )
            })
            .child(
                ui::text_button("reset-filters", "Reset", true).on_click(cx.listener(
                    |this, _, _, cx| {
                        if let Some(session) = &mut this.session {
                            quick_select::reset(session);
                        }
                        cx.notify();
                    },
                )),
            )
    }

    fn junk_rows(
        &self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(session) = &self.session else {
            return Vec::new();
        };
        // What the PATH column has room for at this window width.
        let path_width = f64::from(path_width(f32::from(window.viewport_size().width)));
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
                    // Not checkable; the side panel states why.
                    checkbox.border_color(rgb(ui::BORDER)).bg(rgb(ui::SURFACE))
                };
                let path = fit_path(
                    &tilde(&candidate.path, &session.home),
                    path_width,
                    f64::from(TEXT_SIZE),
                );
                div()
                    .id(("junk-row", ix))
                    // A row is the root of its own layout in `uniform_list`: without this
                    // it is only as wide as its content.
                    .w_full()
                    .h(px(ROW_HEIGHT))
                    .px(px(ROW_PAD_X))
                    .flex()
                    .items_center()
                    .gap(px(COLUMN_GAP))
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
                        // Cut in the middle by estimated widths; `truncate` cuts the end of
                        // what is still too wide when drawn.
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_color(rgb(ui::TEXT_SECONDARY))
                            .child(path),
                    )
                    .into_any_element()
            })
            .collect()
    }

    /// Everything about the selected row, beside the list and as high as it; long content
    /// scrolls. Without a selected row it holds one line, at the same width.
    fn side_panel(&self, session: &Session, cx: &mut Context<Self>) -> Stateful<Div> {
        let panel = div()
            .id("junk-side-panel")
            .w(px(SIDE_PANEL_WIDTH))
            .flex_none()
            .h_full()
            .p_3()
            .rounded_md()
            .bg(rgb(ui::SURFACE))
            .border_1()
            .border_color(rgb(ui::BORDER))
            .flex()
            .flex_col()
            .gap_3()
            .overflow_y_scroll();
        let focused = self
            .focused
            .and_then(|ix| session.candidates.get(ix).map(|candidate| (ix, candidate)));
        let content = format::side_panel(
            focused.map(|(_, candidate)| candidate),
            &session.home,
            session.filter().include_not_regenerable,
        );
        let (SidePanel::Candidate(detail), Some((index, candidate))) = (content, focused) else {
            return panel.child(
                div()
                    .text_color(rgb(ui::TEXT_SECONDARY))
                    .child(format::SIDE_PANEL_HINT),
            );
        };
        let detail = *detail;
        let group = || div().flex_none().flex().flex_col().gap_1();
        let sizes = detail.sizes.into_iter().map(|(label, value)| {
            // The sentence about shared files is too long for the value column.
            if label == "Shared" {
                stacked(label, ui::TEXT_SECONDARY).child(value)
            } else {
                detail_line(label, value)
            }
        });
        // After a cleanup the list is out of date and is not detected again until the rescan.
        let can_ignore = !session.is_stale();
        let path = candidate.path.clone();
        panel
            .child(
                group().child(detail.title).child(
                    div()
                        .text_color(ui::risk_color(detail.risk))
                        .child(risk_label(detail.risk)),
                ),
            )
            .child(div().flex_none().child(detail.path))
            .child(group().children(sizes))
            .child(
                stacked("Why", ui::TEXT_SECONDARY)
                    .children(detail.why.into_iter().map(|reason| div().child(reason))),
            )
            .child(stacked("Side effect", ui::TEXT_SECONDARY).child(detail.side_effect))
            .child(
                group()
                    .child(detail_line("Regenerable", detail.regenerable.into()))
                    .child(detail_line("Cleanup", detail.cleanup)),
            )
            .children(
                detail
                    .not_selectable
                    .map(|reason| stacked("Not selectable", ui::WARNING).child(reason)),
            )
            .child(
                div()
                    .flex_none()
                    .pt_1()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_2()
                    .child(
                        ui::button("reveal-candidate", "Reveal in Finder", Button::Secondary, true)
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.reveal_path(&path, cx)),
                            ),
                    )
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

    // --- filters dialog ---

    /// Whether the Filters dialog may be open: only over the candidate list, so not during a
    /// scan or a cleanup run, and not over the review or its confirm dialog.
    pub(crate) fn can_filter(&self) -> bool {
        self.view == View::Junk
            && self.running.is_none()
            && self.loading.is_none()
            && self.session.as_ref().is_some_and(|session| {
                session.stage == Stage::List
                    && session.rules.blocked().is_none()
                    && !session.candidates.is_empty()
            })
    }

    fn open_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_filter() {
            self.filters_open = true;
            // Escape is a key event: it goes to whatever has the focus.
            window.focus(&self.focus);
            cx.notify();
        }
    }

    /// Done, Escape and a press outside the dialog. Nothing is undone: every change in the
    /// dialog has already been applied.
    pub(crate) fn close_filters(&mut self, cx: &mut Context<Self>) {
        if self.filters_open {
            self.filters_open = false;
            cx.notify();
        }
    }

    /// The Filters dialog, while it is open: the size step, the rule filter and the opt-in
    /// for items that cannot be regenerated. Together they are the session's one filter.
    /// Every change applies at once to the list behind it; there is nothing to confirm.
    pub(crate) fn filters_dialog(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if !self.filters_open || !self.can_filter() {
            return None;
        }
        let session = self.session.as_ref()?;
        let filter = session.filter();
        let label = |text: &'static str| div().text_color(rgb(ui::TEXT_SECONDARY)).child(text);
        let section = || div().flex().flex_col().gap_2();

        // One size step is in use: it carries the mark and the tint.
        let min_size = filter.min_size;
        let sizes = SIZE_STEPS.into_iter().enumerate().map(|(n, step)| {
            let active = min_size == step;
            div()
                .id(("size-filter", n))
                .flex_none()
                .px_2()
                .py_1()
                .flex()
                .items_center()
                .gap_2()
                .rounded_md()
                .border_1()
                .border_color(rgb(ui::BORDER))
                .cursor_pointer()
                .hover(|style| style.bg(rgb(ui::SURFACE_HOVER)))
                .when(active, |d| {
                    d.bg(ui::selected())
                        .border_color(rgb(ui::ACCENT))
                        .child(active_mark())
                })
                .when(!active, |d| d.text_color(rgb(ui::TEXT_SECONDARY)))
                .child(quick_select::size_label(step))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(session) = &mut this.session {
                        session.set_min_size(step);
                    }
                    cx.notify();
                }))
        });

        let rule_row = || {
            div()
                .flex_none()
                .h(px(RULE_ROW_HEIGHT))
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .cursor_pointer()
                .hover(|style| style.bg(rgb(ui::SURFACE_HOVER)))
        };
        let all_rules = rule_row()
            .id("rule-filter-all")
            .child(ui::check_box(filter.rules.is_empty()))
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
                let name = session
                    .candidates
                    .iter()
                    .find(|candidate| candidate.rule_id == rule.id)
                    .map(|candidate| candidate.rule_name.clone())
                    .unwrap_or_default();
                let id = rule.id.clone();
                rule_row()
                    .id(("rule-filter", n))
                    .child(ui::check_box(rule.active))
                    .child(
                        div()
                            .flex_none()
                            .max_w(px(RULE_NAME_WIDTH))
                            .truncate()
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_color(rgb(ui::TEXT_SECONDARY))
                            .child(rule.id),
                    )
                    .child(
                        div()
                            .flex_none()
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

        // The session takes the opt-in only while the list is current.
        let include = filter.include_not_regenerable;
        let can_include = !session.is_stale();
        let include_row = div()
            .id("include-not-regenerable")
            .px_2()
            .py_1()
            .flex()
            .items_center()
            .gap_2()
            .rounded_md()
            .border_1()
            .border_color(rgb(ui::BORDER));
        let include_row = if can_include {
            include_row
                .cursor_pointer()
                .hover(|style| style.bg(rgb(ui::SURFACE_HOVER)))
                .child(ui::check_box(include))
                .child(INCLUDE_NOT_REGENERABLE)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(session) = &mut this.session {
                        session.set_include_not_regenerable(!include);
                    }
                    cx.notify();
                }))
        } else {
            include_row
                .text_color(rgb(ui::TEXT_DISABLED))
                .child(ui::check_box_disabled())
                .child(INCLUDE_NOT_REGENERABLE)
        };

        let body = vec![
            section()
                .child(label("Reclaimable size"))
                .child(div().flex().flex_wrap().gap_2().children(sizes))
                .into_any_element(),
            section()
                .child(label("Rules"))
                .child(
                    div()
                        .id("filter-rules")
                        .max_h(px(RULE_LIST_HEIGHT))
                        .overflow_y_scroll()
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(ui::BORDER))
                        .flex()
                        .flex_col()
                        .child(all_rules)
                        .children(rules),
                )
                .into_any_element(),
            section()
                .child(include_row)
                .child(label(
                    "While it is off these items cannot be checked, and Low, Medium and High leave them out. Turning it on checks nothing; turning it off unchecks them.",
                ))
                .into_any_element(),
            div()
                .text_xs()
                .text_color(rgb(ui::TEXT_SECONDARY))
                .child(
                    "Low, Medium and High select only among the rows these filters show. Checked rows that a filter hides stay selected.",
                )
                .into_any_element(),
        ];
        let any = !quick_select::conditions(filter).is_empty();
        let actions = vec![
            ui::button("filters-reset", "Reset", Button::Secondary, any).when(any, |b| {
                b.on_click(cx.listener(|this, _, _, cx| {
                    if let Some(session) = &mut this.session {
                        quick_select::reset(session);
                    }
                    cx.notify();
                }))
            }),
            ui::button("filters-done", "Done", Button::Primary, true)
                .on_click(cx.listener(|this, _, _, cx| this.close_filters(cx))),
        ];
        Some(ui::dismissible_modal(
            "filters-dialog",
            "Filters",
            body,
            actions,
            FILTERS_DIALOG_WIDTH,
            cx.listener(|this, _: &MouseDownEvent, _, cx| this.close_filters(cx)),
        ))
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
