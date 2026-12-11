// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The workspace's arrangement: a tree of splits and views, walked flat
//! for Slint, which has no recursion.

use crate::ui::{DockDivider, DockSide, PaneKind, SeatBox};

pub const SEAT_MIN_W: f32 = 240.0;
pub const SEAT_MIN_H: f32 = 140.0;
/// The floor that holds where the one above cannot: enough of a seat left to
/// find its corner button with, which is the only way back from a layout that
/// has been squeezed too far.
pub const SEAT_MIN_GRAB: f32 = 64.0;
/// The gutter between the halves of a split, and the margin round the lot.
pub const SEAT_GAP: f32 = 8.0;

pub enum Dock {
    /// One view, filling its box.
    Leaf(PaneKind),
    /// Two nodes and the gutter between them. `columns` means side by side,
    /// which is a vertical gutter dragged left and right; `ratio` is the share
    /// of the usable extent — the box less the gutter — that the first takes.
    Split {
        columns: bool,
        ratio: f32,
        first: Box<Dock>,
        second: Box<Dock>,
    },
}

impl Dock {
    /// Move the timeline below the inspector in the legacy standard layout.
    /// Ratios and the upper panes are retained; other custom trees pass through.
    pub fn with_full_width_timeline(self) -> Self {
        match self {
            Self::Split {
                columns: true,
                ratio: width_ratio,
                first,
                second,
            } if matches!(second.as_ref(), Self::Leaf(PaneKind::Inspector)) => match *first {
                Self::Split {
                    columns: false,
                    ratio: height_ratio,
                    first: upper,
                    second: timeline,
                } if matches!(timeline.as_ref(), Self::Leaf(PaneKind::Timeline)) => Self::Split {
                    columns: false,
                    ratio: height_ratio,
                    first: Box::new(Self::Split {
                        columns: true,
                        ratio: width_ratio,
                        first: upper,
                        second,
                    }),
                    second: timeline,
                },
                first => Self::Split {
                    columns: true,
                    ratio: width_ratio,
                    first: Box::new(first),
                    second,
                },
            },
            other => other,
        }
    }

    pub fn leaf(kind: PaneKind) -> Box<Dock> {
        Box::new(Dock::Leaf(kind))
    }

    /// The node a path names, following each step into the first branch or the
    /// second. A path that runs past a leaf stops there, which cannot happen
    /// for a path this module produced.
    pub fn at(&self, path: &[bool]) -> &Dock {
        let Some((step, rest)) = path.split_first() else {
            return self;
        };
        match self {
            Dock::Split { first, second, .. } => {
                if *step {
                    second.at(rest)
                } else {
                    first.at(rest)
                }
            }
            leaf => leaf,
        }
    }

    pub fn at_mut(&mut self, path: &[bool]) -> &mut Dock {
        let Some((step, rest)) = path.split_first() else {
            return self;
        };
        match self {
            Dock::Split { first, second, .. } => {
                if *step {
                    second.at_mut(rest)
                } else {
                    first.at_mut(rest)
                }
            }
            leaf => leaf,
        }
    }

    /// The path to the nth leaf, counted in the same walk `lay_out` uses — so
    /// the number a seat carries and the number a drop reports are the same
    /// number. Paths rather than indices for the editing below, because an
    /// index is invalidated by a change elsewhere in the tree and a path is
    /// only invalidated by a change on its own way down.
    pub fn leaf_path(&self, index: usize) -> Option<Vec<bool>> {
        fn walk(node: &Dock, want: usize, seen: &mut usize, path: &mut Vec<bool>) -> bool {
            match node {
                Dock::Leaf(_) => {
                    if *seen == want {
                        return true;
                    }
                    *seen += 1;
                    false
                }
                Dock::Split { first, second, .. } => {
                    path.push(false);
                    if walk(first, want, seen, path) {
                        return true;
                    }
                    path.pop();
                    path.push(true);
                    if walk(second, want, seen, path) {
                        return true;
                    }
                    path.pop();
                    false
                }
            }
        }
        let (mut seen, mut path) = (0, Vec::new());
        walk(self, index, &mut seen, &mut path).then_some(path)
    }

