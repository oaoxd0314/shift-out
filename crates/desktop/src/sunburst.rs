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

/// One innermost-ring segment given by the caller instead of read from a parent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    pub name: String,
    pub size: u64,
    /// The directory the segment stands for: it opens on a click and its children fill the
    /// rings outside it. `None` for a synthetic entry, which has nothing below it.
    pub dir: Option<u32>,
}

/// Like [`layout`] for a first ring that is not the children of one node: `roots` are laid
/// out on ring 0 exactly as given, in that order, each with its own colour group, and none
/// is merged however narrow. A root without a directory is drawn as an "Other" segment.
/// Below each directory the rings are those [`layout`] would draw. Roots of size 0 are left
/// out.
pub fn layout_roots(
    source: &dyn Source,
    roots: &[Root],
    rings: u8,
    min_angle: f64,
) -> Vec<Segment> {
    let mut segments = Vec::new();
    let roots: Vec<&Root> = roots.iter().filter(|root| root.size > 0).collect();
    let total: u64 = roots.iter().map(|root| root.size).sum();
    if rings == 0 || total == 0 {
        return segments;
    }
    let mut cursor = 0.0;
    for (group, root) in roots.iter().enumerate() {
        let end = if group + 1 == roots.len() {
            TAU
        } else {
            cursor + root.size as f64 / total as f64 * TAU
        };
        segments.push(Segment {
            name: root.name.clone(),
            size: root.size,
            ring: 0,
            group,
            start: cursor,
            end,
            dir: root.dir,
            other: root.dir.is_none(),
        });
        if let Some(dir) = root.dir
            && rings > 1
        {
            place(
                source,
                dir,
                (cursor, end),
                1,
                Some(group),
                rings,
                min_angle,
                &mut segments,
            );
        }
        cursor = end;
    }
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
            dir: None,
            other: true,
        });
    }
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

    fn root(name: &str, size: u64, dir: Option<u32>) -> Root {
        Root {
            name: name.into(),
            size,
            dir,
        }
    }

    #[test]
    fn given_roots_are_the_first_ring_in_their_order() {
        // Not the children of one node, and not in size order: C, then A, then a synthetic.
        let roots = [
            root("C", 25, Some(3)),
            root("A", 50, Some(1)),
            root("rest", 25, None),
        ];
        let segs = layout_roots(&TREE, &roots, 3, 0.0);
        let inner = ring(&segs, 0);
        let got: Vec<(&str, u64, Option<u32>, usize)> = inner
            .iter()
            .map(|s| (s.name.as_str(), s.size, s.dir, s.group))
            .collect();
        assert_eq!(
            got,
            [
                ("C", 25, Some(3), 0),
                ("A", 50, Some(1), 1),
                ("rest", 25, None, 2)
            ]
        );
        assert!(inner[0].start.abs() < EPS && (inner[2].end - TAU).abs() < EPS);
        assert!((inner[1].end - inner[1].start - TAU / 2.0).abs() < EPS);
        for pair in inner.windows(2) {
            assert!((pair[0].end - pair[1].start).abs() < EPS);
        }
        // Only the synthetic root is an "Other" segment, and nothing is drawn below it.
        let flags: Vec<bool> = inner.iter().map(|s| s.other).collect();
        assert_eq!(flags, [false, false, true]);
        assert!(segs.iter().filter(|s| s.ring > 0).all(|s| s.group != 2));

        // Below a directory: the same rings `layout` draws, inside its span and group.
        let a = inner[1];
        for name in ["A1", "A2", "A2x"] {
            let kid = segs.iter().find(|s| s.name == name).unwrap();
            assert!(kid.start >= a.start - EPS && kid.end <= a.end + EPS);
            assert_eq!(kid.group, a.group);
        }
        assert_eq!(segs.iter().find(|s| s.name == "A2").unwrap().dir, Some(5));
        assert!(segs.iter().any(|s| s.name == "A2x" && s.ring == 2));
        assert!(
            layout_roots(&TREE, &roots, 1, 0.0)
                .iter()
                .all(|s| s.ring == 0)
        );
    }

    #[test]
    fn given_roots_are_never_merged_and_empty_ones_are_left_out() {
        // The small root is far below the minimum angle and is still its own segment.
        let roots = [
            root("big", 1_000_000, Some(1)),
            root("small", 1, Some(2)),
            root("nothing", 0, Some(3)),
        ];
        let segs = layout_roots(&TREE, &roots, 1, 20f64.to_radians());
        let names: Vec<&str> = segs.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["big", "small"]);
        assert!(segs.iter().all(|s| !s.other));
        assert!((segs[1].end - TAU).abs() < EPS);
        // Deeper rings still merge as usual: C1 is below 20 degrees of C's half circle.
        let deep = layout_roots(&TREE, &[root("C", 25, Some(3))], 2, 80f64.to_radians());
        assert!(deep.iter().any(|s| s.ring == 1 && s.other));

        assert!(layout_roots(&TREE, &[], 3, 0.0).is_empty());
        assert!(layout_roots(&TREE, &[root("nothing", 0, None)], 3, 0.0).is_empty());
    }
}
