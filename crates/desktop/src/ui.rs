//! Design tokens and the few shared widgets. Every colour of the app is defined here.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, App, Div, ElementId, Hsla, MouseDownEvent, Rgba,
    SharedString, Stateful, Window, div, prelude::*, px, relative, rgb, rgba,
};
use shift_out_core::model::{ItemOutcome, RiskLevel};

use crate::progress::{self, Bar, Run, Step, StepState};

// --- brand (fixed; every other token is derived from these four) ---

pub const GRAPHITE: u32 = 0x17191C;
pub const IVORY: u32 = 0xF5F5F0;
pub const SLATE: u32 = 0x8B919A;
pub const MINT: u32 = 0xA4D4B4;

// --- surfaces: Graphite lightened in small steps. The steps stay small so that Slate
// text keeps 4.5:1 on the lightest of them. ---

/// Page background.
pub const BG: u32 = GRAPHITE;
/// Sidebar, cards, panels.
pub const SURFACE: u32 = 0x1C1E22;
/// Secondary buttons.
pub const SURFACE_RAISED: u32 = 0x212428;
/// Hovered rows, chips and secondary buttons.
pub const SURFACE_HOVER: u32 = 0x262A2E;

// --- lines ---

/// Dividers and the edge of cards and chips (decorative: the content also separates them).
pub const BORDER: u32 = 0x343840;
/// The edge of a control where the edge is what shows the control: checkboxes, buttons.
pub const BORDER_STRONG: u32 = 0x70767F;
/// The empty part of a bar (progress, share, free space).
pub const TRACK: u32 = BORDER;

// --- text ---

pub const TEXT: u32 = IVORY;
pub const TEXT_SECONDARY: u32 = SLATE;
pub const TEXT_DISABLED: u32 = 0x646A72;

// --- accent ---

pub const ACCENT: u32 = MINT;
pub const ACCENT_HOVER: u32 = 0xB8DFC6;
/// Text and marks on an accent or danger fill.
pub const ON_ACCENT: u32 = GRAPHITE;
/// Alpha of [`selected`], out of 255 (about 8%).
pub const SELECTED_ALPHA: u32 = 0x14;

/// Selection and focus tint: Mint at low alpha, over the page or a surface.
pub fn selected() -> Rgba {
    rgba((ACCENT << 8) | SELECTED_ALPHA)
}

/// Alpha of [`scrim`], out of 255 (about 70%).
pub const SCRIM_ALPHA: u32 = 0xB3;

/// The dimming layer between a modal dialog and the screen behind it: black, see-through.
pub fn scrim() -> Rgba {
    rgba(SCRIM_ALPHA)
}

// --- semantic, at about the saturation and lightness of Mint ---

/// Success, low risk.
pub const SUCCESS: u32 = MINT;
/// Notices, medium risk, skipped items.
pub const WARNING: u32 = 0xE0BE8A;
/// Errors, high risk, the destructive button.
pub const DANGER: u32 = 0xE5897B;
pub const DANGER_HOVER: u32 = 0xEE9E91;
/// Protected items.
pub const INFO: u32 = 0x8FB4E0;

// --- data visualisation ---

/// Categorical hues, Mint first. Neighbours (the list wraps around) differ clearly in hue;
/// a label and a size always accompany the colour.
pub const DATAVIZ: [u32; 8] = [
    MINT, 0x8FB4E0, 0xE0BE8A, 0xB9A4E0, 0xB7CC7A, 0xD99BC4, 0x6CBFD0, 0xE5897B,
];
/// "Other" sunburst segments and the space a scan did not cover: a neutral, Slate darkened
/// only as far as [`ON_DATAVIZ`] text stays readable on it.
pub const DATAVIZ_NEUTRAL: u32 = 0x7E848D;
/// Text on a data-vis fill: the names on the sunburst's segments.
pub const ON_DATAVIZ: u32 = ON_ACCENT;
/// Storage categories, indexed by `Category as usize`. The legend always carries the name.
pub const CATEGORIES: [u32; 6] = [
    DATAVIZ[0], DATAVIZ[1], DATAVIZ[2], DATAVIZ[3], DATAVIZ[4], DATAVIZ[5],
];
/// How much darker each sunburst ring is than the one inside it (HSL lightness).
pub const RING_STEP: f32 = 0.06;
/// How much lighter a highlighted sunburst segment is (HSL lightness).
pub const HOVER_STEP: f32 = 0.08;

