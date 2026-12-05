//! Junk Inspector: candidate list with reasons, the dry-run review, and the result.

use std::ops::Range;

use gpui::{AnyElement, Context, Div, div, prelude::*, px, rgb, uniform_list};
use shift_out_core::model::{CleanupReport, ItemOutcome};
use shift_out_core::platform::Platform;
use shift_out_core::platform::macos::MacOs;

use crate::format::{
    INCLUDE_NOT_REGENERABLE, exclusion_text, human, outcome_parts, regenerability_text, risk_label,
    strategy_text, tilde,
};
use crate::quick_select::{self, ChipState, SIZE_STEPS};
use crate::session::{self, Session, Stage, Warnings};
use crate::settings_view::{edit_error_text, rules_error_panel};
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
/// Two rows of rule chips; more scroll.
const RULE_FILTER_HEIGHT: f32 = 68.0;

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

    /// Handler of the destructive button on the review screen, and of nothing else. The run
    /// itself happens on the thread pool; the session stays in its cleaning stage, which
    /// refuses a second confirm, until the result comes back.
    fn confirm_cleanup(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else {
            return;
        };
        let job = match session.begin_cleanup() {
            Ok(job) => job,
            Err(error) => {
                self.message = Some(error);
                cx.notify();
                return;
            }
        };
        self.message = None;
        let run = cx
            .background_executor()
            .spawn(async move { job.run(&MacOs) });
        cx.spawn(async move |this, cx| {
            let outcome = run.await;
            this.update(cx, |this, cx| {
                if let Some(session) = &mut this.session {
                    session.finish_cleanup(outcome);
                    this.message = session.history_error.clone();
                    this.usage = MacOs.disk_usage(&session.root).ok();
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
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
        let body = match &session.stage {
            Stage::List => self.candidate_list(session, cx),
            Stage::Review {
                report, warnings, ..
            } => self.review_screen(report, *warnings, None, cx),
            Stage::Cleaning {
                report,
                warnings,
                count,
            } => self.review_screen(report, *warnings, Some(*count), cx),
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
            .children(session.rules.warnings().iter().cloned().map(ui::notice))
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
                                .child("No candidates match the size and rule filters."),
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
                                    "{hidden} selected {} hidden by filters",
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
                            .child(label("Size"))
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
                session
                    .cleanability(index)
                    .err()
                    .map(|reason| detail_line("Not selectable", exclusion_text(reason, candidate))),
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

    /// The dry run waiting for the confirm, or, with `cleaning` (the number of items being
    /// moved), the same list while the real run is in progress: nothing on it can be clicked.
    fn review_screen(
        &self,
        report: &CleanupReport,
        warnings: Warnings,
        cleaning: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Div {
        let (would, bytes) = session::tally(report, |o| *o == ItemOutcome::WouldTrash);
        let idle = cleaning.is_none();
        let can_run = would > 0 && idle;
        // A scan that was not taken in this launch: say how old the list is.
        let saved_scan = self.session.as_ref().filter(|s| s.scan.from_saved).map(|s| {
            ui::notice(format!(
                "These items come from a saved scan taken {} ({} UTC), not from a scan in this session. Each item is checked against the disk again before it is moved; anything that changed since is skipped.",
                crate::format::ago(s.scan.scanned_at, std::time::SystemTime::now()),
                crate::format::utc(s.scan.scanned_at),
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
                "Nothing recreates them once the Trash is emptied. They are marked \"Cannot be regenerated\" in the list.",
            )
        });
        let (title, lead) = match cleaning {
            None => (
                "Review cleanup",
                "This was a dry run: nothing has been changed. These are the items and what would happen to each.".to_string(),
            ),
            Some(count) => (
                "Cleaning…",
                format!(
                    "Moving {count} {} to the Trash. Scanning, rule changes and closing the window wait until this has finished.",
                    if count == 1 { "item" } else { "items" }
                ),
            ),
        };
        let confirm_label = match cleaning {
            None => format!("Move {would} items to Trash"),
            Some(count) => format!("Cleaning {count} items…"),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_xl().child(title))
            .child(div().text_color(rgb(ui::TEXT_SECONDARY)).child(lead))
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
                    .child(format!(
                        "{would} of {} items, {}, would be moved to the Trash.",
                        report.results.len(),
                        human(bytes)
                    ))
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
                                    "review-confirm",
                                    confirm_label,
                                    Button::Danger,
                                    can_run,
                                )
                                .when(can_run, |b| {
                                    b.on_click(
                                        cx.listener(|this, _, _, cx| this.confirm_cleanup(cx)),
                                    )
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