    /// The same for the nth split — parent before children, which is the order
    /// `lay_out` numbers the gutters in.
    pub fn split_path(&self, index: usize) -> Option<Vec<bool>> {
        fn walk(node: &Dock, want: usize, seen: &mut usize, path: &mut Vec<bool>) -> bool {
            let Dock::Split { first, second, .. } = node else {
                return false;
            };
            if *seen == want {
                return true;
            }
            *seen += 1;
            path.push(false);
            if walk(first, want, seen, path) {
                return true;
            }
            path.pop();
            path.push(true);
            if walk(second, want, seen, path) {
                return true;
            }
            path.pop();
            false
        }
        let (mut seen, mut path) = (0, Vec::new());
        walk(self, index, &mut seen, &mut path).then_some(path)
    }

    /// Whether a view of this kind is anywhere in the tree.
    pub fn contains(&self, kind: PaneKind) -> bool {
        match self {
            Dock::Leaf(held) => *held == kind,
            Dock::Split { first, second, .. } => first.contains(kind) || second.contains(kind),
        }
    }

    /// Where the first view of this kind is, as a path from the root.
    pub fn path_of(&self, kind: PaneKind) -> Option<Vec<bool>> {
        match self {
            Dock::Leaf(held) => (*held == kind).then(Vec::new),
            Dock::Split { first, second, .. } => {
                let (step, mut path) = match first.path_of(kind) {
                    Some(path) => (false, path),
                    None => (true, second.path_of(kind)?),
                };
                path.insert(0, step);
                Some(path)
            }
        }
    }

    pub fn kind_at(&self, index: usize) -> Option<PaneKind> {
        match self.at(&self.leaf_path(index)?) {
            Dock::Leaf(kind) => Some(*kind),
            _ => None,
        }
    }

    /// Turn one leaf into a split, with a new view on the named side of it.
    /// Half and half: the seat being split is the only thing that knows how
    /// much room there is, and half of it is the answer that needs no rule.
    pub fn split_leaf(&mut self, path: &[bool], kind: PaneKind, side: DockSide) {
        let node = self.at_mut(path);
        let existing = Box::new(std::mem::replace(node, Dock::Leaf(kind)));
        let (columns, first, second) = match side {
            DockSide::Left => (true, Dock::leaf(kind), existing),
            DockSide::Right => (true, existing, Dock::leaf(kind)),
            DockSide::Top => (false, Dock::leaf(kind), existing),
            _ => (false, existing, Dock::leaf(kind)),
        };
        *node = Dock::Split {
            columns,
            ratio: 0.5,
            first,
            second,
        };
    }

    /// Take a leaf out, and let its sibling take the space — the split it was
    /// half of stops existing. A path with nothing above it is the whole tree,
    /// which cannot be removed: a window with no seats has nowhere to put
    /// anything back.
    pub fn remove_leaf(&mut self, path: &[bool]) {
        let Some((last, above)) = path.split_last() else {
            return;
        };
        let parent = self.at_mut(above);
        let survivor = match parent {
            Dock::Split { first, second, .. } => {
                let keep = if *last { first } else { second };
                std::mem::replace(keep.as_mut(), Dock::Leaf(PaneKind::Media))
            }
            _ => return,
        };
        *parent = survivor;
    }
}

/// The tree walked flat: a box per view, a box per gutter.
#[derive(Default)]
pub struct DockLayout {
    pub seats: Vec<SeatBox>,
    pub dividers: Vec<DockDivider>,
    /// The usable extent of each split — its box less the gutter — in the same
    /// order as `dividers`. A divider drag is a delta in pixels and a ratio is
    /// a fraction, and this is what converts between them.
    pub extents: Vec<f32>,
}