/// Sunburst segment colour: the hue of its innermost-ring ancestor, one step darker per
/// ring outwards, lighter while hovered.
pub fn segment_color(group: usize, other: bool, ring: u8, hovered: bool) -> Hsla {
    let base = if other {
        DATAVIZ_NEUTRAL
    } else {
        DATAVIZ[group % DATAVIZ.len()]
    };
    let mut color: Hsla = rgb(base).into();
    let ring = if other { 0.0 } else { f32::from(ring) };
    color.l =
        (color.l - RING_STEP * ring + if hovered { HOVER_STEP } else { 0.0 }).clamp(0.0, 0.92);
    color
}

#[derive(Clone, Copy, PartialEq)]
pub enum Button {
    Primary,
    Secondary,
    Danger,
}

/// A button without its click handler. Disabled buttons get no pointer and no hover.
/// Every kind has a 1px border so that all buttons are the same size.
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: Button,
    enabled: bool,
) -> Stateful<Div> {
    // (fill, border, text), at rest and hovered.
    let (rest, hover) = match kind {
        Button::Primary => (
            (ACCENT, ACCENT, ON_ACCENT),
            (ACCENT_HOVER, ACCENT_HOVER, ON_ACCENT),
        ),
        Button::Secondary => (
            (SURFACE_RAISED, BORDER_STRONG, TEXT),
            (SURFACE_HOVER, TEXT_SECONDARY, TEXT),
        ),
        Button::Danger => (
            (DANGER, DANGER, ON_ACCENT),
            (DANGER_HOVER, DANGER_HOVER, ON_ACCENT),
        ),
    };
    let base = div()
        .id(id)
        .flex_none()
        .px_3()
        .py_1()
        .rounded_md()
        .border_1()
        .child(label.into());
    if enabled {
        base.bg(rgb(rest.0))
            .border_color(rgb(rest.1))
            .text_color(rgb(rest.2))
            .cursor_pointer()
            .hover(move |style| style.bg(rgb(hover.0)).border_color(rgb(hover.1)))
    } else {
        base.bg(rgb(SURFACE))
            .border_color(rgb(BORDER))
            .text_color(rgb(TEXT_DISABLED))
    }
}

/// A button that is only its label: no fill and no border, for a minor action beside the
/// controls it belongs to. Without its click handler; disabled, it gets no pointer and no
/// hover.
pub fn text_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
) -> Stateful<Div> {
    let base = div()
        .id(id)
        .flex_none()
        .px_2()
        .py(px(1.))
        .rounded_md()
        .child(label.into());
    if enabled {
        base.text_color(rgb(TEXT_SECONDARY))
            .cursor_pointer()
            .hover(|style| style.bg(rgb(SURFACE_HOVER)).text_color(rgb(TEXT)))
    } else {
        base.text_color(rgb(TEXT_DISABLED))
    }
}

/// What a [`check_box`] shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Check {
    Off,
    /// Some of what the box stands for is included.
    Partial,
    On,
}

impl From<bool> for Check {
    fn from(checked: bool) -> Check {
        if checked { Check::On } else { Check::Off }
    }
}

/// Side of a [`check_box`].
pub const CHECK_SIZE: f32 = 14.0;

/// The box that shows whether something is included: filled, with a mark, when on; a bar
/// across an outline when partly; an empty outline when off. The three differ in shape, not
/// only in colour. Not a click target by itself; the element around it is.
pub fn check_box(check: impl Into<Check>) -> Div {
    let frame = div()
        .size(px(CHECK_SIZE))
        .flex_none()
        .rounded_sm()
        .border_1()
        .flex()
        .items_center()
        .justify_center();
    match check.into() {
        Check::On => frame
            .bg(rgb(ACCENT))
            .border_color(rgb(ACCENT))
            .child(div().size(px(6.)).rounded_sm().bg(rgb(ON_ACCENT))),
        Check::Partial => frame
            .border_color(rgb(BORDER_STRONG))
            .child(div().w(px(8.)).h(px(2.)).bg(rgb(TEXT))),
        Check::Off => frame.border_color(rgb(BORDER_STRONG)),
    }
}

