//! Multi-ring sunburst layout and hit testing. Plain maths, no UI types.
//!
//! Angles are radians, 0 at 12 o'clock, increasing clockwise, in screen
//! coordinates (y grows downwards).

use std::f64::consts::TAU;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Child {
    pub id: u32,
    pub size: u64,
    pub is_dir: bool,
}

/// Where the layout reads the hierarchy from. Only asked about nodes that get drawn.
pub trait Source {
    fn children(&self, id: u32) -> Vec<Child>;
    fn name(&self, id: u32) -> String;
}

#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub name: String,
    pub size: u64,
    /// 0 = innermost ring.
    pub ring: u8,
    /// Ordinal of the innermost-ring segment this one sits under (drives the colour).
    pub group: usize,
    pub start: f64,
    pub end: f64,
    /// The node the segment stands for; `None` for an "Other" segment.
    pub id: Option<u32>,
    /// Directory to open when the segment is clicked.
    pub dir: Option<u32>,
    /// Stands for all siblings too small to draw.
    pub other: bool,
}

/// Lays out the children of `root` on ring 0, their children on ring 1, and so on for
/// `rings` rings. Siblings narrower than `min_angle` are merged into one "Other" segment per
/// parent, and nothing below a merged or undrawn segment is visited.
pub fn layout(source: &dyn Source, root: u32, rings: u8, min_angle: f64) -> Vec<Segment> {
    let mut segments = Vec::new();
    place(
        source,
        root,
        (0.0, TAU),
        0,
        None,
        rings,
        min_angle,
        &mut segments,
    );
    segments
}

#[allow(clippy::too_many_arguments)]
fn place(
    source: &dyn Source,
    parent: u32,
    (start, end): (f64, f64),
    ring: u8,
    group: Option<usize>,
    rings: u8,
    min_angle: f64,
    out: &mut Vec<Segment>,
) {
    let mut children = source.children(parent);
    children.retain(|child| child.size > 0);
    let total: u64 = children.iter().map(|child| child.size).sum();
    if total == 0 {
        return;
    }
    children.sort_by_key(|child| std::cmp::Reverse(child.size));
    let span_of = |size: u64| size as f64 / total as f64 * (end - start);
    // Sorted by size, so everything after the first too-small child is too small as well.
    let kept = children
        .iter()
        .take_while(|child| span_of(child.size) >= min_angle)
        .count();
    let other_size: u64 = children[kept..].iter().map(|child| child.size).sum();

    let mut cursor = start;
    for (index, child) in children[..kept].iter().enumerate() {
        // The last segment ends exactly on the parent's edge, whatever the rounding.
        let seg_end = if index + 1 == kept && other_size == 0 {
            end
        } else {
            cursor + span_of(child.size)
        };
        let group = group.unwrap_or(index);
        out.push(Segment {
            name: source.name(child.id),
            size: child.size,
            ring,
            group,
            start: cursor,
            end: seg_end,
            id: Some(child.id),
            dir: child.is_dir.then_some(child.id),
            other: false,
        });
        if child.is_dir && ring + 1 < rings {
            place(
                source,
                child.id,
                (cursor, seg_end),
                ring + 1,
                Some(group),
                rings,
                min_angle,
                out,
            );
        }
        cursor = seg_end;
    }
    if other_size > 0 {
        out.push(Segment {
            name: format!("Other ({} items)", children.len() - kept),
            size: other_size,
            ring,
            group: group.unwrap_or(kept),
            start: cursor,
            end,
            id: None,
            dir: None,
            other: true,
        });
    }
}

/// How the names drawn on segments are measured. Lengths are pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LabelStyle {
    pub font_size: f64,
    /// The height of a label's box.
    pub line_height: f64,
    /// Kept clear between a label's box and each edge of its segment.
    pub pad: f64,
    /// A name cut to fewer characters than this (the ellipsis not counted) is not drawn.
    pub min_chars: usize,
}