pub fn lay_out(node: &Dock, (x, y, w, h): (f32, f32, f32, f32), out: &mut DockLayout) {
    match node {
        Dock::Leaf(kind) => out.seats.push(SeatBox {
            index: out.seats.len() as i32,
            kind: *kind,
            x,
            y,
            width: w.max(0.0),
            height: h.max(0.0),
        }),
        Dock::Split {
            columns,
            ratio,
            first,
            second,
        } => {
            // The slot is taken before the children are walked, so a gutter's
            // number is its split's position in a parent-first walk — which is
            // what `split_path` counts and what a drag reports back.
            let index = out.dividers.len();
            out.dividers.push(DockDivider::default());
            out.extents.push(0.0);

            let along = if *columns { w } else { h };
            let usable = (along - SEAT_GAP).max(0.0);
            let head = (usable * ratio).clamp(0.0, usable);
            out.extents[index] = usable;
            out.dividers[index] = if *columns {
                DockDivider {
                    index: index as i32,
                    columns: true,
                    x: x + head,
                    y,
                    width: SEAT_GAP,
                    height: h.max(0.0),
                }
            } else {
                DockDivider {
                    index: index as i32,
                    columns: false,
                    x,
                    y: y + head,
                    width: w.max(0.0),
                    height: SEAT_GAP,
                }
            };

            if *columns {
                lay_out(first, (x, y, head, h), out);
                lay_out(second, (x + head + SEAT_GAP, y, usable - head, h), out);
            } else {
                lay_out(first, (x, y, w, head), out);
                lay_out(second, (x, y + head + SEAT_GAP, w, usable - head), out);
            }
        }
    }
}

/// The library, monitor and inspector across the top, with the timeline
/// spanning the full workspace underneath. The existing standard width
/// shares are retained; the timeline takes the lower 0.4 of the height.
pub fn default_dock() -> Dock {
    Dock::Split {
        columns: false,
        ratio: 0.6,
        first: Box::new(Dock::Split {
            columns: true,
            ratio: 0.78,
            first: Box::new(Dock::Split {
                columns: true,
                ratio: 0.32,
                first: Dock::leaf(PaneKind::Media),
                second: Dock::leaf(PaneKind::Preview),
            }),
            second: Dock::leaf(PaneKind::Inspector),
        }),
        second: Dock::leaf(PaneKind::Timeline),
    }
}

/// A dock as the settings file keeps it between runs: the same tree, with
/// each view by name, so a view renamed or added later fails one layout
/// and never the whole file.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SavedDock {
    Pane(String),
    Split {
        columns: bool,
        ratio: f32,
        first: Box<SavedDock>,
        second: Box<SavedDock>,
    },
}

/// Deeper than any arrangement a person builds by hand; a file claiming
/// more is not one CutSub wrote.
const SAVED_DEPTH: usize = 24;

fn pane_name(kind: PaneKind) -> &'static str {
    match kind {
        PaneKind::Media => "media",
        PaneKind::Preview => "preview",
        PaneKind::Inspector => "inspector",
        PaneKind::Timeline => "timeline",
        PaneKind::Keyframes => "keyframes",
        PaneKind::Speech => "speech",
    }
}

fn pane_of(name: &str) -> Option<PaneKind> {
    Some(match name {
        "media" => PaneKind::Media,
        "preview" => PaneKind::Preview,
        "inspector" => PaneKind::Inspector,
        "timeline" => PaneKind::Timeline,
        "keyframes" => PaneKind::Keyframes,
        "speech" => PaneKind::Speech,
        _ => return None,
    })
}

impl Dock {
    pub fn to_saved(&self) -> SavedDock {
        match self {
            Dock::Leaf(kind) => SavedDock::Pane(pane_name(*kind).to_owned()),
            Dock::Split {
                columns,
                ratio,
                first,
                second,
            } => SavedDock::Split {
                columns: *columns,
                ratio: *ratio,
                first: Box::new(first.to_saved()),
                second: Box::new(second.to_saved()),
            },
        }
    }

    /// The dock a saved one describes, or None when any of it does not read:
    /// a view this build does not know, a ratio that is not a number, a tree
    /// deeper than a hand could make. A ratio is pulled back inside the
    /// gutter's reach, so a seat cannot come back squeezed to nothing.
    pub fn from_saved(saved: &SavedDock) -> Option<Dock> {
        fn build(saved: &SavedDock, depth: usize) -> Option<Dock> {
            if depth > SAVED_DEPTH {
                return None;
            }
            Some(match saved {
                SavedDock::Pane(name) => Dock::Leaf(pane_of(name)?),
                SavedDock::Split {
                    columns,
                    ratio,
                    first,
                    second,
                } => {
                    if !ratio.is_finite() {
                        return None;
                    }
                    Dock::Split {
                        columns: *columns,
                        ratio: ratio.clamp(0.05, 0.95),
                        first: Box::new(build(first, depth + 1)?),
                        second: Box::new(build(second, depth + 1)?),
                    }
                }
            })
        }
        build(saved, 0)
    }
}