/// The check box of something that cannot be changed right now: an empty, faint outline.
pub fn check_box_disabled() -> Div {
    div()
        .size(px(CHECK_SIZE))
        .flex_none()
        .rounded_sm()
        .border_1()
        .border_color(rgb(BORDER))
}

/// A small label with a `×` that takes it away: one condition out of several in force. The
/// whole tag is the click target; the caller adds the handler.
pub fn removable_tag(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .h_full()
        .px_2()
        .flex()
        .items_center()
        .gap_2()
        .rounded_md()
        .border_1()
        .border_color(rgb(BORDER_STRONG))
        .bg(rgb(SURFACE_RAISED))
        .cursor_pointer()
        .hover(|style| {
            style
                .bg(rgb(SURFACE_HOVER))
                .border_color(rgb(TEXT_SECONDARY))
        })
        .child(label.into())
        .child(div().text_color(rgb(TEXT_SECONDARY)).child("\u{d7}"))
}

pub fn risk_color(risk: RiskLevel) -> Rgba {
    rgb(match risk {
        RiskLevel::Low => SUCCESS,
        RiskLevel::Medium => WARNING,
        RiskLevel::High => DANGER,
        RiskLevel::Protected => INFO,
    })
}

pub fn outcome_color(outcome: &ItemOutcome) -> Rgba {
    rgb(match outcome {
        ItemOutcome::Deleted
        | ItemOutcome::WouldDelete
        | ItemOutcome::Trashed
        | ItemOutcome::WouldTrash => SUCCESS,
        ItemOutcome::Failed(_) => DANGER,
        ItemOutcome::Skipped(_) | ItemOutcome::NotExecuted(_) => WARNING,
    })
}

/// Centered message with optional actions underneath.
pub fn empty_state(message: impl Into<SharedString>) -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_4()
        .child(div().text_color(rgb(TEXT_SECONDARY)).child(message.into()))
}

pub fn notice(message: impl Into<SharedString>) -> Div {
    div()
        .px_3()
        .py_1()
        .rounded_md()
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(BORDER))
        .text_color(rgb(WARNING))
        .child(message.into())
}

/// A bordered panel for something that must be read before acting. `tone` is a semantic
/// token; the title says in words what the colour stands for.
pub fn alert(tone: u32, title: impl Into<SharedString>, body: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .px_3()
        .py_2()
        .rounded_md()
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(tone))
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_color(rgb(tone)).child(title.into()))
        .child(body.into())
}

/// Width of the label column of [`labelled_line`].
pub const LINE_LABEL_WIDTH: f32 = 130.0;

/// One "label  value" line of a progress screen; the value is cut at the end of the line.
pub fn labelled_line(label: &'static str, value: String) -> Div {
    div()
        .flex()
        .gap_3()
        .child(
            div()
                .w(px(LINE_LABEL_WIDTH))
                .flex_none()
                .text_color(rgb(TEXT_SECONDARY))
                .child(label),
        )
        .child(div().min_w(px(0.)).truncate().child(value))
}

/// Width of a modal dialog.
pub const DIALOG_WIDTH: f32 = 520.0;

/// A modal dialog over the whole window: a dimming layer that takes every pointer event, so
/// nothing behind it can be hovered, clicked or scrolled, and a panel in the middle. A click
/// on the dimming layer does nothing; only the `actions` close the dialog. The parent has to
/// be `relative()` and this its last child.
pub fn modal(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    body: Vec<AnyElement>,
    actions: Vec<Stateful<Div>>,
) -> Stateful<Div> {
    dialog(id, title, body, actions, DIALOG_WIDTH, None)
}

/// What a press on the dimming layer of a [`dismissible_modal`] runs.
pub type Dismiss = Box<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>;

/// A [`modal`] of the given width for a dialog that decides nothing: a press on the dimming
/// layer, anywhere outside the panel, runs `dismiss`, which closes it. Everything else is
/// the same; nothing behind the dialog gets the press.
pub fn dismissible_modal(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    body: Vec<AnyElement>,
    actions: Vec<Stateful<Div>>,
    width: f32,
    dismiss: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    dialog(id, title, body, actions, width, Some(Box::new(dismiss)))
}

