//! Disk Analyzer: category bar with its toggles, sunburst of the current directory,
//! breadcrumb, and the directory's children as a list.

use std::f64::consts::PI;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, Context, DispatchPhase, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent,
    Path, PathBuilder, Pixels, Point, canvas, div, point, prelude::*, px, relative, rgb,
    uniform_list,
};
use shift_out_core::app::CategorySet;

use crate::explore::{self, DirView, LABEL, RING_BOUNDS};
use crate::format::{human, percent};
use crate::session::Session;
use crate::sunburst::{self, Segment};
use crate::ui::{self, Button};
use crate::{ShiftOut, View};

const CHART_SIZE: f32 = 420.0;
const GAP: f64 = 2.0;
const ROW_HEIGHT: f32 = 30.0;

fn at(center: Point<Pixels>, radius: f64, angle: f64) -> Point<Pixels> {
    let (dx, dy) = sunburst::polar(radius, angle);
    point(center.x + px(dx as f32), center.y + px(dy as f32))
}

/// Annular sector, shrunk by half the gap on every side so neighbours never touch.
fn segment_path(center: Point<Pixels>, segment: &Segment) -> Option<Path<Pixels>> {
    let ring = segment.ring as usize;
    let inner = RING_BOUNDS[ring] + GAP / 2.0;
    let outer = RING_BOUNDS[ring + 1] - GAP / 2.0;
    // A constant-width gap needs a larger angular inset at the smaller radius.
    let (pad_in, pad_out) = (GAP / 2.0 / inner, GAP / 2.0 / outer);
    let span = segment.end - segment.start;
    if span <= 2.0 * pad_in {
        return None;
    }
    let large = |pad: f64| span - 2.0 * pad > PI;
    let radii = |r: f64| point(px(r as f32), px(r as f32));

    let mut path = PathBuilder::fill();
    path.move_to(at(center, outer, segment.start + pad_out));
    path.arc_to(
        radii(outer),
        px(0.),
        large(pad_out),
        true,
        at(center, outer, segment.end - pad_out),
    );
    path.line_to(at(center, inner, segment.end - pad_in));
    path.arc_to(
        radii(inner),
        px(0.),
        large(pad_in),
        false,
        at(center, inner, segment.start + pad_in),
    );
    path.close();
    path.build().ok()
}

fn segment_color(segment: &Segment, hovered: bool) -> Hsla {
    ui::segment_color(segment.group, segment.other, segment.ring, hovered)
}

fn offset(position: Point<Pixels>, center: Point<Pixels>) -> (f64, f64) {
    (
        f64::from(f32::from(position.x - center.x)),
        f64::from(f32::from(position.y - center.y)),
    )
}

