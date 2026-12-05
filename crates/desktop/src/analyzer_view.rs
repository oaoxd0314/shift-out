//! Disk Analyzer: category bar, sunburst of the current directory, breadcrumb, and its
//! children as a list.

use std::f64::consts::PI;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, Context, DispatchPhase, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent,
    Path, PathBuilder, Pixels, Point, canvas, div, point, prelude::*, px, relative, rgb,
    uniform_list,
};

use crate::categories::{Category, Usage};
use crate::explore::{self, DirView};
use crate::format::{human, tilde};
use crate::session::Session;
use crate::sunburst::{self, Segment};
use crate::ui::{self, Button};
use crate::{ShiftOut, View};

/// Ring boundaries in pixels from the centre: hole, then the outer edge of each ring.
const RING_BOUNDS: [f64; explore::RINGS as usize + 1] = [72.0, 122.0, 166.0, 205.0];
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
        let (Some(session), Some(view)) = (&self.session, &self.dir_view) else {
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

        let incomplete = (!session.result.complete).then(|| {
            ui::notice(format!(
                "Scan incomplete: {} directories could not be read. Sizes are a lower bound.",
                session.result.errors.len()
            ))
        });
        let stale = session.is_stale().then(|| {
            ui::notice(
                "Items were moved to the Trash after this scan. Rescan to see the current state.",
            )
        });
        let not_covered = self.usage.map(|usage| {
            div().text_color(rgb(ui::TEXT_SECONDARY)).child(format!(
                "Not covered by this scan: {} (other folders, unreadable locations, snapshots)",
                human(session.not_covered(&usage))
            ))
        });

        let trail = explore::breadcrumb(session.tree(), view.dir);
        let last = trail.len() - 1;
        let breadcrumb = div().flex().flex_wrap().items_center().gap_1().children(
            trail.into_iter().enumerate().map(|(i, (id, name))| {
                let entry = div().id(("crumb", i)).px_1().rounded_sm().child(name);
                let entry = if i == last {
                    entry
                } else {
                    entry
                        .text_color(rgb(ui::TEXT_SECONDARY))
                        .cursor_pointer()
                        .hover(|style| style.text_color(rgb(ui::TEXT)))
                        .on_click(cx.listener(move |this, _, _, cx| this.open_dir(id, cx)))
                };
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .when(i > 0, |d| {
                        d.child(div().text_color(rgb(ui::TEXT_SECONDARY)).child("/"))
                    })
                    .child(entry)
            }),
        );

        let hover_line = match self.hovered.and_then(|i| view.segments.get(i)) {
            Some(segment) => format!("{} — {}", segment.name, human(segment.size)),
            None => "Hover a segment for its size. Click a folder to open it.".to_string(),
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
            .child(self.category_bar(session, cx))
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
                    .child(
                        match self.category.and_then(|c| self.categories.get(c as usize)) {
                            Some(usage) => self.category_folders(usage, cx).into_any_element(),
                            None => self.dir_list(view, cx).into_any_element(),
                        },
                    ),
            )
            .children(not_covered)
            .into_any_element()
    }

    /// One bar for the volume: the scan by category, used space the scan did not see, and
    /// free space (the bar's background). The legend items select a category.
    fn category_bar(&self, session: &Session, cx: &mut Context<Self>) -> impl IntoElement {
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
        let size = |bytes: u64| {
            div()
                .text_color(rgb(ui::TEXT_SECONDARY))
                .child(human(bytes))
        };
        let used = || self.categories.iter().filter(|usage| usage.bytes > 0);

        let bar = div()
            .h(px(10.))
            .w_full()
            .flex()
            .rounded_sm()
            .overflow_hidden()
            .bg(rgb(ui::TRACK))
            .children(
                used().map(|usage| segment(usage.bytes, ui::CATEGORIES[usage.category as usize])),
            )
            .child(segment(not_covered, ui::DATAVIZ_NEUTRAL));

        let legend = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_1()
            .children(used().map(|usage| {
                let category = usage.category;
                div()
                    .id(("category", category as usize))
                    .px_2()
                    .py_1()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_md()
                    .cursor_pointer()
                    .when(self.category == Some(category), |d| d.bg(ui::selected()))
                    .hover(|style| style.bg(rgb(ui::SURFACE_HOVER)))
                    .child(dot(ui::CATEGORIES[category as usize]))
                    .child(category.label())
                    .child(size(usage.bytes))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.category = (this.category != Some(category)).then_some(category);
                        cx.notify();
                    }))
            }))
            .children(self.usage.map(|usage| {
                let plain = |color: u32, label: &'static str, bytes: u64| {
                    div()
                        .px_2()
                        .py_1()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(dot(color))
                        .child(div().text_color(rgb(ui::TEXT_SECONDARY)).child(label))
                        .child(size(bytes))
                };
                div()
                    .flex()
                    .when(not_covered > 0, |d| {
                        d.child(plain(
                            ui::DATAVIZ_NEUTRAL,
                            "Not covered by this scan",
                            not_covered,
                        ))
                    })
                    .child(plain(ui::TRACK, "Free", usage.free_bytes))
            }));

        div().flex().flex_col().gap_1().child(bar).child(legend)
    }

    /// The folders that make up the selected category. A click only navigates.
    fn category_folders(&self, usage: &Usage, cx: &mut Context<Self>) -> impl IntoElement {
        let category: Category = usage.category;
        let hint = if usage.folders.is_empty() {
            "No whole folder of this scan is in this category."
        } else {
            "Largest folders. Click one to open it."
        };
        div()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .px_2()
                    .pb_1()
                    .flex()
                    .justify_between()
                    .gap_3()
                    .child(format!("{} · {}", category.label(), human(usage.bytes)))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(ui::TEXT_SECONDARY))
                            .child(hint),
                    ),
            )
            .children(usage.folders.iter().enumerate().map(|(ix, folder)| {
                let id = folder.id;
                div()
                    .id(("category-folder", ix))
                    .h(px(ROW_HEIGHT))
                    .flex_none()
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_3()
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(ui::SURFACE_HOVER)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.category = None;
                        this.open_dir(id, cx);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .child(tilde(&folder.path, &self.home)),
                    )
                    .child(div().flex_none().child(human(folder.bytes)))
            }))
    }

    fn chart(&self, view: Rc<DirView>, cx: &mut Context<Self>) -> impl IntoElement {
        let hovered = self.hovered;
        let entity = cx.entity();
        let name = self
            .session
            .as_ref()
            .map(|session| explore::name_of(session.tree(), view.dir))
            .unwrap_or_default();
        let size = view.size;

        let chart = canvas(
            |_, _, _| {},
            move |bounds: Bounds<Pixels>, _, window, _| {
                let center = bounds.center();
                for (i, segment) in view.segments.iter().enumerate() {
                    if let Some(path) = segment_path(center, segment) {
                        window.paint_path(path, segment_color(segment, hovered == Some(i)));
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

        div()
            .relative()
            .flex_none()
            .size(px(CHART_SIZE))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(chart)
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
        let Some(view) = &self.dir_view else {
            return Vec::new();
        };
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