fn dialog(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    body: Vec<AnyElement>,
    actions: Vec<Stateful<Div>>,
    width: f32,
    dismiss: Option<Dismiss>,
) -> Stateful<Div> {
    let panel = div()
        .w(px(width))
        .p_5()
        .rounded_md()
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(BORDER_STRONG))
        .flex()
        .flex_col()
        .gap_3()
        .child(div().text_lg().child(title.into()))
        .children(body)
        .child(div().pt_2().flex().justify_end().gap_2().children(actions));
    div()
        .id(id)
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .occlude()
        .bg(scrim())
        .flex()
        .items_center()
        .justify_center()
        .child(match dismiss {
            Some(dismiss) => panel.on_mouse_down_out(dismiss),
            None => panel,
        })
}

/// The steps of a cleanup run in a row. Each carries its number and name, a box that is
/// filled (done), holds a mark (the one in progress) or is empty (waiting), and the state in
/// words, so the current step is not shown by colour alone.
pub fn step_indicator(run: Run) -> Div {
    let step = |step: Step| {
        let state = run.state(step);
        let frame = div()
            .size(px(16.))
            .flex_none()
            .rounded_sm()
            .border_1()
            .flex()
            .items_center()
            .justify_center();
        let frame = match state {
            StepState::Done => frame.bg(rgb(ACCENT)).border_color(rgb(ACCENT)),
            StepState::Current => frame
                .border_color(rgb(TEXT))
                .child(div().size(px(8.)).rounded_sm().bg(rgb(TEXT))),
            StepState::Waiting => frame.border_color(rgb(BORDER_STRONG)),
        };
        let name = rgb(match state {
            StepState::Current => TEXT,
            StepState::Done | StepState::Waiting => TEXT_SECONDARY,
        });
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .child(frame)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(div().text_color(name).child(format!(
                        "{} {}",
                        step.number(),
                        step.name()
                    )))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(TEXT_SECONDARY))
                            .child(state.text()),
                    ),
            )
    };
    let mut row = div().flex_none().flex().items_center().gap_3();
    for (n, &item) in run.steps.iter().enumerate() {
        if n > 0 {
            row = row.child(
                div()
                    .w(px(32.))
                    .h(px(1.))
                    .flex_none()
                    .bg(rgb(BORDER_STRONG)),
            );
        }
        row = row.child(step(item));
    }
    row
}

/// Height of [`progress_bar`].
pub const BAR_HEIGHT: f32 = 8.0;
/// One pass of the moving block of an indeterminate bar.
pub const BAR_PASS: Duration = Duration::from_millis(1400);

/// One bar. Determinate: filled up to the fraction. Indeterminate: a block that keeps moving
/// from left to right, with no fill level to read a share from.
pub fn progress_bar(id: impl Into<ElementId>, bar: Bar) -> Div {
    let track = div()
        .w_full()
        .h(px(BAR_HEIGHT))
        .flex_none()
        .rounded_sm()
        .bg(rgb(TRACK))
        .relative()
        .overflow_hidden();
    let fill = div().h_full().rounded_sm().bg(rgb(ACCENT));
    match bar {
        Bar::Determinate(fraction) => track.child(fill.w(relative(fraction.clamp(0.0, 1.0)))),
        Bar::Indeterminate => track.child(fill.absolute().top_0().with_animation(
            id,
            Animation::new(BAR_PASS).repeat(),
            |block, phase| {
                let (left, width) = progress::indeterminate_block(phase);
                block.left(relative(left)).w(relative(width))
            },
        )),
    }
}

/// WCAG 2 contrast of the tokens. Pure arithmetic on the constants; no window.
#[cfg(test)]
mod tests {
    use super::*;

    fn channels(color: u32) -> [f64; 3] {
        [16, 8, 0].map(|shift| f64::from((color >> shift) & 0xff))
    }

