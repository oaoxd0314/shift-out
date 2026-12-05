//! Palette and the few shared widgets.

use gpui::{Div, ElementId, Rgba, SharedString, Stateful, div, prelude::*, rgb};
use shift_out_core::model::{ItemOutcome, RiskLevel};

pub const BG: u32 = 0x1b1c22;
pub const PANEL: u32 = 0x23252d;
pub const PANEL_HI: u32 = 0x2e313b;
pub const BORDER: u32 = 0x33363f;
pub const TEXT: u32 = 0xf2f3f5;
pub const MUTED: u32 = 0x9a9ca5;
pub const DISABLED: u32 = 0x6b6e78;
pub const ACCENT: u32 = 0x4a63d6;
pub const ACCENT_HI: u32 = 0x5d76e6;
pub const DANGER: u32 = 0xc2382f;
pub const DANGER_HI: u32 = 0xd64a40;
pub const FAILED: u32 = 0xff8a80;
pub const NOTICE: u32 = 0xeac188;

/// Innermost-ring colours, from the concept image. "Other" segments use `OTHER`.
pub const SEGMENTS: [u32; 8] = [
    0x6680ea, 0xab8bea, 0xdda868, 0x69b4a8, 0x526ad0, 0x8e6dc9, 0xbf8e52, 0x4f9a8e,
];
pub const OTHER: u32 = 0x5a5f6b;
/// Storage categories, indexed by `Category as usize`. The legend always carries the name.
pub const CATEGORIES: [u32; 6] = [0x6680ea, 0xdda868, 0x69b4a8, 0xab8bea, 0xe0796b, 0xc77fb5];

#[derive(Clone, Copy, PartialEq)]
pub enum Button {
    Primary,
    Secondary,
    Danger,
}

/// A button without its click handler. Disabled buttons get no pointer and no hover.
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: Button,
    enabled: bool,
) -> Stateful<Div> {
    let (bg, hover) = match kind {
        Button::Primary => (ACCENT, ACCENT_HI),
        Button::Secondary => (PANEL_HI, BORDER),
        Button::Danger => (DANGER, DANGER_HI),
    };
    let base = div()
        .id(id)
        .flex_none()
        .px_3()
        .py_1()
        .rounded_md()
        .child(label.into());
    if enabled {
        base.bg(rgb(bg))
            .text_color(rgb(TEXT))
            .cursor_pointer()
            .hover(move |style| style.bg(rgb(hover)))
    } else {
        base.bg(rgb(PANEL)).text_color(rgb(DISABLED))
    }
}

pub fn risk_color(risk: RiskLevel) -> Rgba {
    rgb(match risk {
        RiskLevel::Low => 0x8ad0c2,
        RiskLevel::Medium => 0xeac188,
        RiskLevel::High => 0xbda3f8,
        RiskLevel::Protected => MUTED,
    })
}

pub fn outcome_color(outcome: &ItemOutcome) -> Rgba {
    rgb(match outcome {
        ItemOutcome::Trashed | ItemOutcome::WouldTrash => 0x8ad0c2,
        ItemOutcome::Failed(_) => FAILED,
        ItemOutcome::Skipped(_) | ItemOutcome::NotExecuted(_) => NOTICE,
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
        .child(div().text_color(rgb(MUTED)).child(message.into()))
}

pub fn notice(message: impl Into<SharedString>) -> Div {
    div()
        .px_3()
        .py_1()
        .rounded_md()
        .bg(rgb(PANEL))
        .text_color(rgb(NOTICE))
        .child(message.into())
}
