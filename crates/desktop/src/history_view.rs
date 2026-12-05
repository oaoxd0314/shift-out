//! History: every recorded cleanup item, newest run first.

use std::ops::Range;

use gpui::{AnyElement, Context, Div, div, prelude::*, px, rgb, uniform_list};

use crate::ShiftOut;
use crate::format::{human, outcome_parts, tilde, utc};
use crate::ui;

fn columns(time: Div, mode: Div, outcome: Div, size: Div, path: Div) -> Div {
    // Full width stated: a row is the root of its own layout in `uniform_list`, where it
    // would otherwise be only as wide as its content.
    div()
        .w_full()
        .h(px(28.))
        .px_2()
        .flex()
        .items_center()
        .gap_3()
        .child(time.w(px(150.)).flex_none())
        .child(mode.w(px(64.)).flex_none())
        .child(outcome.w(px(96.)).flex_none())
        .child(size.w(px(80.)).flex_none().flex().justify_end())
        .child(path.flex_1().min_w(px(0.)).truncate())
}

impl ShiftOut {
    pub(crate) fn history_view(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.history.is_empty() {
            return ui::empty_state(
                "No cleanup runs recorded yet. Dry runs and cleanups appear here.",
            )
            .into_any_element();
        }
        let head = |label: &'static str| {
            div()
                .text_xs()
                .text_color(rgb(ui::TEXT_SECONDARY))
                .child(label)
        };
        div()
            .size_full()
            .px_6()
            .pb_4()
            .flex()
            .flex_col()
            .child(columns(
                head("TIME (UTC)"),
                head("MODE"),
                head("OUTCOME"),
                head("SIZE"),
                head("PATH"),
            ))
            .child(
                div().flex_1().min_h(px(0.)).child(
                    uniform_list(
                        "history-rows",
                        self.history.len(),
                        cx.processor(|this, range: Range<usize>, _, _| this.history_rows(range)),
                    )
                    .h_full(),
                ),
            )
            .into_any_element()
    }

    fn history_rows(&self, range: Range<usize>) -> Vec<AnyElement> {
        range
            .filter_map(|ix| self.history.get(ix))
            .map(|entry| {
                let (label, reason) = outcome_parts(&entry.outcome);
                let path = tilde(&entry.path, &self.home);
                let path = match reason {
                    Some(reason) => format!("{path}  ({reason})"),
                    None => path,
                };
                columns(
                    div()
                        .text_color(rgb(ui::TEXT_SECONDARY))
                        .child(utc(entry.started_at)),
                    div().child(if entry.dry_run { "Dry run" } else { "Cleanup" }),
                    div()
                        .text_color(ui::outcome_color(&entry.outcome))
                        .child(label),
                    div().child(human(entry.bytes)),
                    div().child(path),
                )
                .into_any_element()
            })
            .collect()
    }
}