/// The top edge of a row, measured down the stack from the first lane.
/// The dock a narrow window shows: the monitor over the timeline, and
/// nothing beside either. The library and the inspector are a switch away
/// on each seat - see `PaneSwitcher` - which on a phone is how they are
/// reached in every editor: one at a time, in the space the picture had.
pub fn compact_dock() -> Dock {
    Dock::Split {
        columns: false,
        ratio: 0.5,
        first: Dock::leaf(PaneKind::Preview),
        second: Dock::leaf(PaneKind::Timeline),
    }
}

pub fn row_top(heights: &[f32], row: i32) -> f32 {
    heights.iter().take(row.max(0) as usize).sum()
}

/// The row a point down the stack falls in, clamped to the stack.
pub fn row_at(heights: &[f32], y: f32) -> i32 {
    let mut top = 0.0;
    for (row, height) in heights.iter().enumerate() {
        top += height;
        if y < top {
            return row as i32;
        }
    }
    (heights.len() as i32 - 1).max(0)
}

/// The row whose top edge is nearest a point down the stack.
///
/// What a *move* wants, and not the same question as `row_at`: dragging a clip
/// halfway into the lane below should put it there, which is the rounding the
/// old `delta / lane-height` did for free back when every lane was one height.
pub fn nearest_row(heights: &[f32], y: f32) -> i32 {
    let (mut top, mut best, mut best_distance) = (0.0_f32, 0_i32, f32::MAX);
    for (row, height) in heights.iter().enumerate() {
        let distance = (top - y).abs();
        if distance < best_distance {
            best_distance = distance;
            best = row as i32;
        }
        top += height;
    }
    best
}

/// The nearest row, or the empty row immediately above or below the stack.
///
/// A clip dragged into either empty band needs a real destination even though
/// no lane exists there yet; the edit layer creates a typed lane on release.
pub fn nearest_row_or_edge(heights: &[f32], y: f32) -> i32 {
    if heights.is_empty() {
        return -1;
    }
    if y < 0.0 {
        return -1;
    }
    let bottom: f32 = heights.iter().sum();
    if y > bottom {
        heights.len() as i32
    } else {
        nearest_row(heights, y)
    }
}

#[cfg(test)]
mod saved_tests {
    use super::*;

    #[test]
    fn the_default_timeline_spans_the_workspace_at_every_window_size() {
        for (width, height) in [(640.0, 480.0), (1424.0, 777.0), (2560.0, 1440.0)] {
            let mut layout = DockLayout::default();
            lay_out(&default_dock(), (0.0, 0.0, width, height), &mut layout);
            let timeline = layout
                .seats
                .iter()
                .find(|seat| seat.kind == PaneKind::Timeline)
                .unwrap();
            let inspector = layout
                .seats
                .iter()
                .find(|seat| seat.kind == PaneKind::Inspector)
                .unwrap();
            assert_eq!(timeline.x, 0.0);
            assert_eq!(
                timeline.width, width,
                "timeline must reach both workspace edges"
            );
            assert!((inspector.y + inspector.height + SEAT_GAP - timeline.y).abs() < 0.01);
        }
    }

    #[test]
    fn nearest_row_or_edge_names_the_empty_row_beyond_the_stack() {
        let heights = [72.0, 53.333332, 29.333334];
        assert_eq!(nearest_row_or_edge(&heights, -10.0), -1);
        assert_eq!(nearest_row_or_edge(&heights, heights.iter().sum()), 2);
        assert_eq!(
            nearest_row_or_edge(&heights, heights.iter().sum::<f32>() + 10.0),
            3
        );
    }

    fn legacy_standard_dock() -> Dock {
        Dock::Split {
            columns: true,
            ratio: 0.8436482,
            first: Box::new(Dock::Split {
                columns: false,
                ratio: 0.6,
                first: Box::new(Dock::Split {
                    columns: true,
                    ratio: 0.35242185,
                    first: Dock::leaf(PaneKind::Media),
                    second: Dock::leaf(PaneKind::Preview),
                }),
                second: Dock::leaf(PaneKind::Timeline),
            }),
            second: Dock::leaf(PaneKind::Inspector),
        }
    }

