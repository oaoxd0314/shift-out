//! Settings: the user's rules file. The risk of each rule, the ignore list, and reloading
//! the file after it was edited by hand.

use std::ops::Range;

use gpui::{AnyElement, Context, Div, div, prelude::*, px, rgb, uniform_list};
use shift_out_core::model::RiskLevel;
use shift_out_core::platform::Platform;
use shift_out_core::platform::macos::MacOs;

use crate::ShiftOut;
use crate::format::{risk_label, tilde};
use crate::rules::{Edit, RISK_CHOICES, Rules};
use crate::ui::{self, Button};

const ROW_HEIGHT: f32 = 46.0;
/// Widths of the fixed columns, shared by the header and every row. The rule column takes
/// what is left: 212 px at the minimum window width.
const EFFECTIVE_WIDTH: f32 = 140.0;
const CHOICE_WIDTH: f32 = 350.0;

/// Shown wherever the rules are blocked: the error itself and what it stops.
pub(crate) fn rules_error_panel(error: &str) -> Div {
    div()
        .flex_none()
        .p_3()
        .rounded_md()
        .bg(rgb(ui::SURFACE))
        .border_1()
        .border_color(rgb(ui::DANGER))
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_color(rgb(ui::DANGER))
                .child("Rules file error: junk detection and cleaning are blocked"),
        )
        .child(error.to_string())
        .child(div().text_color(rgb(ui::TEXT_SECONDARY)).child(
            "Fix the file by hand, then press Reload in Settings. The built-in rules are not used without it.",
        ))
}

/// One line of the rules table, header or row. A row is the root of its own layout inside
/// `uniform_list`, where a flex container takes the width of its content unless told
/// otherwise: hence the explicit full width.
fn columns(rule: Div, effective: Div, choice: Div) -> Div {
    div()
        .w_full()
        .px_2()
        .flex()
        .items_center()
        .gap_3()
        .child(rule.flex_1().min_w(px(0.)).overflow_hidden())
        .child(effective.w(px(EFFECTIVE_WIDTH)).flex_none())
        .child(choice.w(px(CHOICE_WIDTH)).flex_none())
}

impl ShiftOut {
    /// The rules in effect: those of the scan on screen, or the file as read at launch.
    pub(crate) fn rules(&self) -> &Rules {
        self.session
            .as_ref()
            .map_or(&self.rules, |session| &session.rules)
    }

    /// Saves one change to the rules file and detects again in the scan on screen.
    fn edit_rules(&mut self, edit: Edit, cx: &mut Context<Self>) {
        let saved = match &mut self.session {
            Some(session) => session.edit_rules(&edit),
            None => self.rules.apply(&edit),
        };
        if saved.is_ok() {
            self.focused = None;
        }
        self.message = saved.err();
        cx.notify();
    }

    /// Reads the file again, for edits made by hand, and detects again.
    fn reload_rules(&mut self, cx: &mut Context<Self>) {
        match &mut self.session {
            Some(session) => session.reload_rules(),
            None => self.rules = Rules::load(self.rules.path.clone()),
        }
        self.focused = None;
        self.message = None;
        cx.notify();
    }

    /// A file that does not exist yet is created empty first, so Finder has something to show.
    fn reveal_rules(&mut self, cx: &mut Context<Self>) {
        let rules = self.rules();
        let revealed = rules.ensure_file().and_then(|()| {
            MacOs
                .reveal_in_file_manager(&rules.path)
                .map_err(|err| format!("Could not reveal in Finder: {err}"))
        });
        self.message = revealed.err();
        cx.notify();
    }