/// A segment's name drawn on it: horizontal text in a box centred on the middle of the
/// segment (mid radius, mid angle).
#[derive(Debug, Clone, PartialEq)]
pub struct Label {
    /// Index into the segments the labels were made for.
    pub segment: usize,
    /// The name, cut with an ellipsis when the segment is narrower than it.
    pub text: String,
    /// Centre of the box as an offset from the chart centre (y down).
    pub x: f64,
    pub y: f64,
    /// The estimated width of `text`.
    pub width: f64,
    pub height: f64,
}

impl Label {
    /// (left, top, right, bottom) as offsets from the chart centre.
    pub fn rect(&self) -> (f64, f64, f64, f64) {
        (
            self.x - self.width / 2.0,
            self.y - self.height / 2.0,
            self.x + self.width / 2.0,
            self.y + self.height / 2.0,
        )
    }

    pub fn intersects(&self, other: &Label) -> bool {
        let (a, b) = (self.rect(), other.rect());
        a.0 < b.2 && b.0 < a.2 && a.1 < b.3 && b.1 < a.3
    }
}

const ELLIPSIS: char = '\u{2026}';

/// Estimated advance of one character in ems of a proportional UI font, on the wide side so
/// that the drawn text is rarely wider than the estimate.
fn char_em(c: char) -> f64 {
    match c {
        'i' | 'j' | 'l' | 'I' | '.' | ',' | ':' | ';' | '\'' | '|' | '!' | ' ' => 0.32,
        'm' | 'w' | 'M' | 'W' | '@' | '%' => 0.9,
        ELLIPSIS => 0.8,
        c if c.is_ascii_uppercase() => 0.7,
        c if c.is_ascii() => 0.58,
        _ => 1.0,
    }
}

/// Estimated width of `text` in pixels at `font_size`.
pub fn text_width(text: &str, font_size: f64) -> f64 {
    text.chars().map(char_em).sum::<f64>() * font_size
}

/// `name` cut to what fits in `available` pixels: the whole name, or its first characters
/// and an ellipsis. `None` when fewer than `style.min_chars` characters would be left.
fn fit_text(name: &str, available: f64, style: &LabelStyle) -> Option<String> {
    if text_width(name, style.font_size) <= available {
        return (!name.is_empty()).then(|| name.to_string());
    }
    let mut width = char_em(ELLIPSIS) * style.font_size;
    let mut kept = String::new();
    for c in name.chars() {
        width += char_em(c) * style.font_size;
        if width > available {
            break;
        }
        kept.push(c);
    }
    (kept.chars().count() >= style.min_chars.max(1)).then(|| format!("{kept}{ELLIPSIS}"))
}

/// True when the box of `width` x `height` centred on `centre` lies inside the segment,
/// `inset` pixels away from each of its four edges. The outline of the box is tested at its
/// corners and at points between them.
fn box_fits(
    segment: &Segment,
    (inner, outer): (f64, f64),
    centre: (f64, f64),
    (width, height): (f64, f64),
    inset: f64,
) -> bool {
    let (left, right) = (centre.0 - width / 2.0, centre.0 + width / 2.0);
    let (top, bottom) = (centre.1 - height / 2.0, centre.1 + height / 2.0);
    // The inner edge of the ring bulges towards the box: the point of the box nearest to
    // the chart centre must clear it.
    let nearest = 0f64.clamp(left, right).hypot(0f64.clamp(top, bottom));
    if nearest < inner + inset {
        return false;
    }
    let whole_ring = segment.end - segment.start >= TAU - 1e-9;
    let inside = |x: f64, y: f64| {
        let r = x.hypot(y);
        if r > outer - inset {
            return false;
        }
        if whole_ring {
            return true;
        }
        let angle = x.atan2(-y).rem_euclid(TAU);
        let margin = inset / r;
        angle >= segment.start + margin && angle <= segment.end - margin
    };
    const STEPS: usize = 8;
    (0..=STEPS).all(|step| {
        let t = step as f64 / STEPS as f64;
        let (x, y) = (left + t * width, top + t * height);
        inside(x, top) && inside(x, bottom) && inside(left, y) && inside(right, y)
    })
}