    #[test]
    fn saved_standard_layout_extends_only_the_timeline_and_shortens_the_inspector() {
        let old = legacy_standard_dock();
        let mut before = DockLayout::default();
        lay_out(&old, (0.0, 0.0, 1424.0, 777.0), &mut before);
        let migrated = old.with_full_width_timeline();
        let mut after = DockLayout::default();
        lay_out(&migrated, (0.0, 0.0, 1424.0, 777.0), &mut after);
        assert_eq!(after.seats.len(), 4);
        for kind in [PaneKind::Media, PaneKind::Preview] {
            let was = before.seats.iter().find(|seat| seat.kind == kind).unwrap();
            let now = after.seats.iter().find(|seat| seat.kind == kind).unwrap();
            assert_eq!(
                (now.x, now.y, now.width, now.height),
                (was.x, was.y, was.width, was.height)
            );
        }
        let timeline = after
            .seats
            .iter()
            .find(|seat| seat.kind == PaneKind::Timeline)
            .unwrap();
        let inspector = after
            .seats
            .iter()
            .find(|seat| seat.kind == PaneKind::Inspector)
            .unwrap();
        let old_inspector = before
            .seats
            .iter()
            .find(|seat| seat.kind == PaneKind::Inspector)
            .unwrap();
        assert_eq!(timeline.x, 0.0);
        assert_eq!(timeline.width, 1424.0);
        assert_eq!(
            (inspector.x, inspector.width),
            (old_inspector.x, old_inspector.width)
        );
        assert!((inspector.y + inspector.height + SEAT_GAP - timeline.y).abs() < 0.01);
        let saved = migrated.to_saved();
        assert_eq!(
            migrated.with_full_width_timeline().to_saved(),
            saved,
            "normalization must be idempotent"
        );
    }

    #[test]
    fn unrelated_custom_layouts_are_not_rearranged() {
        let custom = Dock::Split {
            columns: true,
            ratio: 0.7,
            first: Dock::leaf(PaneKind::Timeline),
            second: Dock::leaf(PaneKind::Speech),
        };
        let saved = custom.to_saved();
        assert_eq!(custom.with_full_width_timeline().to_saved(), saved);
    }

    #[test]
    fn a_dock_comes_back_as_it_was_saved() {
        let saved = default_dock().to_saved();
        let json = serde_json::to_string(&saved).unwrap();
        let read: SavedDock = serde_json::from_str(&json).unwrap();
        assert_eq!(Dock::from_saved(&read).unwrap().to_saved(), saved);
    }

    #[test]
    fn a_view_is_found_by_its_kind_and_taken_out_by_that_path() {
        let mut dock = default_dock();
        let path = dock.path_of(PaneKind::Inspector).unwrap();
        assert!(matches!(dock.at(&path), Dock::Leaf(PaneKind::Inspector)));
        let timeline = dock.path_of(PaneKind::Timeline).unwrap();
        dock.split_leaf(&timeline, PaneKind::Speech, DockSide::Right);
        let speech = dock.path_of(PaneKind::Speech).unwrap();
        assert!(matches!(dock.at(&speech), Dock::Leaf(PaneKind::Speech)));
        dock.remove_leaf(&speech);
        assert!(!dock.contains(PaneKind::Speech));
        assert!(dock.path_of(PaneKind::Speech).is_none());
        assert_eq!(dock.to_saved(), default_dock().to_saved());
    }

    #[test]
    fn a_saved_dock_that_does_not_read_is_none() {
        let unknown = SavedDock::Split {
            columns: true,
            ratio: 0.5,
            first: Box::new(SavedDock::Pane("media".into())),
            second: Box::new(SavedDock::Pane("mixer".into())),
        };
        assert!(Dock::from_saved(&unknown).is_none());
        let nan = SavedDock::Split {
            columns: true,
            ratio: f32::NAN,
            first: Box::new(SavedDock::Pane("media".into())),
            second: Box::new(SavedDock::Pane("preview".into())),
        };
        assert!(Dock::from_saved(&nan).is_none());
    }

    #[test]
    fn a_squeezed_ratio_is_pulled_back() {
        let squeezed = SavedDock::Split {
            columns: false,
            ratio: 0.0,
            first: Box::new(SavedDock::Pane("preview".into())),
            second: Box::new(SavedDock::Pane("timeline".into())),
        };
        let Some(Dock::Split { ratio, .. }) = Dock::from_saved(&squeezed) else {
            panic!("a split reads as a split");
        };
        assert!(ratio >= 0.05);
    }
}
