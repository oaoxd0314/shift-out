//! Geometry of the Junk Inspector's list screen: the sizes its blocks are drawn with, the
//! width left for the PATH column, and a path cut in the middle to that width. No UI types.
//! `main` and `junk_view` draw with these constants, so the budget tests at the bottom fail
//! when a block grows at the list's expense.

use crate::sunburst::text_width;

/// Window sizes as (width, height).
pub const DEFAULT_WINDOW: (f32, f32) = (1280.0, 780.0);
pub const MIN_WINDOW: (f32, f32) = (1100.0, 740.0);

// --- the frame around every view (`main`) ---

pub const SIDEBAR_WIDTH: f32 = 190.0;
/// Space above the header, under the transparent title bar.
pub const MAIN_PAD_TOP: f32 = 20.0;
/// Left and right padding of the header and of the Junk Inspector.
pub const CONTENT_PAD_X: f32 = 24.0;
pub const HEADER_PAD_TOP: f32 = 16.0;
pub const HEADER_PAD_BOTTOM: f32 = 12.0;

// --- text: gpui's default line height is the font size times 1.618, rounded ---

/// Font size of the app's body text (`text_sm`).
pub const TEXT_SIZE: f32 = 14.0;
/// Line height of body text.
pub const TEXT_LINE: f32 = 23.0;
/// Line height of the header's root name (`text_xl`, 20 px).
#[cfg(test)]
pub const TITLE_LINE: f32 = 32.0;

// --- the Junk Inspector's list screen (`junk_view`) ---

pub const JUNK_PAD_BOTTOM: f32 = 16.0;
/// Vertical gap between the blocks of the screen, and between wrapped rows of the toolbar.
pub const GAP: f32 = 8.0;
/// Height of a button and of a toolbar chip: one line of text, 4 px above and below, and a
/// 1 px border.
pub const CONTROL_HEIGHT: f32 = TEXT_LINE + 8.0 + 2.0;
/// Height of the row of active filter conditions.
pub const SUMMARY_HEIGHT: f32 = 26.0;
pub const LIST_HEADER_HEIGHT: f32 = 24.0;
pub const ROW_HEIGHT: f32 = 30.0;
pub const SIDE_PANEL_WIDTH: f32 = 300.0;
/// Between the list column and the side panel.
pub const SIDE_PANEL_GAP: f32 = 12.0;

// --- the columns of the candidate list, shared by its header and its rows ---

/// Left and right padding of the header and of a row.
pub const ROW_PAD_X: f32 = 8.0;
pub const COLUMN_GAP: f32 = 8.0;
pub const CHECK_WIDTH: f32 = 16.0;
/// Fits the header `RECLAIMABLE`, which is wider than any value below it.
pub const RECLAIMABLE_WIDTH: f32 = 100.0;
pub const RISK_WIDTH: f32 = 64.0;
pub const RULE_WIDTH: f32 = 180.0;

/// Width of the list column in a window `window_width` wide.
pub fn list_width(window_width: f32) -> f32 {
    (window_width - SIDEBAR_WIDTH - 2.0 * CONTENT_PAD_X - SIDE_PANEL_GAP - SIDE_PANEL_WIDTH)
        .max(0.0)
}

/// Width of the PATH column, which takes what the fixed columns leave.
pub fn path_width(window_width: f32) -> f32 {
    let fixed = CHECK_WIDTH + RECLAIMABLE_WIDTH + RISK_WIDTH + RULE_WIDTH;
    (list_width(window_width) - 2.0 * ROW_PAD_X - fixed - 4.0 * COLUMN_GAP).max(0.0)
}

/// Height of the app header without the volume line and without a notice: the root name and
/// the status line.
#[cfg(test)]
pub fn header_height() -> f32 {
    HEADER_PAD_TOP + TITLE_LINE + TEXT_LINE + HEADER_PAD_BOTTOM
}

/// Height of the candidate list in a window `window_height` high, with the toolbar wrapped
/// to `toolbar_rows` rows, with or without the row of active filter conditions, and with no
/// notice above the screen.
#[cfg(test)]
pub fn list_height(window_height: f32, toolbar_rows: usize, summary: bool) -> f32 {
    let rows = toolbar_rows.max(1) as f32;
    let screen = window_height - MAIN_PAD_TOP - header_height() - JUNK_PAD_BOTTOM;
    let footer = CONTROL_HEIGHT + GAP;
    let toolbar = rows * CONTROL_HEIGHT + (rows - 1.0) * GAP + GAP;
    let summary = if summary { SUMMARY_HEIGHT + GAP } else { 0.0 };
    (screen - footer - toolbar - summary - LIST_HEADER_HEIGHT - GAP).max(0.0)
}

/// Whole rows that fit in a list `list_height` high.
#[cfg(test)]
pub fn visible_rows(list_height: f32) -> usize {
    (list_height / ROW_HEIGHT).floor() as usize
}