/// The names to draw on `segments`. `bounds[r]..bounds[r + 1]` is the radial extent of ring
/// `r`, as for [`hit_test`].
///
/// A segment gets a label when a box one line high and at least `style.min_chars`
/// characters wide fits inside it. That depends on the ring's thickness, on the segment's
/// arc length, and on where on the circle the segment is: text runs along the arc at the
/// top and bottom of the chart and across the ring at its sides. A name wider than its
/// segment is cut with an ellipsis to the width that fits. No two labels intersect: the
/// label of the larger segment is placed first, and one that would touch a placed label is
/// dropped. The result is in the order of `segments`.
pub fn labels(segments: &[Segment], bounds: &[f64], style: &LabelStyle) -> Vec<Label> {
    let mut order: Vec<usize> = (0..segments.len()).collect();
    order.sort_by(|&a, &b| {
        let (a, b) = (&segments[a], &segments[b]);
        b.size.cmp(&a.size).then(a.ring.cmp(&b.ring))
    });
    let mut placed: Vec<Label> = Vec::new();
    for index in order {
        let segment = &segments[index];
        let ring = segment.ring as usize;
        let (Some(&inner), Some(&outer)) = (bounds.get(ring), bounds.get(ring + 1)) else {
            continue;
        };
        let centre = polar((inner + outer) / 2.0, (segment.start + segment.end) / 2.0);
        let height = style.line_height;
        let fits =
            |width: f64| box_fits(segment, (inner, outer), centre, (width, height), style.pad);
        // The widest box that fits, up to the one the whole name needs.
        let wanted = text_width(&segment.name, style.font_size);
        let width = if fits(wanted) {
            wanted
        } else if fits(0.0) {
            let (mut low, mut high) = (0.0, wanted);
            for _ in 0..12 {
                let mid = (low + high) / 2.0;
                if fits(mid) {
                    low = mid;
                } else {
                    high = mid;
                }
            }
            low
        } else {
            continue;
        };
        let Some(text) = fit_text(&segment.name, width, style) else {
            continue;
        };
        let label = Label {
            segment: index,
            width: text_width(&text, style.font_size),
            text,
            x: centre.0,
            y: centre.1,
            height,
        };
        if placed.iter().all(|other| !label.intersects(other)) {
            placed.push(label);
        }
    }
    placed.sort_by_key(|label| label.segment);
    placed
}

/// `bounds[r]..bounds[r + 1]` is the radial extent of ring `r`. `dx`, `dy` are the pointer
/// offset from the chart centre (y down). Returns the index into `segments`, or `None` in
/// the hole, outside, or over an empty part of a ring.
pub fn hit_test(segments: &[Segment], bounds: &[f64], dx: f64, dy: f64) -> Option<usize> {
    let r = dx.hypot(dy);
    let ring = bounds.windows(2).position(|w| r >= w[0] && r < w[1])? as u8;
    let angle = dx.atan2(-dy).rem_euclid(TAU);
    segments
        .iter()
        .position(|s| s.ring == ring && angle >= s.start && angle < s.end)
}