impl ShiftOut {
    pub(crate) fn analyzer_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let (Some(session), Some(explorer)) = (&self.session, &self.explorer) else {
            return ui::empty_state(
                "Scan your home folder to see where the space goes. Scanning only reads; nothing is changed.",
            )
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(ui::button("scan-home", "Scan Home", Button::Primary, true).on_click(
                        cx.listener(|this, _, _, cx| {
                            let home = this.home.clone();
                            this.start_scan(home, cx);
                        }),
                    ))
                    .child(
                        ui::button("choose-folder", "Choose Folder…", Button::Secondary, true)
                            .on_click(cx.listener(|this, _, _, cx| this.choose_folder(cx))),
                    ),
            )
            .into_any_element();
        };
        let view = explorer.view();

        let incomplete = (!session.scan.complete).then(|| {
            ui::notice(format!(
                "Scan incomplete: {} directories could not be read. Sizes are a lower bound.",
                session.scan.errors.len()
            ))
        });
        let stale = session.is_stale().then(|| {
            ui::notice(
                "Items were moved to the Trash after this scan. Rescan to see the current state.",
            )
        });

        let trail = explore::breadcrumb(session.tree(), view.dir);
        let last = trail.len() - 1;
        let breadcrumb = div().flex().flex_wrap().items_center().gap_1().children(
            trail.into_iter().enumerate().map(|(i, (dir, name))| {
                let entry = div().id(("crumb", i)).px_1().rounded_sm().child(name);
                let entry = if i == last {
                    entry
                } else {
                    entry
                        .text_color(rgb(ui::TEXT_SECONDARY))
                        .cursor_pointer()
                        .hover(|style| style.text_color(rgb(ui::TEXT)))
                        .on_click(cx.listener(move |this, _, _, cx| this.open_dir(dir, cx)))
                };
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .when(i > 0, |d| {
                        d.child(div().text_color(rgb(ui::TEXT_SECONDARY)).child("\u{203a}"))
                    })
                    .child(entry)
            }),
        );

        // The full name: the chart's centre and the labels on the segments cut long ones.
        let hover_line = match self.highlighted().and_then(|i| view.segments.get(i)) {
            Some(segment) => format!(
                "{} — {} · {}",
                segment.name,
                human(segment.size),
                percent(view.share(segment.size))
            ),
            None => "Hover a segment for its name, size and share. Click a folder to open it."
                .to_string(),
        };

        div()
            .size_full()
            .px_6()
            .pb_4()
            .flex()
            .flex_col()
            .gap_2()
            .children(incomplete)
            .children(stale)
            .child(self.category_bar(session, explorer.included(), cx))
            .child(breadcrumb)
            .child(
                div()
                    .h(px(20.))
                    .truncate()
                    .text_color(rgb(ui::TEXT_SECONDARY))
                    .child(hover_line),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .gap_6()
                    .child(self.chart(view.clone(), cx))
                    .child(self.dir_list(view, cx)),
            )
            .into_any_element()
    }

    /// The segment to highlight and describe: the one under the pointer, or the one of the
    /// list row under the pointer.
    fn highlighted(&self) -> Option<usize> {
        self.hovered.or(self.hovered_row)
    }

    /// The pointer entered or left list row `row`: its first-ring segment is highlighted
    /// while the pointer is over the row.
    fn hover_row(&mut self, row: usize, hovered: bool, cx: &mut Context<Self>) {
        let segment = self
            .explorer
            .as_ref()
            .and_then(|explorer| explorer.view().segment_of_row(row));
        // Leaving a row after the next one was entered must not clear the next one's.
        let next = match hovered {
            true => segment,
            false if self.hovered_row == segment => None,
            false => return,
        };
        if self.hovered_row != next {
            self.hovered_row = next;
            cx.notify();
        }
    }

    /// The one bar for the volume: the scan by category, used space the scan did not see, and
    /// free space (the bar's background). Each category of the legend is a toggle: the chart
    /// and the list count the included categories only. The legend is also the only place
    /// that states the not-covered and free sizes; those two are not toggles.
    fn category_bar(
        &self,
        session: &Session,
        included: CategorySet,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (not_covered, free) = match &self.usage {
            Some(usage) => (session.not_covered(usage), usage.free_bytes),
            None => (0, 0),
        };
        let total = (session.covered() + not_covered + free).max(1) as f32;
        let segment = |bytes: u64, color: u32| {
            div()
                .h_full()
                .flex_none()
                .w(relative(bytes as f32 / total))
                .bg(rgb(color))
        };
        let dot = |color: u32| div().size(px(8.)).flex_none().rounded_full().bg(rgb(color));
        let size = |bytes: u64, color: u32| div().text_color(rgb(color)).child(human(bytes));
        let used = || self.categories.iter().filter(|usage| usage.bytes > 0);

        // An excluded category keeps its place and width in the track's colour, so the
        // other segments do not move.
        let bar = div()
            .h(px(10.))
            .w_full()
            .flex()
            .rounded_sm()
            .overflow_hidden()
            .bg(rgb(ui::TRACK))
            .children(used().map(|usage| {
                let color = match included.contains(usage.category) {
                    true => ui::CATEGORIES[usage.category as usize],
                    false => ui::TRACK,
                };
                segment(usage.bytes, color)
            }))
            .child(segment(not_covered, ui::DATAVIZ_NEUTRAL));

        let legend = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_1()
            .children(used().map(|usage| {
                let category = usage.category;
                // Included or not is the box (checked or empty) and the text, not the
                // colour of the dot.
                let on = included.contains(category);
                let (label, bytes) = match on {
                    true => (ui::TEXT, ui::TEXT_SECONDARY),
                    false => (ui::TEXT_SECONDARY, ui::TEXT_DISABLED),
                };
                div()
                    .id(("category", category as usize))
                    .px_2()
                    .py_1()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(ui::SURFACE_HOVER)))
                    .child(ui::check_box(on))
                    .child(dot(ui::CATEGORIES[category as usize]))
                    .child(div().text_color(rgb(label)).child(category.label()))
                    .child(size(usage.bytes, bytes))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_category(category, cx)))
            }))
            .children(self.usage.iter().flat_map(|usage| {
                let plain = |color: u32, label: &'static str, bytes: u64| {
                    div()
                        .px_2()
                        .py_1()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(dot(color))
                        .child(div().text_color(rgb(ui::TEXT_SECONDARY)).child(label))
                        .child(size(bytes, ui::TEXT_SECONDARY))
                };
                let uncovered = (not_covered > 0).then(|| {
                    plain(
                        ui::DATAVIZ_NEUTRAL,
                        "Not covered by this scan (other folders, unreadable locations, snapshots)",
                        not_covered,
                    )
                });
                uncovered
                    .into_iter()
                    .chain([plain(ui::TRACK, "Free", usage.free_bytes)])
            }))
            .children((!included.is_all()).then(|| self.include_all_button("include-all", cx)));

        div().flex().flex_col().gap_1().child(bar).child(legend)
    }

    fn include_all_button(&self, id: &'static str, cx: &mut Context<Self>) -> impl IntoElement {
        ui::button(id, "Include all", Button::Secondary, true)
            .text_xs()
            .on_click(cx.listener(|this, _, _, cx| this.include_all_categories(cx)))
    }

    fn chart(&self, view: Rc<DirView>, cx: &mut Context<Self>) -> impl IntoElement {
        let frame = div()
            .relative()
            .flex_none()
            .size(px(CHART_SIZE))
            .flex()
            .flex_col()
            .items_center()
            .justify_center();
        if view.nothing_included {
            return frame
                .gap_4()
                .child(
                    div()
                        .text_color(rgb(ui::TEXT_SECONDARY))
                        .child("No category is included"),
                )
                .child(self.include_all_button("include-all-chart", cx));
        }

        let highlighted = self.highlighted();
        let entity = cx.entity();
        // The centre: the directory, or the segment under the pointer.
        let (size, name, share) = match highlighted.and_then(|i| view.segments.get(i)) {
            Some(segment) => (
                segment.size,
                segment.name.clone(),
                Some(format!(
                    "{} of this folder",
                    percent(view.share(segment.size))
                )),
            ),
            None => (view.size, view.title.clone(), None),
        };
        // Only a directory's segment opens on a click.
        let opens = self
            .hovered
            .and_then(|i| view.segments.get(i))
            .is_some_and(|segment| segment.dir.is_some());
        // The names on the segments: boxes placed by the layout, drawn over the canvas.
        // The canvas handles the pointer by position, so the boxes do not get in its way.
        let labels: Vec<_> = view
            .labels
            .iter()
            .map(|label| {
                let (left, top, _, _) = label.rect();
                // The layout keeps `pad` clear around the estimated text; the box takes it
                // on both sides and cuts off text that is wider than estimated.
                let pad = LABEL.pad as f32;
                div()
                    .absolute()
                    .left(px(CHART_SIZE / 2.0 + left as f32 - pad))
                    .top(px(CHART_SIZE / 2.0 + top as f32))
                    .w(px(label.width as f32 + 2.0 * pad))
                    .h(px(label.height as f32))
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(LABEL.font_size as f32))
                    .line_height(px(LABEL.line_height as f32))
                    .text_color(rgb(ui::ON_DATAVIZ))
                    .child(label.text.clone())
            })
            .collect();

        let chart = canvas(
            |_, _, _| {},
            move |bounds: Bounds<Pixels>, _, window, _| {
                let center = bounds.center();
                for (i, segment) in view.segments.iter().enumerate() {
                    if let Some(path) = segment_path(center, segment) {
                        window.paint_path(path, segment_color(segment, highlighted == Some(i)));
                    }
                }
                let (move_view, move_entity) = (view.clone(), entity.clone());
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let (dx, dy) = offset(event.position, center);
                    let hit = sunburst::hit_test(&move_view.segments, &RING_BOUNDS, dx, dy);
                    move_entity.update(cx, |this, cx| {
                        if this.hovered != hit {
                            this.hovered = hit;
                            cx.notify();
                        }
                    });
                });
                // A click only ever navigates; the chart has no destructive action.
                window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                        return;
                    }
                    let (dx, dy) = offset(event.position, center);
                    let target = sunburst::hit_test(&view.segments, &RING_BOUNDS, dx, dy)
                        .and_then(|i| view.segments[i].dir);
                    if let Some(dir) = target {
                        entity.update(cx, |this, cx| {
                            if this.view == View::Analyzer && this.running.is_none() {
                                this.open_dir(dir, cx);
                            }
                        });
                    }
                });
            },
        )
        .absolute()
        .size_full();

        frame
            .when(opens, |d| d.cursor_pointer())
            .child(chart)
            .children(labels)
            .child(
                div()
                    .text_2xl()
                    .font_weight(gpui::FontWeight::BOLD)
                    .child(human(size)),
            )
            .child(
                div()
                    .max_w(px(120.))
                    .truncate()
                    .text_color(rgb(ui::TEXT_SECONDARY))
                    .child(name),
            )
            .children(share.map(|share| {
                div()
                    .text_xs()
                    .text_color(rgb(ui::TEXT_SECONDARY))
                    .child(share)
            }))
    }

    fn dir_list(&self, view: &DirView, cx: &mut Context<Self>) -> impl IntoElement {
        let column = |label: &'static str| {
            div()
                .text_xs()
                .text_color(rgb(ui::TEXT_SECONDARY))
                .child(label)
        };
        div()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_2()
                    .pb_1()
                    .flex()
                    .justify_between()
                    .child(column("NAME"))
                    .child(column("SHARE · SIZE")),
            )
            .child(
                div().flex_1().min_h(px(0.)).child(
                    uniform_list(
                        // Keyed by directory so the scroll position resets on navigation.
                        ("dir-rows", view.dir as usize),
                        view.rows.len(),
                        cx.processor(|this, range: Range<usize>, _, cx| this.dir_rows(range, cx)),
                    )
                    .h_full(),
                ),
            )
    }

    fn dir_rows(&self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(view) = self.explorer.as_ref().map(|explorer| explorer.view()) else {
            return Vec::new();
        };
        // The row of the highlighted first-ring segment.
        let linked = self.highlighted().and_then(|i| view.row_of_segment(i));
        range
            .filter_map(|ix| view.rows.get(ix).map(|row| (ix, row)))
            .map(|(ix, row)| {
                let id = row.id;
                let name = if row.is_dir {
                    format!("{}/", row.name)
                } else {
                    row.name.clone()
                };
                div()
                    .id(("dir-row", ix))
                    // A row is the root of its own layout in `uniform_list`: without this
                    // it is only as wide as its content, and the bar, size and button sit
                    // right after the name.
                    .w_full()
                    .h(px(ROW_HEIGHT))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_3()
                    .rounded_sm()
                    .when(linked == Some(id), |d| d.bg(rgb(ui::SURFACE_HOVER)))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.hover_row(ix, *hovered, cx)
                    }))
                    // Only a directory opens; a file is inert.
                    .when(row.is_dir, |d| {
                        d.cursor_pointer()
                            .hover(|style| style.bg(rgb(ui::SURFACE_HOVER)))
                            .on_click(cx.listener(move |this, _, _, cx| this.open_dir(id, cx)))
                    })
                    .child(div().flex_1().min_w(px(0.)).truncate().child(name))
                    .child(
                        div()
                            .w(px(64.))
                            .h(px(6.))
                            .flex_none()
                            .rounded_sm()
                            .bg(rgb(ui::TRACK))
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(row.share))
                                    .rounded_sm()
                                    .bg(rgb(ui::ACCENT)),
                            ),
                    )
                    .child(
                        div()
                            .w(px(76.))
                            .flex_none()
                            .flex()
                            .justify_end()
                            .child(human(row.size)),
                    )
                    .child(
                        ui::button(("reveal", ix), "Reveal in Finder", Button::Secondary, true)
                            .text_xs()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.reveal(id, cx);
                            })),
                    )
                    .into_any_element()
            })
            .collect()
    }
}
