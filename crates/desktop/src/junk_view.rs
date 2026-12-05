//! Junk Inspector: candidate list with reasons, the dry-run review, and the result.

use std::ops::Range;

use gpui::{AnyElement, Context, Div, div, prelude::*, px, rgb, uniform_list};
use shift_out_core::model::{CleanupReport, ItemOutcome};
use shift_out_core::platform::Platform;
use shift_out_core::platform::macos::MacOs;

use crate::format::{human, outcome_parts, regenerability_text, risk_label, strategy_text, tilde};
use crate::quick_select::{self, ChipState, Item, SIZE_FILTERS};
use crate::session::{self, Session, Stage};
use crate::settings_view::rules_error_panel;
use crate::ui::{self, Button};
use crate::{ShiftOut, View};

const ROW_HEIGHT: f32 = 30.0;
const OUTCOME_ROW_HEIGHT: f32 = 46.0;
/// Widths of the fixed columns of the candidate list, shared by its header and its rows.
/// The path column takes what is left.
const CHECK_WIDTH: f32 = 16.0;
const SIZE_WIDTH: f32 = 80.0;
const RISK_WIDTH: f32 = 80.0;
const RULE_WIDTH: f32 = 230.0;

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

    /// Handler of the destructive button on the review screen, and of nothing else.
    fn confirm_cleanup(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.session {
            self.message = session
                .confirm(&MacOs)
                .err()
                .or(session.history_error.clone());
            self.usage = MacOs.disk_usage(&session.root).ok();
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
            self.message = saved.err();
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
        // Fail closed: with a broken rules file there are no candidates and nothing to review.
        if let Some(error) = &session.rules.error {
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
        let body = match &session.stage {
            Stage::List => self.candidate_list(session, cx),
            Stage::Review { report, .. } => self.review_screen(report, cx),
            Stage::Done {
                report,
                available_delta,
            } => self.result_screen(report, *available_delta, cx),
        };
        div()
            .size_full()
            .px_6()
            .pb_4()
            .flex()
            .flex_col()
            .gap_2()
            .children(session.rules.warnings.iter().cloned().map(ui::notice))
            .child(div().flex_1().min_h(px(0.)).child(body))
            .into_any_element()
    }

    // --- list ---

    fn candidate_list(&self, session: &Session, cx: &mut Context<Self>) -> Div {
        if session.candidates.is_empty() {
            return ui::empty_state("No junk candidates were found in this scan.");
        }
        let (count, bytes) = session.selection_total();
        let can_review = count > 0 && !session.is_stale();
        let items = quick_select::items(session);
        let visible = quick_select::visible(&items, self.junk_filter).len();
        let hidden = quick_select::hidden_selected(&items, self.junk_filter);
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
            .child(self.quick_bar(&items, count > 0, cx))
            .child(
                div()
                    .h(px(24.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().w(px(CHECK_WIDTH)).flex_none())
                    .child(
                        head("SIZE")
                            .w(px(SIZE_WIDTH))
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
                                .child("No candidates match this size filter."),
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
                    .child(div().flex().flex_wrap().gap_4().children(totals))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_3()
                            .when(hidden > 0, |d| {
                                d.child(div().text_color(rgb(ui::WARNING)).child(format!(
                                    "{hidden} selected {} hidden by filter",
                                    if hidden == 1 { "item" } else { "items" }
                                )))
                            })
                            .child(format!("{count} selected · {}", human(bytes)))
                            .child(
                                ui::button("review", "Review Cleanup", Button::Primary, can_review)
                                    .when(can_review, |b| {
                                        b.on_click(
                                            cx.listener(|this, _, _, cx| this.review_cleanup(cx)),
                                        )
                                    }),
                            ),
                    ),
            )
    }

    /// Risk quick-select chips and Clear on the left, the size filter on the right. The risk
    /// chips cover only the rows the size filter shows.
    fn quick_bar(&self, items: &[Item], any_selected: bool, cx: &mut Context<Self>) -> Div {
        let chip_box = || {
            div()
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
        let risks = quick_select::chips(items, self.junk_filter)
            .into_iter()
            .enumerate()
            .map(|(n, chip_data)| {
                let risk = chip_data.risk;
                if chip_data.disabled() {
                    // Nothing of this risk at the sizes shown: kept in place, not clickable.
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
                        "{} {} · {} · {state}",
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
                            let items = quick_select::items(session);
                            for ix in quick_select::chip_toggles(&items, risk, this.junk_filter) {
                                session.toggle(ix);
                            }
                        }
                        cx.notify();
                    }))
            });
        let filters = SIZE_FILTERS.into_iter().enumerate().map(|(n, filter)| {
            let active = self.junk_filter == filter;
            chip()
                .id(("size-filter", n))
                .when(active, |d| {
                    d.bg(ui::selected()).border_color(rgb(ui::ACCENT))
                })
                .when(!active, |d| d.text_color(rgb(ui::TEXT_SECONDARY)))
                .child(filter.label())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.junk_filter = filter;
                    cx.notify();
                }))
        });
        div()
            .flex_none()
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
                    .child(div().text_color(rgb(ui::TEXT_SECONDARY)).child("Select"))
                    .children(risks)
                    .child(
                        ui::button("clear-selection", "Clear", Button::Secondary, any_selected)
                            .when(any_selected, |b| {
                                b.on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(session) = &mut this.session {
                                        let items = quick_select::items(session);
                                        for ix in quick_select::clear_toggles(&items) {
                                            session.toggle(ix);
                                        }
                                    }
                                    cx.notify();
                                }))
                            }),
                    )
                    .child(
                        div()
                            .text_color(rgb(ui::TEXT_SECONDARY))
                            .child("Select applies to the sizes shown"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_color(rgb(ui::TEXT_SECONDARY)).child("Size"))
                    .children(filters),
            )
    }

    fn junk_rows(&self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(session) = &self.session else {
            return Vec::new();
        };
        // `range` counts the rows the size filter shows; `ix` stays the candidate's index.
        let visible = quick_select::visible(&quick_select::items(session), self.junk_filter);
        range
            .filter_map(|row| visible.get(row).copied())
            .filter_map(|ix| session.candidates.get(ix).map(|candidate| (ix, candidate)))
            .map(|(ix, candidate)| {
                let selectable = session::blocked(candidate).is_none();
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
                            .w(px(SIZE_WIDTH))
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
                session::blocked(candidate)
                    .map(|reason| detail_line("Not selectable", reason.to_string())),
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
                            .truncate()
                            .text_xs()
                            .text_color(rgb(ui::TEXT_SECONDARY))
                            .child(second),
                    )
                    .into_any_element()
            })
            .collect()
    }

    fn review_screen(&self, report: &CleanupReport, cx: &mut Context<Self>) -> Div {
        let (would, bytes) = session::tally(report, |o| *o == ItemOutcome::WouldTrash);
        let can_run = would > 0;
        // A scan that was not taken in this launch: say how old the list is.
        let saved_scan = self.session.as_ref().filter(|s| s.from_cache).map(|s| {
            ui::notice(format!(
                "These items come from a saved scan taken {} ({} UTC), not from a scan in this session. Each item is checked against the disk again before it is moved; anything that changed since is skipped.",
                crate::format::ago(s.scanned_at, std::time::SystemTime::now()),
                crate::format::utc(s.scanned_at),
            ))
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
            .child(self.outcome_list(report, cx))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(format!(
                        "{would} of {} items, {}, would be moved to the Trash.",
                        report.results.len(),
                        human(bytes)
                    ))
                    .child(
                        div()
                            .flex()
                            .gap_3()
                            .child(ui::button("review-cancel", "Cancel", Button::Secondary, true).on_click(
                                cx.listener(|this, _, _, cx| {
                                    if let Some(session) = &mut this.session {
                                        session.cancel_review();
                                    }
                                    cx.notify();
                                }),
                            ))
                            .child(
                                ui::button(
                                    "review-confirm",
                                    format!("Move {would} items to Trash"),
                                    Button::Danger,
                                    can_run,
                                )
                                .when(can_run, |b| {
                                    b.on_click(cx.listener(|this, _, _, cx| this.confirm_cleanup(cx)))
                                }),
                            ),
                    ),
            )
    }

    fn result_screen(
        &self,
        report: &CleanupReport,
        available_delta: Option<i128>,
        cx: &mut Context<Self>,
    ) -> Div {
        let (trashed, trashed_bytes) = session::tally(report, |o| *o == ItemOutcome::Trashed);
        let (skipped, _) = session::tally(report, |o| matches!(o, ItemOutcome::Skipped(_)));
        let (failed, _) = session::tally(report, |o| matches!(o, ItemOutcome::Failed(_)));
        let (not_executed, _) =
            session::tally(report, |o| matches!(o, ItemOutcome::NotExecuted(_)));
        let observed = available_delta.map(|delta| {
            format!(
                "Observed change in available space: {}{} (an observation, not a guarantee: other processes and snapshots affect it).",
                if delta < 0 { "-" } else { "+" },
                human(delta.unsigned_abs() as u64)
            )
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_xl().child("Cleanup result"))
            .child(self.outcome_list(report, cx))
            .child(format!(
                "Moved to the Trash: {trashed} items, {} · Skipped: {skipped} · Failed: {failed} · Not executed: {not_executed}",
                human(trashed_bytes)
            ))
            .child(div().text_color(rgb(ui::TEXT_SECONDARY)).child(
                "The items are in the Trash. Space is freed only after you empty the Trash.",
            ))
            .children(observed.map(|text| div().text_color(rgb(ui::TEXT_SECONDARY)).child(text)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(ui::button("result-rescan", "Rescan", Button::Primary, true).on_click(
                        cx.listener(|this, _, _, cx| {
                            let root = this.root.clone();
                            this.start_scan(root, cx);
                        }),
                    ))
                    .child(
                        div()
                            .text_color(rgb(ui::TEXT_SECONDARY))
                            .child("This scan is now out of date. Rescan before cleaning again."),
                    ),
            )
    }
}