    pub(crate) fn settings_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let rules = self.rules();
        let head = |label: &'static str| {
            div()
                .text_xs()
                .text_color(rgb(ui::TEXT_SECONDARY))
                .child(label)
        };
        let file = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .child(
                div()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .child(head("RULES FILE"))
                    .child(div().truncate().child(tilde(&rules.path, &self.home)))
                    .child(div().text_color(rgb(ui::TEXT_SECONDARY)).child(
                        "To add your own [[rule]] entries, edit this file by hand, then press Reload. Changes made here rewrite the file without its comments.",
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap_3()
                    .child(
                        ui::button("rules-reveal", "Reveal in Finder", Button::Secondary, true)
                            .on_click(cx.listener(|this, _, _, cx| this.reveal_rules(cx))),
                    )
                    .child(
                        ui::button("rules-reload", "Reload", Button::Primary, true)
                            .on_click(cx.listener(|this, _, _, cx| this.reload_rules(cx))),
                    ),
            );
        let page = div()
            .size_full()
            .px_6()
            .pb_4()
            .flex()
            .flex_col()
            .gap_2()
            .child(file)
            .children(rules.warnings.iter().cloned().map(ui::notice));
        if let Some(error) = &rules.error {
            return page.child(rules_error_panel(error)).into_any_element();
        }

        let ignores = rules.ignores();
        let ignore_list = if ignores.is_empty() {
            div().px_2().text_color(rgb(ui::TEXT_SECONDARY)).child(
                "Nothing is ignored. \"Never clean this\" in the Junk Inspector adds a path here.",
            )
        } else {
            let rows = ignores.into_iter().enumerate().map(|(n, path)| {
                let label = path.clone();
                div()
                    .h(px(30.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().flex_1().min_w(px(0.)).truncate().child(label))
                    .child(
                        ui::button(("ignore-remove", n), "Remove", Button::Secondary, true)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.edit_rules(Edit::RemoveIgnore(path.clone()), cx)
                            })),
                    )
            });
            div().child(
                div()
                    .id("ignore-list")
                    .max_h(px(124.))
                    .overflow_y_scroll()
                    .children(rows),
            )
        };
        page.child(head("IGNORED PATHS (NEVER LISTED AS CANDIDATES)").pt_2())
            .child(ignore_list.flex_none())
            .child(
                columns(
                    head("RULE"),
                    head("EFFECTIVE"),
                    head("RISK USED FOR THIS RULE"),
                )
                .flex_none()
                .pt_2(),
            )
            .child(
                div().flex_1().min_h(px(0.)).child(
                    uniform_list(
                        "rule-rows",
                        rules.list().len(),
                        cx.processor(|this, range: Range<usize>, _, cx| this.rule_rows(range, cx)),
                    )
                    .h_full(),
                ),
            )
            .into_any_element()
    }

    fn rule_rows(&self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let cx = &*cx;
        let rules = self.rules();
        let list = rules.list();
        let overrides = rules.overrides();
        range
            .filter_map(|ix| list.get(ix).map(|rule| (ix, rule)))
            .map(|(ix, rule)| {
                // What the file says about this rule; `None` is the "Default" option.
                let chosen = overrides
                    .iter()
                    .find(|(id, _)| *id == rule.id)
                    .map(|(_, risk)| *risk);
                let choice = if rule.default_risk == RiskLevel::Protected {
                    div()
                        .text_color(rgb(ui::TEXT_SECONDARY))
                        .child("Protected by default: cannot be changed")
                } else {
                    let options = RISK_CHOICES.into_iter().enumerate().map(|(n, option)| {
                        let chip = div()
                            .id(("risk-choice", ix * RISK_CHOICES.len() + n))
                            .px_2()
                            .py_1()
                            .flex()
                            .items_center()
                            .gap_1()
                            .rounded_md()
                            .border_1();
                        let label = option.map_or("Default", risk_label);
                        if option == chosen {
                            // The option in use: marked with a dot, not only a colour.
                            chip.bg(ui::selected())
                                .border_color(rgb(ui::ACCENT))
                                .child(div().size(px(6.)).rounded_sm().bg(rgb(ui::TEXT)))
                                .child(label)
                        } else {
                            let rule_id = rule.id.clone();
                            chip.border_color(rgb(ui::BORDER))
                                .text_color(rgb(ui::TEXT_SECONDARY))
                                .cursor_pointer()
                                .hover(|style| style.bg(rgb(ui::SURFACE_HOVER)))
                                .child(label)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let rule_id = rule_id.clone();
                                    this.edit_rules(
                                        Edit::Risk {
                                            rule_id,
                                            choice: option,
                                        },
                                        cx,
                                    )
                                }))
                        }
                    });
                    div().flex().gap_1().children(options)
                };
                let name = match rule.user_defined {
                    true => format!("{} · user-defined", rule.name),
                    false => rule.name.clone(),
                };
                let source = if chosen.is_some() {
                    "override"
                } else {
                    "default"
                };
                // Under an override, the second line says what the rule's own risk is.
                let default = chosen.map(|_| {
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(rgb(ui::TEXT_SECONDARY))
                        .child(format!("default {}", risk_label(rule.default_risk)))
                });
                columns(
                    div()
                        .flex()
                        .flex_col()
                        .child(div().truncate().child(name))
                        .child(
                            div()
                                .truncate()
                                .text_xs()
                                .text_color(rgb(ui::TEXT_SECONDARY))
                                .child(rule.id.clone()),
                        ),
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex()
                                .gap_1()
                                .child(
                                    div()
                                        .text_color(ui::risk_color(rule.risk))
                                        .child(risk_label(rule.risk)),
                                )
                                .child(
                                    div()
                                        .text_color(rgb(ui::TEXT_SECONDARY))
                                        .child(format!("· {source}")),
                                ),
                        )
                        .children(default),
                    choice,
                )
                .h(px(ROW_HEIGHT))
                .into_any_element()
            })
            .collect()
    }
}