const ELLIPSIS: char = '\u{2026}';

/// `path` as it fits in `available` pixels at `font_size`, by the estimated width of its
/// characters. The whole path when it fits. Otherwise the middle components give way to an
/// ellipsis: as many leading components as fit, then the last one (`~/Library/…/name`).
/// When not even the first and the last component fit: `…/name`, then `…/` and the start of
/// the name with a second ellipsis, then a lone ellipsis.
pub fn fit_path(path: &str, available: f64, font_size: f64) -> String {
    let fits = |text: &str| text_width(text, font_size) <= available;
    if fits(path) {
        return path.to_string();
    }
    let parts: Vec<&str> = path.split('/').collect();
    let last = parts.last().copied().unwrap_or_default();
    // At least one component is left out, so at most all but the last two lead.
    for lead in (1..parts.len().saturating_sub(1)).rev() {
        let cut = format!("{}/{ELLIPSIS}/{last}", parts[..lead].join("/"));
        if fits(&cut) {
            return cut;
        }
    }
    let prefix = format!("{ELLIPSIS}/");
    let tail = format!("{prefix}{last}");
    if parts.len() > 1 && fits(&tail) {
        return tail;
    }
    // The name alone is too wide: its start, between two ellipses.
    let mut cut = ELLIPSIS.to_string();
    let mut kept = String::new();
    for c in last.chars() {
        kept.push(c);
        let longer = format!("{prefix}{kept}{ELLIPSIS}");
        if !fits(&longer) {
            break;
        }
        cut = longer;
    }
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    const FONT: f64 = TEXT_SIZE as f64;

    fn width(text: &str) -> f64 {
        text_width(text, FONT)
    }

    // --- the layout budget ---

    /// Estimated width of a toolbar chip: 8 px padding and a 1 px border on each side, the
    /// 14 px check box, an 8 px gap, the label.
    fn chip_width(label: &str) -> f32 {
        2.0 * 8.0 + 2.0 + 14.0 + 8.0 + width(label) as f32
    }

    /// Estimated width of a button: 12 px padding and a 1 px border on each side.
    fn button_width(label: &str) -> f32 {
        2.0 * 12.0 + 2.0 + width(label) as f32
    }

    /// Estimated width of a text button: 8 px padding on each side.
    fn text_button_width(label: &str) -> f32 {
        2.0 * 8.0 + width(label) as f32
    }

    /// Rows a wrapping flex row needs for items of these widths.
    fn wrapped_rows(widths: &[f32], available: f32, gap: f32) -> usize {
        let (mut rows, mut used) = (1, 0.0);
        for width in widths {
            if used == 0.0 {
                used = *width;
            } else if used + gap + width > available {
                rows += 1;
                used = *width;
            } else {
                used += gap + width;
            }
        }
        rows
    }

    /// Rows of the toolbar by estimated text widths: the chips and Clear wrap in what the
    /// Filters button leaves of the list column.
    fn toolbar_rows(window_width: f32, chips: &[&str], filters: &str) -> usize {
        let available = list_width(window_width) - GAP - button_width(filters);
        let mut widths: Vec<f32> = chips.iter().map(|label| chip_width(label)).collect();
        widths.push(text_button_width("Clear"));
        wrapped_rows(&widths, available, GAP)
    }

    /// The chips of a large home folder, and two filter conditions.
    const CHIPS: [&str; 3] = [
        "Low 2 \u{b7} 136.5 MB",
        "Medium 10 \u{b7} 21.1 GB",
        "High 2 \u{b7} 14.5 GB",
    ];
    const FILTERS: &str = "Filters \u{b7} 2";

    #[test]
    fn line_heights_are_gpui_defaults_for_the_font_sizes() {
        // gpui's default line height is the golden ratio.
        let phi = std::f32::consts::GOLDEN_RATIO;
        assert_eq!(TEXT_LINE, (TEXT_SIZE * phi).round());
        assert_eq!(TITLE_LINE, (20.0 * phi).round());
        assert_eq!(CONTROL_HEIGHT, 33.0);
        assert_eq!(header_height(), 83.0);
    }

    #[test]
    fn wrapped_rows_break_only_when_an_item_does_not_fit() {
        assert_eq!(wrapped_rows(&[], 100.0, 8.0), 1);
        assert_eq!(wrapped_rows(&[40.0, 52.0], 100.0, 8.0), 1);
        assert_eq!(wrapped_rows(&[40.0, 53.0], 100.0, 8.0), 2);
        assert_eq!(wrapped_rows(&[40.0, 53.0, 39.0], 100.0, 8.0), 2);
        // An item wider than the row takes a row to itself.
        assert_eq!(wrapped_rows(&[140.0, 40.0], 100.0, 8.0), 2);
        assert_eq!(wrapped_rows(&[40.0, 140.0, 40.0], 100.0, 8.0), 3);
    }

    #[test]
    fn minimum_window_shows_at_least_14_rows_and_a_140_px_path() {
        let (width, height) = MIN_WINDOW;
        assert_eq!(list_width(width), 550.0);
        assert_eq!(path_width(width), 142.0);
        assert!(path_width(width) >= 140.0);
        // The toolbar wraps to two rows at this width.
        assert_eq!(toolbar_rows(width, &CHIPS, FILTERS), 2);
        // Without a filter, and with the row of filter conditions.
        assert_eq!(list_height(height, 2, false), 466.0);
        assert_eq!(visible_rows(list_height(height, 2, false)), 15);
        assert_eq!(list_height(height, 2, true), 432.0);
        assert_eq!(visible_rows(list_height(height, 2, true)), 14);
        assert!(visible_rows(list_height(height, 2, true)) >= 14);
    }

    #[test]
    fn default_window_shows_at_least_17_rows() {
        let (width, height) = DEFAULT_WINDOW;
        assert_eq!(list_width(width), 730.0);
        assert_eq!(path_width(width), 322.0);
        // The toolbar is one row at this width.
        assert_eq!(toolbar_rows(width, &CHIPS, FILTERS), 1);
        assert_eq!(list_height(height, 1, false), 547.0);
        assert_eq!(visible_rows(list_height(height, 1, false)), 18);
        assert_eq!(list_height(height, 1, true), 513.0);
        assert_eq!(visible_rows(list_height(height, 1, true)), 17);
        assert!(visible_rows(list_height(height, 1, true)) >= 17);
        // Chips long enough to wrap the toolbar cost 41 px of list.
        assert_eq!(visible_rows(list_height(height, 2, true)), 15);
    }

    #[test]
    fn widths_and_heights_never_go_below_zero() {
        assert_eq!(list_width(300.0), 0.0);
        assert_eq!(path_width(700.0), 0.0);
        assert_eq!(list_height(200.0, 2, true), 0.0);
        assert_eq!(visible_rows(0.0), 0);
    }

    // --- the path ---

    const LONG: &str = "~/Library/Application Support/Spotify/PersistentCache/com.spotify.client";

    #[test]
    fn a_path_that_fits_is_unchanged() {
        assert_eq!(fit_path("~/.npm/_cacache", 400.0, FONT), "~/.npm/_cacache");
        assert_eq!(fit_path(LONG, width(LONG), FONT), LONG);
        assert_eq!(fit_path("", 0.0, FONT), "");
    }

    #[test]
    fn a_long_path_keeps_its_start_and_its_last_component() {
        // One pixel short of the whole path: only the component before the last gives way.
        assert_eq!(
            fit_path(LONG, width(LONG) - 1.0, FONT),
            "~/Library/Application Support/Spotify/\u{2026}/com.spotify.client"
        );
        let short = "~/Library/\u{2026}/com.spotify.client";
        assert_eq!(fit_path(LONG, width(short), FONT), short);
        // Narrower still: the first component is the last to go.
        let shortest = "~/\u{2026}/com.spotify.client";
        assert_eq!(fit_path(LONG, width(short) - 1.0, FONT), shortest);
        assert_eq!(fit_path(LONG, width(shortest), FONT), shortest);
        // An absolute path keeps its leading slash.
        assert_eq!(
            fit_path(
                "/private/var/folders/zz/cache",
                width("/private/\u{2026}/cache"),
                FONT
            ),
            "/private/\u{2026}/cache"
        );
        // Whatever the width, the result is never wider than it.
        for available in 0..=(width(LONG) as usize + 1) {
            let cut = fit_path(LONG, available as f64, FONT);
            assert!(
                width(&cut) <= available as f64 || cut == "\u{2026}",
                "{cut} at {available}"
            );
        }
    }

    #[test]
    fn a_width_too_small_for_two_components_keeps_what_it_can_of_the_name() {
        let tail = "\u{2026}/com.spotify.client";
        assert_eq!(fit_path(LONG, width(tail), FONT), tail);
        assert_eq!(
            fit_path(LONG, width("\u{2026}/com.spo\u{2026}"), FONT),
            "\u{2026}/com.spo\u{2026}"
        );
        // A path of two components has no middle to drop.
        assert_eq!(
            fit_path(
                "~/averyveryverylongname",
                width("\u{2026}/avery\u{2026}"),
                FONT
            ),
            "\u{2026}/avery\u{2026}"
        );
        // Room for nothing: a lone ellipsis, also for a zero or negative width.
        assert_eq!(fit_path(LONG, 12.0, FONT), "\u{2026}");
        assert_eq!(fit_path(LONG, 0.0, FONT), "\u{2026}");
        assert_eq!(fit_path(LONG, -5.0, FONT), "\u{2026}");
    }
}
