// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Where things go: free lanes, gaps, new lanes, and moving what follows
//! along a lane.

use std::collections::BTreeSet;

use crate::id::TypedId;
use crate::model::{
    Content, Item, ItemId, Lane, LaneId, LaneKind, MediaKind, Model, OrderKey, SequenceId, Take,
};
use crate::time::{Tick, TickDur, TickLen};

use super::{Applied, CommandError, Ed};
use crate::{ChangeSet, Document, Origin};

/// Organizes typed rows and removes empty auxiliary rows when a session opens.
/// Saving remains the caller's choice; clip ids and timing are retained.
pub fn normalize_tracks(document: &Document<Model>) -> Result<Document<Model>, CommandError> {
    let mut draft = document.begin("Organize tracks", Origin(0));
    let ids = draft.lanes.iter().map(|(id, _)| id).collect();
    let sequences = draft.sequences.ids().collect();
    let mut ed = Ed {
        d: &mut draft,
        out: Applied::default(),
    };
    ed.normalize_lanes(ids)?;
    ed.remove_empty_lanes(sequences)?;
    if draft.changes().is_empty() {
        return Ok(document.clone());
    }
    draft
        .commit()
        .map(|commit| commit.into_document())
        .map_err(|error| CommandError::Refused(format!("Could not organize tracks: {error:?}")))
}

/// Where a new lane goes in its sequence's stack.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Stack {
    /// Above every other.
    Top,
    /// Under every other.
    Bottom,
    /// Just above this one.
    Above(LaneId),
}

/// A sequence's lanes, bottom first.
pub(crate) fn lanes(m: &Model, sequence: SequenceId) -> Vec<LaneId> {
    m.lanes.index().of(sequence).map(|(id, _)| id).collect()
}

/// Whether nothing but `except` is on a lane over `[start, start + len)`.
pub(crate) fn is_free(
    m: &Model,
    lane: LaneId,
    start: Tick,
    len: TickLen,
    except: &[ItemId],
) -> bool {
    let end = start + len;
    m.items
        .index()
        .overlapping(lane, start, end)
        .iter()
        .all(|(id, _, _)| except.contains(id))
}

/// The first place at or after `from` where `len` fits on a lane.
pub(crate) fn gap_from(
    m: &Model,
    lane: LaneId,
    from: Tick,
    len: TickLen,
    except: &[ItemId],
) -> Tick {
    let mut at = from;
    loop {
        let end = at + len;
        let blocking = m
            .items
            .index()
            .overlapping(lane, at, end)
            .into_iter()
            .filter(|(id, _, _)| !except.contains(id))
            .map(|(_, _, end)| end)
            .max();
        match blocking {
            Some(end) => at = end,
            None => return at,
        }
    }
}

/// The nearest place to `want` where `len` fits on a lane, not before
/// zero: the first gap after, or the last before, whichever is nearer.
pub(crate) fn nearest_gap(
    m: &Model,
    lane: LaneId,
    want: Tick,
    len: TickLen,
    except: &[ItemId],
) -> Tick {
    let after = gap_from(m, lane, want, len, except);
    // Walk back over what is in the way.
    let mut at = want;
    let mut before = None;
    for _ in 0..10_000 {
        if at < Tick::ZERO {
            break;
        }
        let blocking = m
            .items
            .index()
            .overlapping(lane, at, at + len)
            .into_iter()
            .filter(|(id, _, _)| !except.contains(id))
            .map(|(_, start, _)| start)
            .min();
        match blocking {
            None => {
                before = Some(at);
                break;
            }
            Some(start) => match start.checked_sub(len) {
                Some(next) if next < at => at = next,
                _ => break,
            },
        }
    }
    match before {
        Some(before) if want - before < after - want => before,
        _ => after,
    }
}