    /// Relative luminance, WCAG 2.x.
    fn luminance(color: u32) -> f64 {
        let [r, g, b] = channels(color).map(|c| {
            let c = c / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    fn contrast(a: u32, b: u32) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// The selection tint composited over an opaque background.
    fn selected_over(bg: u32) -> u32 {
        let alpha = f64::from(SELECTED_ALPHA) / 255.0;
        let (fg, bg) = (channels(ACCENT), channels(bg));
        (0..3).fold(0, |out, i| {
            (out << 8) | (fg[i] * alpha + bg[i] * (1.0 - alpha)).round() as u32
        })
    }

    fn hex(color: Hsla) -> u32 {
        let c = Rgba::from(color);
        [c.r, c.g, c.b]
            .iter()
            .fold(0, |out, v| (out << 8) | (v * 255.0).round() as u32)
    }

    fn distance(a: u32, b: u32) -> f64 {
        let (a, b) = (channels(a), channels(b));
        (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
    }

    #[test]
    fn brand_colours_are_exact() {
        assert_eq!(GRAPHITE, 0x17191C);
        assert_eq!(IVORY, 0xF5F5F0);
        assert_eq!(SLATE, 0x8B919A);
        assert_eq!(MINT, 0xA4D4B4);
        assert_eq!(
            (BG, TEXT, TEXT_SECONDARY, ACCENT),
            (GRAPHITE, IVORY, SLATE, MINT)
        );
    }

    #[test]
    fn selection_tint_is_mint_at_low_alpha() {
        let tint = selected();
        assert_eq!(hex(tint.into()), MINT);
        assert!(tint.a > 0.0 && tint.a < 0.15);
    }

    #[test]
    fn tokens_meet_wcag_contrast() {
        let surfaces = [
            ("page", BG),
            ("surface", SURFACE),
            ("surface raised", SURFACE_RAISED),
            ("surface hover", SURFACE_HOVER),
        ];
        let selected_page = ("selected on page", selected_over(BG));
        let selected_surface = ("selected on surface", selected_over(SURFACE));
        // (foreground, background, required ratio)
        let mut checks: Vec<(String, u32, String, u32, f64)> = Vec::new();
        let mut check = |fg: (&str, u32), bg: (&str, u32), min: f64| {
            checks.push((fg.0.to_string(), fg.1, bg.0.to_string(), bg.1, min));
        };

        for bg in surfaces {
            check(("text primary", TEXT), bg, 7.0);
            check(("text secondary", TEXT_SECONDARY), bg, 4.5);
            check(("border strong", BORDER_STRONG), bg, 3.0);
        }
        check(("text primary", TEXT), selected_page, 7.0);
        check(("text primary", TEXT), selected_surface, 7.0);
        // Secondary text sits on the tint only over the page (rows, legend). On a surface
        // (the sidebar) the selected item uses primary text.
        check(("text secondary", TEXT_SECONDARY), selected_page, 4.5);

        check(("text on accent", ON_ACCENT), ("accent", ACCENT), 4.5);
        check(
            ("text on accent", ON_ACCENT),
            ("accent hover", ACCENT_HOVER),
            4.5,
        );
        check(("text on accent", ON_ACCENT), ("danger", DANGER), 4.5);
        check(
            ("text on accent", ON_ACCENT),
            ("danger hover", DANGER_HOVER),
            4.5,
        );

        let semantic = [
            ("success", SUCCESS),
            ("warning", WARNING),
            ("danger", DANGER),
            ("info", INFO),
        ];
        for fg in semantic {
            for bg in surfaces {
                check(fg, bg, 4.5);
            }
            check(fg, selected_page, 4.5);
        }

        check(("border", BORDER), ("page", BG), 1.3);
        check(("border", BORDER), ("surface", SURFACE), 1.3);
        check(("track", TRACK), ("page", BG), 1.3);
        check(("accent", ACCENT), ("track", TRACK), 3.0);
        // Buttons are told apart from the page by their fill as well.
        check(("accent", ACCENT), ("page", BG), 3.0);
        check(("danger", DANGER), ("page", BG), 3.0);
        // Disabled text is exempt from WCAG; it still has to be readable.
        check(("text disabled", TEXT_DISABLED), ("surface", SURFACE), 3.0);

        for (i, color) in DATAVIZ.iter().enumerate() {
            check((&format!("dataviz {i}"), *color), ("page", BG), 3.0);
        }
        check(("dataviz neutral", DATAVIZ_NEUTRAL), ("page", BG), 3.0);

        let mut failed = Vec::new();
        println!(
            "{:<16} {:<7} {:<20} {:<7} {:>6} {:>5}",
            "foreground", "hex", "background", "hex", "ratio", "min"
        );
        for (fg_name, fg, bg_name, bg, min) in &checks {
            let ratio = contrast(*fg, *bg);
            println!("{fg_name:<16} #{fg:06X} {bg_name:<20} #{bg:06X} {ratio:>6.2} {min:>5.1}");
            if ratio < *min {
                failed.push(format!("{fg_name} on {bg_name}: {ratio:.2} < {min}"));
            }
        }
        assert!(failed.is_empty(), "{failed:#?}");
    }

    #[test]
    fn sunburst_rings_stay_visible_on_the_page() {
        println!(
            "{:<10} {:>4} {:<7} {:>6}",
            "segment", "ring", "hex", "ratio"
        );
        for ring in 0..3u8 {
            for group in 0..DATAVIZ.len() {
                let color = hex(segment_color(group, false, ring, false));
                let ratio = contrast(color, BG);
                println!("group {group:<4} {ring:>4} #{color:06X} {ratio:>6.2}");
                assert!(ratio >= 3.0, "group {group} ring {ring}: {ratio:.2}");
            }
            assert_eq!(hex(segment_color(0, true, ring, false)), DATAVIZ_NEUTRAL);
        }
    }

    /// The names drawn on the sunburst: `ON_DATAVIZ` on every fill a segment can have, which
    /// is every hue on every ring and the neutral, at rest and highlighted.
    #[test]
    fn segment_labels_are_readable_on_every_segment_colour() {
        println!(
            "{:<16} {:>4} {:<8} {:<7} {:>6}",
            "segment", "ring", "state", "hex", "ratio"
        );
        let mut failed = Vec::new();
        let mut check = |name: String, ring: u8, hovered: bool, color: Hsla| {
            let color = hex(color);
            let ratio = contrast(ON_DATAVIZ, color);
            let state = if hovered { "hovered" } else { "at rest" };
            println!("{name:<16} {ring:>4} {state:<8} #{color:06X} {ratio:>6.2}");
            if ratio < 4.5 {
                failed.push(format!("{name} ring {ring} {state}: {ratio:.2}"));
            }
        };
        for hovered in [false, true] {
            for ring in 0..3u8 {
                for group in 0..DATAVIZ.len() {
                    let color = segment_color(group, false, ring, hovered);
                    check(format!("dataviz {group}"), ring, hovered, color);
                }
            }
            // The neutral is the same on every ring.
            let neutral = segment_color(0, true, 0, hovered);
            check("dataviz neutral".to_string(), 0, hovered, neutral);
        }
        assert!(failed.is_empty(), "{failed:#?}");
        // Ring 0 at rest is the token itself.
        for (i, color) in DATAVIZ.iter().enumerate() {
            assert_eq!(hex(segment_color(i, false, 0, false)), *color);
        }
        assert_eq!(hex(segment_color(0, true, 2, false)), DATAVIZ_NEUTRAL);
    }

    #[test]
    fn dataviz_colours_are_distinguishable() {
        // Euclidean distance in sRGB: coarse, but enough to catch near-identical colours.
        let n = DATAVIZ.len();
        for (i, &color) in DATAVIZ.iter().enumerate() {
            let next = (i + 1) % n;
            let d = distance(color, DATAVIZ[next]);
            println!("dataviz {i} -> {next}: {d:.0}");
            assert!(d >= 55.0, "neighbours {i} and {next} are too close: {d:.0}");
            let d = distance(color, DATAVIZ_NEUTRAL);
            assert!(d >= 60.0, "{i} is too close to the neutral: {d:.0}");
            for (j, &other) in DATAVIZ.iter().enumerate().skip(i + 1) {
                let d = distance(color, other);
                assert!(d >= 35.0, "{i} and {j} are too close: {d:.0}");
            }
        }
        for pair in CATEGORIES.windows(2) {
            assert!(distance(pair[0], pair[1]) >= 55.0);
        }
        // The destructive button must not be mistaken for the primary one.
        assert!(distance(DANGER, ACCENT) >= 90.0);
    }
}