/// Offset from the centre of the point at `angle` on the circle of `radius`.
pub fn polar(radius: f64, angle: f64) -> (f64, f64) {
    (radius * angle.sin(), -radius * angle.cos())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (id, parent, name, size, is_dir); id 0 is the root.
    struct Table(&'static [(u32, u32, &'static str, u64, bool)]);

    impl Source for Table {
        fn children(&self, id: u32) -> Vec<Child> {
            self.0
                .iter()
                .filter(|row| row.1 == id && row.0 != 0)
                .map(|row| Child {
                    id: row.0,
                    size: row.3,
                    is_dir: row.4,
                })
                .collect()
        }
        fn name(&self, id: u32) -> String {
            self.0.iter().find(|row| row.0 == id).unwrap().2.to_string()
        }
    }

    const TREE: Table = Table(&[
        (0, 0, "root", 100, true),
        (1, 0, "A", 50, true), // 0..180 deg
        (2, 0, "B", 25, true), // 180..270
        (3, 0, "C", 25, true), // 270..360
        (4, 1, "A1", 30, false),
        (5, 1, "A2", 20, true),
        (6, 2, "B1", 25, false),
        (7, 3, "C1", 5, false),
        (8, 3, "C2", 10, false),
        (9, 3, "C3", 10, false),
        (10, 5, "A2x", 20, false),
    ]);
    const BOUNDS: &[f64] = &[50.0, 100.0, 150.0];
    const EPS: f64 = 1e-9;

    fn ring(segments: &[Segment], ring: u8) -> Vec<&Segment> {
        segments.iter().filter(|s| s.ring == ring).collect()
    }

    fn name_at(dx: f64, dy: f64) -> Option<String> {
        let segs = layout(&TREE, 0, 2, 0.0);
        hit_test(&segs, BOUNDS, dx, dy).map(|i| segs[i].name.clone())
    }

    #[test]
    fn each_ring_sums_to_full_circle() {
        let segs = layout(&TREE, 0, 2, 0.0);
        for r in [0, 1] {
            let mut ring_segs = ring(&segs, r);
            ring_segs.sort_by(|a, b| a.start.total_cmp(&b.start));
            let sum: f64 = ring_segs.iter().map(|s| s.end - s.start).sum();
            assert!((sum - TAU).abs() < EPS, "ring {r} sums to {sum}");
            assert!(ring_segs[0].start.abs() < EPS);
            for pair in ring_segs.windows(2) {
                assert!((pair[0].end - pair[1].start).abs() < EPS, "gap or overlap");
            }
        }
    }

    #[test]
    fn children_nest_within_parent_span() {
        let segs = layout(&TREE, 0, 3, 0.0);
        let a = segs.iter().find(|s| s.name == "A").unwrap();
        for name in ["A1", "A2", "A2x"] {
            let kid = segs.iter().find(|s| s.name == name).unwrap();
            assert!(
                kid.start >= a.start - EPS && kid.end <= a.end + EPS,
                "{name}"
            );
            assert_eq!(kid.group, a.group);
        }
        let kids: f64 = ring(&segs, 1)
            .iter()
            .filter(|s| s.group == a.group)
            .map(|s| s.end - s.start)
            .sum();
        assert!((kids - (a.end - a.start)).abs() < EPS);
    }

    #[test]
    fn ring_count_limits_depth() {
        assert!(layout(&TREE, 0, 2, 0.0).iter().all(|s| s.ring < 2));
        assert!(
            layout(&TREE, 0, 3, 0.0)
                .iter()
                .any(|s| s.name == "A2x" && s.ring == 2)
        );
    }

    #[test]
    fn only_directories_are_drill_targets() {
        let segs = layout(&TREE, 0, 2, 0.0);
        let dir_of = |name: &str| segs.iter().find(|s| s.name == name).unwrap().dir;
        assert_eq!(dir_of("A"), Some(1));
        assert_eq!(dir_of("A2"), Some(5));
        assert_eq!(dir_of("A1"), None);
    }

    #[test]
    fn small_siblings_merge_into_other_and_ring_still_sums_to_full_circle() {
        // 1 big + 30 tiny: each tiny one is 1/130 of the circle, below 5 degrees.
        let mut rows = vec![(0, 0, "root", 130, true), (1, 0, "big", 100, true)];
        for id in 2..32 {
            rows.push((id, 0, "tiny", 1, false));
        }
        let table = Table(Box::leak(rows.into_boxed_slice()));
        let segs = layout(&table, 0, 2, 5f64.to_radians());

        assert_eq!(segs.len(), 2);
        let other = &segs[1];
        assert!(other.other && other.dir.is_none());
        assert_eq!(other.size, 30);
        assert_eq!(other.name, "Other (30 items)");
        let sum: f64 = segs.iter().map(|s| s.end - s.start).sum();
        assert!((sum - TAU).abs() < EPS);
        assert!((segs[0].end - other.start).abs() < EPS);
        assert!((other.end - TAU).abs() < EPS);
    }

    #[test]
    fn other_is_merged_per_parent() {
        // C's children: C1 is 5/25 of 90 deg = 18 deg, C2 and C3 are 36 deg each.
        let segs = layout(&TREE, 0, 2, 20f64.to_radians());
        let c = segs.iter().find(|s| s.name == "C").unwrap();
        let others: Vec<_> = segs.iter().filter(|s| s.other).collect();
        assert_eq!(others.len(), 1);
        assert_eq!(
            (others[0].ring, others[0].group, others[0].size),
            (1, c.group, 5)
        );
        assert!((others[0].end - c.end).abs() < EPS);
        assert!(!segs.iter().any(|s| s.name == "C1"));
    }

    #[test]
    fn hits_known_segments() {
        // Right of centre = 90 deg, inside A (0..180) and A1 (0..108).
        assert_eq!(name_at(75.0, 0.0).as_deref(), Some("A"));
        assert_eq!(name_at(125.0, 0.0).as_deref(), Some("A1"));
        // 135 deg: A inner, A2 (108..180) outer.
        assert_eq!(name_at(88.0, 88.0).as_deref(), Some("A2"));
        // Just below 270 deg is B.
        assert_eq!(name_at(-75.0, 5.0).as_deref(), Some("B"));
        assert_eq!(name_at(-125.0, 5.0).as_deref(), Some("B1"));
        // Straight up is angle 0, the first segment.
        assert_eq!(name_at(0.0, -75.0).as_deref(), Some("A"));
    }

    #[test]
    fn centre_hole_misses() {
        assert_eq!(name_at(0.0, 0.0), None);
        assert_eq!(name_at(30.0, -30.0), None);
    }

    #[test]
    fn outside_outer_ring_misses() {
        assert_eq!(name_at(151.0, 0.0), None);
        assert_eq!(name_at(-120.0, 120.0), None);
    }

    #[test]
    fn polar_matches_hit_test_convention() {
        let (x, y) = polar(75.0, TAU / 4.0);
        assert!((x - 75.0).abs() < EPS && y.abs() < EPS);
        assert_eq!(name_at(x, y).as_deref(), Some("A"));
    }

    #[test]
    fn empty_directory_yields_nothing() {
        assert!(layout(&TREE, 4, 2, 0.0).is_empty());
    }

    #[test]
    fn a_segment_carries_its_node_and_other_carries_none() {
        let segs = layout(&TREE, 0, 2, 20f64.to_radians());
        let id_of = |name: &str| segs.iter().find(|s| s.name == name).unwrap().id;
        // Files too: a file has a node and no directory to open.
        assert_eq!(id_of("A"), Some(1));
        assert_eq!(id_of("A1"), Some(4));
        assert!(segs.iter().all(|s| s.other == s.id.is_none()));
        assert!(segs.iter().any(|s| s.other));
    }

    // --- labels ---

    const STYLE: LabelStyle = LabelStyle {
        font_size: 11.0,
        line_height: 14.0,
        pad: 3.0,
        min_chars: 3,
    };
    const RINGS3: &[f64] = &[72.0, 122.0, 166.0, 205.0];

    fn segment(name: &str, size: u64, ring: u8, start: f64, end: f64) -> Segment {
        Segment {
            name: name.into(),
            size,
            ring,
            group: 0,
            start,
            end,
            id: None,
            dir: None,
            other: false,
        }
    }

    /// One ring of segments whose spans are proportional to `sizes`.
    fn ring_of(ring: u8, sizes: &[u64], name: &str) -> Vec<Segment> {
        let total: u64 = sizes.iter().sum();
        let mut cursor = 0.0;
        sizes
            .iter()
            .enumerate()
            .map(|(i, &size)| {
                let end = cursor + size as f64 / total as f64 * TAU;
                let seg = segment(&format!("{name}{i}"), size, ring, cursor, end);
                cursor = end;
                seg
            })
            .collect()
    }

    /// Every label: inside the chart, inside its own segment's ring and span, as wide as its
    /// text is estimated, a prefix of the segment's name, and clear of every other label.
    fn assert_labels_are_sound(segments: &[Segment], labels: &[Label]) {
        let outer = *RINGS3.last().unwrap();
        for (i, label) in labels.iter().enumerate() {
            let seg = &segments[label.segment];
            let ring = seg.ring as usize;
            let (left, top, right, bottom) = label.rect();
            for (x, y) in [(left, top), (right, top), (left, bottom), (right, bottom)] {
                let r = x.hypot(y);
                assert!(r <= outer, "{} leaves the chart", label.text);
                assert!(
                    r >= RINGS3[ring] && r <= RINGS3[ring + 1],
                    "{} leaves its ring",
                    label.text
                );
                if seg.end - seg.start < TAU - EPS {
                    let angle = x.atan2(-y).rem_euclid(TAU);
                    assert!(
                        angle >= seg.start && angle <= seg.end,
                        "{} leaves its segment",
                        label.text
                    );
                }
            }
            assert!((label.width - text_width(&label.text, STYLE.font_size)).abs() < EPS);
            assert_eq!(label.height, STYLE.line_height);
            assert!(seg.name.starts_with(label.text.trim_end_matches(ELLIPSIS)));
            for other in &labels[i + 1..] {
                assert!(!label.intersects(other), "{} / {}", label.text, other.text);
            }
        }
        assert!(
            labels
                .windows(2)
                .all(|pair| pair[0].segment < pair[1].segment)
        );
    }

    #[test]
    fn a_wide_segment_gets_its_name_and_a_thin_one_does_not() {
        // A quarter of the first ring, and a sliver of 1.5 degrees next to it.
        let segments = [
            segment("Library", 100, 0, 0.0, TAU / 4.0),
            segment("thin", 1, 0, TAU / 4.0, TAU / 4.0 + 1.5f64.to_radians()),
        ];
        let labels = labels(&segments, RINGS3, &STYLE);
        assert_eq!(labels.len(), 1);
        assert_eq!((labels[0].segment, labels[0].text.as_str()), (0, "Library"));
        // Centred on the middle of the segment: mid radius, 45 degrees.
        let (x, y) = polar(97.0, TAU / 8.0);
        assert!((labels[0].x - x).abs() < EPS && (labels[0].y - y).abs() < EPS);
        assert_labels_are_sound(&segments, &labels);

        // A ring thinner than a line of text carries no label, however long the arc.
        let flat: &[f64] = &[72.0, 82.0];
        assert!(super::labels(&segments, flat, &STYLE).is_empty());
        // A segment on a ring the bounds do not describe is skipped.
        assert!(super::labels(&[segment("x", 1, 5, 0.0, 1.0)], RINGS3, &STYLE).is_empty());
    }

    #[test]
    fn a_name_wider_than_its_segment_is_cut_to_the_width_that_fits() {
        let name = "a-rather-long-directory-name-that-never-fits-on-a-ring";
        // A segment of the second ring centred on 6 o'clock, where text runs along the arc.
        let kept = |degrees: f64| {
            let half = degrees.to_radians() / 2.0;
            let segments = [segment(name, 2, 1, TAU / 2.0 - half, TAU / 2.0 + half)];
            let labels = labels(&segments, RINGS3, &STYLE);
            assert_labels_are_sound(&segments, &labels);
            labels.first().map(|label| label.text.clone())
        };
        let chars = |text: &Option<String>| text.as_ref().map_or(0, |t| t.chars().count());
        // Too small for three characters and an ellipsis.
        assert_eq!(kept(4.0), None);
        let (narrow, medium, wide) = (kept(20.0), kept(40.0), kept(80.0));
        assert!(chars(&narrow) >= 4, "{narrow:?}");
        assert!(chars(&narrow) < chars(&medium), "{narrow:?} {medium:?}");
        assert!(chars(&medium) < chars(&wide), "{medium:?} {wide:?}");
        for text in [&narrow, &medium, &wide] {
            let text = text.as_ref().unwrap();
            assert!(text.ends_with(ELLIPSIS));
            assert!(name.starts_with(text.trim_end_matches(ELLIPSIS)));
        }

        // The cut follows the width exactly: each character needs its own width more.
        let width = |text: &str| text_width(text, STYLE.font_size);
        let fit = |available: f64| fit_text("abcdefgh", available, &STYLE);
        assert_eq!(fit(1_000.0).as_deref(), Some("abcdefgh"));
        assert_eq!(fit(width("abcdefgh")).as_deref(), Some("abcdefgh"));
        assert_eq!(
            fit(width("abcdefgh") - 0.1).as_deref(),
            Some("abcdef\u{2026}")
        );
        assert_eq!(
            fit(width("abcde\u{2026}")).as_deref(),
            Some("abcde\u{2026}")
        );
        assert_eq!(
            fit(width("abcde\u{2026}") - 0.1).as_deref(),
            Some("abcd\u{2026}")
        );
        assert_eq!(fit(width("abc\u{2026}")).as_deref(), Some("abc\u{2026}"));
        assert_eq!(fit(width("abc\u{2026}") - 0.1), None);
        assert_eq!(fit_text("", 100.0, &STYLE), None);
        // Wide characters count for more than Latin ones.
        assert!(text_width("\u{6587}\u{4ef6}", 11.0) > text_width("ab", 11.0));
    }

    #[test]
    fn labels_never_intersect_and_stay_inside_the_chart() {
        let many: Vec<u64> = (1..=30).collect();
        let layouts: Vec<Vec<Segment>> = vec![
            // The fixture tree, three rings.
            layout(&TREE, 0, 3, 0.0),
            // One child filling the whole ring.
            vec![segment("everything", 10, 0, 0.0, TAU)],
            // Halves, and uneven thirds on the ring outside them.
            [ring_of(0, &[1, 1], "half"), ring_of(1, &[5, 2, 1], "third")].concat(),
            // Many small segments on every ring.
            [
                ring_of(0, &many, "node_modules"),
                ring_of(1, &many, "cache"),
                ring_of(2, &many, "x"),
            ]
            .concat(),
            // 300 equal slivers: none is wide enough.
            ring_of(2, &[1; 300], "sliver"),
            // A few large segments among slivers.
            [
                ring_of(0, &[400, 1, 1, 1, 300, 1, 1, 200, 1], "Applications"),
                ring_of(1, &[90, 3, 3, 3, 60, 3, 40, 3, 3, 3, 3, 30], "Developer"),
                ring_of(2, &[7, 1, 9, 1, 1, 12, 1, 30, 1, 1, 5], "DerivedData"),
            ]
            .concat(),
        ];
        let mut counts = Vec::new();
        for segments in &layouts {
            let labels = labels(segments, RINGS3, &STYLE);
            assert_labels_are_sound(segments, &labels);
            counts.push(labels.len());
        }
        println!("labels per layout: {counts:?}");
        assert!(counts[0] >= 3, "the three largest of the fixture tree");
        assert_eq!((counts[1], counts[2], counts[4]), (1, 5, 0));
        // Among many small segments, the labelled ones are the larger ones.
        let crowded = &layouts[3];
        let labelled = labels(crowded, RINGS3, &STYLE);
        assert!(!labelled.is_empty() && labelled.len() < crowded.len());
        let smallest = labelled
            .iter()
            .map(|label| crowded[label.segment].size)
            .min()
            .unwrap();
        assert!(smallest > 5, "a sliver ({smallest} of 465) is labelled");
    }

    #[test]
    fn of_two_labels_that_would_collide_the_smaller_segment_loses_its() {
        // The same place on the chart twice: only one label can be there.
        let segments = [
            segment("small", 10, 0, 0.0, TAU / 4.0),
            segment("large", 20, 0, 0.0, TAU / 4.0),
        ];
        let labels = labels(&segments, RINGS3, &STYLE);
        assert_eq!(labels.len(), 1);
        assert_eq!((labels[0].segment, labels[0].text.as_str()), (1, "large"));
    }
}