impl Ed<'_> {
    /// A new lane in a sequence's stack.
    pub(crate) fn new_lane(
        &mut self,
        sequence: SequenceId,
        at: Stack,
    ) -> Result<LaneId, CommandError> {
        self.new_lane_at(sequence, at, LaneKind::Legacy)
    }

    /// A new lane in the canonical group for its kind.
    pub(crate) fn new_typed_lane(
        &mut self,
        sequence: SequenceId,
        kind: LaneKind,
    ) -> Result<LaneId, CommandError> {
        let below = lanes(self.d, sequence)
            .into_iter()
            .filter(|id| {
                self.d
                    .lanes
                    .get(*id)
                    .is_some_and(|lane| lane.kind.stack_order() <= kind.stack_order())
            })
            .last();
        let at = below.map_or(Stack::Bottom, Stack::Above);
        self.new_lane_at(sequence, at, kind)
    }

    fn new_lane_at(
        &mut self,
        sequence: SequenceId,
        at: Stack,
        kind: LaneKind,
    ) -> Result<LaneId, CommandError> {
        let keys: Vec<(LaneId, OrderKey)> = self
            .d
            .lanes
            .index()
            .of(sequence)
            .map(|(id, key)| (id, key.clone()))
            .collect();
        let order = match at {
            Stack::Top => OrderKey::between(keys.last().map(|(_, k)| k), None),
            Stack::Bottom => OrderKey::between(None, keys.first().map(|(_, k)| k)),
            Stack::Above(lane) => {
                let here = keys.iter().position(|(id, _)| *id == lane);
                match here {
                    Some(here) => {
                        OrderKey::between(Some(&keys[here].1), keys.get(here + 1).map(|(_, k)| k))
                    }
                    None => OrderKey::between(keys.last().map(|(_, k)| k), None),
                }
            }
        };
        let order = order.unwrap_or_else(OrderKey::middle);
        let id: LaneId = self.mint()?;
        self.d
            .lanes
            .insert(id, Lane::typed(sequence, order, kind))?;
        Ok(id)
    }

    /// Orders the stack by lane kind while retaining the order within each
    /// kind. Audio stays below the picture row; captions and overlays stay
    /// above it.
    pub(crate) fn sort_lanes_by_kind(&mut self, sequence: SequenceId) -> Result<(), CommandError> {
        let original = lanes(self.d, sequence);
        let mut ids = original.clone();
        ids.sort_by_key(|id| {
            self.d
                .lanes
                .get(*id)
                .map_or(u8::MAX, |lane| lane.kind.stack_order())
        });
        if ids == original {
            return Ok(());
        }
        let mut below: Option<OrderKey> = None;
        for id in ids {
            let order = OrderKey::between(below.as_ref(), None).unwrap_or_else(OrderKey::middle);
            let same = self.d.lanes.get(id).is_some_and(|lane| lane.order == order);
            if !same {
                self.d.lanes.update(id, |lane| lane.order = order.clone())?;
            }
            below = Some(order);
        }
        Ok(())
    }

    pub(crate) fn item_lane_kind(&self, item: &Item) -> LaneKind {
        match &item.content {
            Content::Media(cut) => match self.d.media.get(cut.media).map(|media| &media.kind) {
                Some(MediaKind::Video) if cut.take == Take::Sound => LaneKind::Audio,
                Some(MediaKind::Video | MediaKind::Image) => LaneKind::Video,
                Some(MediaKind::Audio) => LaneKind::Audio,
                Some(MediaKind::Unknown(_)) | None => LaneKind::Overlay,
            },
            Content::Nest(_) => LaneKind::Video,
            Content::Title(_) => LaneKind::Text,
            Content::Shape(_) | Content::Layer | Content::Transition(_) => LaneKind::Overlay,
            Content::SoundLayer => LaneKind::Audio,
            Content::Unknown { .. } => LaneKind::Overlay,
        }
    }

    /// Only structural changes can affect a row's content group. Knob and
    /// text edits do not walk the project's clips or rewrite order keys.
    pub(crate) fn normalize_changed_lanes(&mut self) -> Result<(), CommandError> {
        let changes = self.d.changes();
        let mut ids: BTreeSet<LaneId> = changes.lanes.added.iter().map(|(id, _)| *id).collect();
        ids.extend(changes.items.added.iter().map(|(_, item)| item.lane));
        for change in &changes.items.replaced {
            if change.old.lane != change.new.lane
                || self.item_lane_kind(&change.old) != self.item_lane_kind(&change.new)
            {
                ids.insert(change.new.lane);
            }
        }
        for change in &changes.media.replaced {
            if change.old.kind != change.new.kind {
                ids.extend(
                    self.d
                        .items
                        .index()
                        .using_media(change.id)
                        .filter_map(|id| self.d.items.get(id).map(|item| item.lane)),
                );
            }
        }
        self.normalize_lanes(ids.into_iter().collect())?;

        // A whole batch is normalized before any rows disappear: another
        // command in that batch may still put a clip back on an emptied row.
        // Ordinary knob edits never scan the stack for empty rows.
        let changes = self.d.changes();
        // An insertion may be the first part of a paste whose destination
        // is still empty. Only removal or a lane move can vacate a row.
        let mut touched: BTreeSet<LaneId> = changes
            .items
            .removed
            .iter()
            .map(|(_, item)| item.lane)
            .collect();
        for change in &changes.items.replaced {
            if change.old.lane != change.new.lane {
                touched.insert(change.old.lane);
                touched.insert(change.new.lane);
            }
        }
        let sequences = touched
            .into_iter()
            .filter_map(|id| self.d.lanes.get(id).map(|lane| lane.sequence))
            .collect();
        self.remove_empty_lanes(sequences)
    }

    /// Empty auxiliary rows have no place in the timeline. Keep the main
    /// picture row for linkage, or one row in a sequence without a picture
    /// row, and leave unknown future row kinds untouched.
    fn remove_empty_lanes(&mut self, sequences: BTreeSet<SequenceId>) -> Result<(), CommandError> {
        for sequence in sequences {
            let rows = lanes(self.d, sequence);
            let occupied: BTreeSet<LaneId> = rows
                .iter()
                .copied()
                .filter(|id| self.d.items.index().on_lane(*id).next().is_some())
                .collect();
            let anchor = rows
                .iter()
                .copied()
                .find(|id| {
                    self.d
                        .lanes
                        .get(*id)
                        .is_some_and(|lane| lane.kind == LaneKind::Video)
                })
                .or_else(|| occupied.first().copied())
                .or_else(|| rows.first().copied());
            for id in rows {
                if Some(id) == anchor || occupied.contains(&id) {
                    continue;
                }
                if self
                    .d
                    .lanes
                    .get(id)
                    .is_some_and(|lane| matches!(lane.kind, LaneKind::Unknown(_)))
                {
                    continue;
                }
                self.d.lanes.remove(id)?;
            }
        }
        Ok(())
    }

    fn normalize_lanes(&mut self, ids: Vec<LaneId>) -> Result<(), CommandError> {
        let mut sequences = BTreeSet::new();
        for id in ids {
            let Some(home) = self.d.lanes.get(id).cloned() else {
                continue;
            };
            if matches!(home.kind, LaneKind::Unknown(_)) {
                continue;
            }
            sequences.insert(home.sequence);
            let items: Vec<_> = self
                .d
                .items
                .index()
                .on_lane(id)
                .filter_map(|(id, _, _)| self.d.items.get(id).cloned().map(|item| (id, item)))
                .collect();
            let legacy = home.kind == LaneKind::Legacy;
            let kind = if legacy {
                if home.captions.is_some() || home.subtitle_track.is_some() {
                    LaneKind::Text
                } else {
                    items
                        .first()
                        .map_or(LaneKind::Video, |(_, item)| self.item_lane_kind(item))
                }
            } else {
                home.kind.clone()
            };
            if legacy {
                self.d.lanes.update(id, |lane| lane.kind = kind.clone())?;
            }
            let mut split: Vec<(LaneKind, LaneId)> = Vec::new();
            for (item_id, item) in items {
                let expected = self.item_lane_kind(&item);
                if expected == kind {
                    continue;
                }
                let target = if legacy {
                    if let Some((_, target)) = split.iter().find(|(kind, _)| *kind == expected) {
                        *target
                    } else {
                        let target = self.new_typed_lane(home.sequence, expected.clone())?;
                        self.d.lanes.update(target, |lane| {
                            lane.visible = home.visible;
                            lane.muted = home.muted;
                            if expected == LaneKind::Text {
                                lane.captions.clone_from(&home.captions);
                                lane.subtitle_track.clone_from(&home.subtitle_track);
                            }
                        })?;
                        split.push((expected, target));
                        target
                    }
                } else {
                    self.lane_for_kind(home.sequence, expected, item.start, item.len, None)?
                };
                self.update(item_id, |item| item.lane = target)?;
            }
        }
        for sequence in sequences {
            self.sort_lanes_by_kind(sequence)?;
        }
        Ok(())
    }

    /// Finds a free row of `kind`, or creates one in its canonical stack
    /// position. `preferred` is retained when it already has the right kind.
    pub(crate) fn lane_for_kind(
        &mut self,
        sequence: SequenceId,
        kind: LaneKind,
        start: Tick,
        len: TickLen,
        preferred: Option<LaneId>,
    ) -> Result<LaneId, CommandError> {
        if let Some(lane) = preferred
            && self.d.lanes.get(lane).is_some_and(|lane| lane.kind == kind)
            && is_free(self.d, lane, start, len, &[])
        {
            return Ok(lane);
        }
        if let Some(lane) = lanes(self.d, sequence).into_iter().find(|id| {
            self.d.lanes.get(*id).is_some_and(|lane| lane.kind == kind)
                && is_free(self.d, *id, start, len, &[])
        }) {
            return Ok(lane);
        }
        self.new_typed_lane(sequence, kind)
    }

    /// The lowest lane free over a span, or a new one on top.
    pub(crate) fn first_free(
        &mut self,
        sequence: SequenceId,
        start: Tick,
        len: TickLen,
    ) -> Result<LaneId, CommandError> {
        let free = lanes(self.d, sequence)
            .into_iter()
            .find(|lane| is_free(self.d, *lane, start, len, &[]));
        match free {
            Some(lane) => Ok(lane),
            None => self.new_lane(sequence, Stack::Top),
        }
    }

    /// The first lane free over a span above the highest one with
    /// something in it there, or a new one on top.
    pub(crate) fn first_free_above(
        &mut self,
        sequence: SequenceId,
        start: Tick,
        len: TickLen,
    ) -> Result<LaneId, CommandError> {
        let all = lanes(self.d, sequence);
        let highest = all
            .iter()
            .rposition(|lane| !is_free(self.d, *lane, start, len, &[]));
        let from = highest.map_or(0, |at| at + 1);
        match all.get(from) {
            Some(lane) => Ok(*lane),
            None => self.new_lane(sequence, Stack::Top),
        }
    }

    /// The first lane above `lane` (it included) free over a span, or a
    /// new one on top.
    pub(crate) fn free_from(
        &mut self,
        lane: LaneId,
        start: Tick,
        len: TickLen,
        except: &[ItemId],
    ) -> Result<LaneId, CommandError> {
        let sequence = self.sequence_of(lane)?;
        let all = lanes(self.d, sequence);
        let from = all.iter().position(|l| *l == lane).unwrap_or(0);
        let free = all[from..]
            .iter()
            .find(|l| is_free(self.d, **l, start, len, except))
            .copied();
        match free {
            Some(lane) => Ok(lane),
            None => self.new_lane(sequence, Stack::Top),
        }
    }

    /// A lane named for a placement: it, if free over the span; a new
    /// lane just above it if not. With none named, the lowest free, or
    /// with `above` the first free above everything there.
    pub(crate) fn lane_for(
        &mut self,
        lane: Option<LaneId>,
        above: bool,
        start: Tick,
        len: TickLen,
    ) -> Result<LaneId, CommandError> {
        match lane {
            Some(lane) => {
                let sequence = self.sequence_of(lane)?;
                if is_free(self.d, lane, start, len, &[]) {
                    Ok(lane)
                } else {
                    self.new_lane(sequence, Stack::Above(lane))
                }
            }
            None => {
                let sequence = self.showing()?;
                if above {
                    self.first_free_above(sequence, start, len)
                } else {
                    self.first_free(sequence, start, len)
                }
            }
        }
    }

    /// Puts a new item in, under a new id.
    pub(crate) fn insert_item(&mut self, mut item: Item) -> Result<ItemId, CommandError> {
        let sequence = self.sequence_of(item.lane)?;
        let kind = self.item_lane_kind(&item);
        let lane_kind = self
            .d
            .lanes
            .get(item.lane)
            .map(|lane| lane.kind.clone())
            .ok_or(CommandError::Gone {
                what: "lane",
                id: item.lane.any(),
            })?;
        if lane_kind == LaneKind::Legacy {
            let existing = self
                .d
                .items
                .index()
                .on_lane(item.lane)
                .map(|(id, _, _)| id)
                .filter_map(|id| self.d.items.get(id))
                .all(|other| self.item_lane_kind(other) == kind);
            if existing {
                self.d
                    .lanes
                    .update(item.lane, |lane| lane.kind = kind.clone())?;
                self.sort_lanes_by_kind(sequence)?;
            } else {
                item.lane =
                    self.lane_for_kind(sequence, kind.clone(), item.start, item.len, None)?;
            }
        } else if lane_kind != kind {
            item.lane = self.lane_for_kind(sequence, kind, item.start, item.len, None)?;
        }
        let id: ItemId = self.mint()?;
        if let Some(meta) = &mut item.subtitle {
            meta.cue_key = id.to_string();
            meta.stale = true;
        }
        self.d.items.insert(id, item)?;
        Ok(id)
    }

    /// Moves every item on a lane that starts at or after `at`, but those
    /// in `except`, by `by`. A move left stops where the first of them
    /// meets what stays, or zero. With `linked`, and the lane the main
    /// lane of a sequence whose linkage is on, every other lane of the
    /// sequence moves the same way, each as far as it can.
    pub(crate) fn ripple(
        &mut self,
        lane: LaneId,
        at: Tick,
        by: TickDur,
        linked: bool,
        except: &[ItemId],
    ) -> Result<(), CommandError> {
        if by == TickDur::ZERO {
            return Ok(());
        }
        let sequence = self.sequence_of(lane)?;
        let mut moving = vec![lane];
        let all = lanes(self.d, sequence);
        let linkage = self.d.sequences.get(sequence).is_some_and(|s| s.linkage);
        let main = all
            .iter()
            .find(|id| {
                self.d
                    .lanes
                    .get(**id)
                    .is_some_and(|lane| lane.kind == LaneKind::Video)
            })
            .or_else(|| all.first());
        if linked && linkage && main == Some(&lane) {
            moving.extend(all.iter().copied().filter(|l| *l != lane));
        }
        for lane in moving {
            self.shift_lane(lane, at, by, except)?;
        }
        Ok(())
    }

    fn shift_lane(
        &mut self,
        lane: LaneId,
        at: Tick,
        by: TickDur,
        except: &[ItemId],
    ) -> Result<(), CommandError> {
        let on: Vec<(ItemId, Tick, Tick)> = self.d.items.index().on_lane(lane).collect();
        let movers: Vec<(ItemId, Tick)> = on
            .iter()
            .filter(|(id, start, _)| *start >= at && !except.contains(id))
            .map(|(id, start, _)| (*id, *start))
            .collect();
        let Some(first) = movers.iter().map(|(_, s)| *s).min() else {
            return Ok(());
        };
        let mut by = by;
        if by < TickDur::ZERO {
            let movers: BTreeSet<ItemId> = movers.iter().map(|(id, _)| *id).collect();
            let floor = on
                .iter()
                .filter(|(id, start, _)| {
                    !movers.contains(id) && *start < first && !except.contains(id)
                })
                .map(|(_, _, end)| *end)
                .max()
                .unwrap_or(Tick::ZERO)
                .max(Tick::ZERO);
            let room = first - floor;
            if room < TickDur::ZERO {
                return Ok(());
            }
            if -by > room {
                by = -room;
            }
        }
        if by == TickDur::ZERO {
            return Ok(());
        }
        for (id, start) in movers {
            self.update(id, |item| item.start = start + by)?;
        }
        Ok(())
    }

    /// Takes away the transitions of a sequence left over nothing.
    pub(crate) fn sweep_transitions(&mut self, sequence: SequenceId) -> Result<(), CommandError> {
        let all = lanes(self.d, sequence);
        let mut gone = Vec::new();
        for (at, lane) in all.iter().enumerate() {
            for (id, start, end) in self.d.items.index().transitions_on(*lane) {
                let beneath = all[..at].iter().any(|below| {
                    self.d
                        .items
                        .index()
                        .overlapping(*below, start, end)
                        .iter()
                        .any(|(other, _, _)| {
                            self.d.items.get(*other).is_some_and(|i| !i.is_transition())
                        })
                });
                if !beneath {
                    gone.push(id);
                }
            }
        }
        for id in gone {
            self.take_out(id)?;
        }
        Ok(())
    }

    /// Takes an item out, untying what was tied to it.
    pub(crate) fn take_out(&mut self, id: ItemId) -> Result<(), CommandError> {
        if !self.d.items.contains(id) {
            return Ok(());
        }
        let tied: Vec<ItemId> = self.d.items.index().tied_to(id).collect();
        for other in tied {
            self.update(other, |item| item.link = None)?;
        }
        self.d.items.remove(id)?;
        Ok(())
    }

    /// The sequences the items of a list are in.
    pub(crate) fn sequences_of(&self, items: &[ItemId]) -> BTreeSet<SequenceId> {
        items
            .iter()
            .filter_map(|id| self.d.items.get(*id))
            .filter_map(|item| self.d.lanes.get(item.lane).map(|lane| lane.sequence))
            .collect()
    }
}
