// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Translation applies words to immutable source snapshots, never to guessed rows.

use super::place::{Stack, is_free};
use super::{CommandError, Cue, Ed, first_line, refuse};
use crate::id::TypedId;
use crate::model::{
    CaptionLook, Content, Item, ItemId, Lane, LaneId, Model, SubtitleCueMeta, SubtitleRole,
    SubtitleSourceSnapshot, SubtitleTrackMeta, TranslationProvenance,
};
use crate::time::{Tick, TickLen};
use std::collections::{BTreeMap, BTreeSet};

/// Exact source text, identity, metadata and clock captured before a job starts.
/// Comparing typed values avoids rounding and hash collisions at the apply boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpectedCue {
    /// Item whose source words were used.
    pub item: ItemId,
    /// Stable key used by the text-only translation engine.
    pub key: String,
    /// Source lane; a move to another lane invalidates this snapshot.
    pub lane: LaneId,
    /// Exact source start.
    pub start: Tick,
    /// Exact source length.
    pub len: TickLen,
    /// Exact source content offset.
    pub offset: Tick,
    /// Displayed source or existing draft words.
    pub text: String,
    /// Speaker and origin snapshot at the time of the request.
    pub subtitle: Option<SubtitleCueMeta>,
    /// Track configuration captured before the job starts.
    pub track: Option<SubtitleTrackMeta>,
    /// Flat snapshots of the linked originals, guarding their edits and deletion.
    pub sources: Vec<ExpectedCue>,
}

impl ExpectedCue {
    /// Capture only a nonempty title, not a video or a decorative non-text item.
    pub fn capture(id: ItemId, model: &Model) -> Result<Self, CommandError> {
        let mut result = Self::capture_one(id, model)?;
        let mut seen = BTreeSet::from([id]);
        let mut source = result.subtitle.as_ref().and_then(|meta| meta.source_item);
        while let Some(id) = source {
            if !seen.insert(id) {
                return refuse("The subtitle source links contain a cycle.");
            }
            let next = Self::capture_one(id, model)?;
            source = next.subtitle.as_ref().and_then(|meta| meta.source_item);
            result.sources.push(next);
        }
        Ok(result)
    }

    fn capture_one(id: ItemId, model: &Model) -> Result<Self, CommandError> {
        let item = model.items.get(id).ok_or(CommandError::Gone {
            what: "source caption",
            id: id.any(),
        })?;
        let Content::Title(title) = &item.content else {
            return refuse("Only text captions can be translated.");
        };
        if title.content.trim().is_empty() {
            return refuse("The source caption has no words.");
        }
        Ok(Self {
            item: id,
            key: item
                .subtitle
                .as_ref()
                .map(|s| s.cue_key.clone())
                .unwrap_or_else(|| id.to_string()),
            lane: item.lane,
            start: item.start,
            len: item.len,
            offset: item.offset,
            text: title.content.clone(),
            subtitle: item.subtitle.clone(),
            track: model
                .lanes
                .get(item.lane)
                .and_then(|lane| lane.subtitle_track.clone()),
            sources: Vec::new(),
        })
    }

    fn matches(&self, model: &Model) -> bool {
        Self::capture(self.item, model).is_ok_and(|current| current == *self)
    }
}

/// Validated translated words for one request key, with the actual provider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubtitleTextChange {
    /// Source/request key, not a list index.
    pub key: String,
    /// Replacement words.
    pub text: String,
    /// Provider, model and request provenance without credentials.
    pub provenance: TranslationProvenance,
}

/// Where translated words are applied.
#[derive(Clone, Debug, PartialEq)]
pub enum SubtitleTarget {
    /// Keep all source captions and create a logical target track.
    NewTrack {
        /// The chosen target style, without source-language character runs.
        look: Box<CaptionLook>,
    },
    /// Replace only the expected items of this existing logical track.
    Existing {
        /// The explicit target track.
        group_key: String,
    },
}

/// A manual subtitle edit, separate from automatic translation provenance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubtitleCueEdit {
    /// Stable item identity.
    pub item: ItemId,
    /// New words; none leaves the words alone.
    pub text: Option<String>,
    /// New timeline start; none keeps the clock.
    pub start: Option<Tick>,
    /// New length; none keeps the length.
    pub len: Option<TickLen>,
}

fn valid_track(track: &SubtitleTrackMeta) -> bool {
    !track.group_key.trim().is_empty()
        && !track.language.trim().is_empty()
        && !track.language.eq_ignore_ascii_case("auto")
        && !track.source_language.trim().is_empty()
}

impl Ed<'_> {
    pub(crate) fn import_subtitles(
        &mut self,
        cues: &[Cue],
        look: &CaptionLook,
    ) -> Result<(), CommandError> {
        if cues.is_empty()
            || cues
                .iter()
                .any(|c| c.words.trim().is_empty() || c.start < Tick::ZERO)
        {
            return refuse("Subtitle import needs nonempty words and nonnegative source times.");
        }
        let sequence = self.showing()?;
        let look = super::project::tidy_look(look);
        let first = self.new_lane(sequence, Stack::Top)?;
        let base = format!("original:{first}");
        let mut group = base.clone();
        let mut suffix = 1;
        while self.d.lanes.iter().any(|(_, l)| {
            l.subtitle_track
                .as_ref()
                .is_some_and(|t| t.group_key == group)
        }) {
            suffix += 1;
            group = format!("{base}:{suffix}");
        }
        let track = SubtitleTrackMeta::new(group, "und", SubtitleRole::Original);
        let mut lanes = vec![first];
        let mut ordered = cues.iter().enumerate().collect::<Vec<_>>();
        ordered.sort_by_key(|(i, c)| (c.start, *i));
        let mut selected = Vec::new();
        for (_, cue) in ordered {
            let lane = if let Some(lane) = lanes
                .iter()
                .copied()
                .find(|lane| is_free(self.d, *lane, cue.start, cue.len, &[]))
            {
                lane
            } else {
                let lane = self.new_lane(sequence, Stack::Top)?;
                lanes.push(lane);
                lane
            };
            self.d.lanes.update(lane, |l| {
                l.captions = Some(look.clone());
                l.subtitle_track = Some(track.clone());
            })?;
            let mut item = Item::new(
                lane,
                cue.start,
                cue.len,
                Content::Title(look.title_for(cue.words.clone(), Vec::new())),
            );
            item.name = first_line(&cue.words);
            item.picture.offset_y.value = look.offset_y;
            let id = self.insert_item(item)?;
            self.d.items.update(id, |item| {
                item.subtitle = Some(SubtitleCueMeta {
                    cue_key: format!("source:{id}"),
                    original_text: cue.words.clone(),
                    source_language: "auto".into(),
                    ..SubtitleCueMeta::default()
                })
            })?;
            selected.push(id);
        }
        self.out.created = Some(first.any());
        self.out.selection = Some(selected);
        Ok(())
    }
    /// Ordinary timeline moves keep a subtitle on a physical lane of its logical group.
    pub(crate) fn preserve_subtitle_lane(
        &mut self,
        id: ItemId,
        home: &Lane,
    ) -> Result<(), CommandError> {
        let Some(track) = &home.subtitle_track else {
            return Ok(());
        };
        let item = self.item(id)?;
        if item.subtitle.is_none() {
            return Ok(());
        }
        let destination = self
            .d
            .lanes
            .get(item.lane)
            .cloned()
            .ok_or(CommandError::Gone {
                what: "lane",
                id: item.lane.any(),
            })?;
        if destination.sequence != home.sequence {
            return refuse(
                "A subtitle group cannot move across timelines without a new group identity.",
            );
        }
        if destination
            .subtitle_track
            .as_ref()
            .is_some_and(|other| other.group_key == track.group_key)
        {
            return Ok(());
        }
        let empty = self
            .d
            .items
            .index()
            .on_lane(item.lane)
            .all(|(other, _, _)| other == id);
        let lane = if destination.subtitle_track.is_none() && empty {
            item.lane
        } else {
            self.new_lane(home.sequence, Stack::Above(item.lane))?
        };
        self.d.lanes.update(lane, |lane| {
            lane.subtitle_track = Some(track.clone());
            lane.captions.clone_from(&home.captions);
            lane.visible = home.visible;
        })?;
        if lane != item.lane {
            self.d.items.update(id, |item| item.lane = lane)?;
        }
        Ok(())
    }

    pub(crate) fn apply_subtitle_translation(
        &mut self,
        expected: &[ExpectedCue],
        changes: &[SubtitleTextChange],
        target: &SubtitleTarget,
        track: &SubtitleTrackMeta,
    ) -> Result<(), CommandError> {
        if expected.is_empty() || expected.len() != changes.len() || !valid_track(track) {
            return refuse("A translation needs a valid track and one result per source cue.");
        }
        let sequence = self.showing()?;
        let mut by_key = BTreeMap::new();
        for change in changes {
            if change.key.trim().is_empty()
                || change.text.trim().is_empty()
                || change.provenance.provider.trim().is_empty()
                || change.provenance.request_fingerprint.trim().is_empty()
                || by_key.insert(change.key.as_str(), change).is_some()
            {
                return refuse("Translation results must have unique keys, words and provenance.");
            }
        }
        let mut keys = BTreeSet::new();
        let mut items = BTreeSet::new();
        for cue in expected {
            let item = self.item(cue.item)?;
            if !keys.insert(cue.key.as_str())
                || !items.insert(cue.item)
                || !by_key.contains_key(cue.key.as_str())
                || !cue.matches(self.d)
                || self.sequence_of(item.lane)? != sequence
            {
                return refuse(
                    "The subtitle source changed while translation was running. Review it before applying.",
                );
            }
        }
        match target {
            SubtitleTarget::NewTrack { .. } => {
                if self.d.lanes.iter().any(|(_, l)| {
                    l.subtitle_track
                        .as_ref()
                        .is_some_and(|s| s.group_key == track.group_key)
                }) {
                    return refuse(
                        "That subtitle track already exists; choose it explicitly to replace a translation.",
                    );
                }
            }
            SubtitleTarget::Existing { group_key } => {
                if group_key != &track.group_key
                    || expected.iter().any(|e| {
                        self.d
                            .lanes
                            .get(e.lane)
                            .and_then(|l| l.subtitle_track.as_ref())
                            .is_none_or(|s| &s.group_key != group_key)
                    })
                {
                    return refuse(
                        "The selected captions do not belong to the target subtitle track.",
                    );
                }
            }
        }

        let mut ordered: Vec<_> = expected.iter().enumerate().collect();
        ordered.sort_by_key(|(order, cue)| (cue.start, cue.len.get(), *order));
        let mut target_lanes: Vec<LaneId> = Vec::new();
        let mut selected = Vec::new();
        for (_, cue) in ordered {
            let change = by_key[cue.key.as_str()];
            let source = self.item(cue.item)?;
            let mut provenance = change.provenance.clone();
            provenance.applied_text.clone_from(&change.text);
            provenance.applied_start = Some(cue.start);
            provenance.applied_len = Some(cue.len);
            provenance.applied_offset = Some(cue.offset);
            match target {
                SubtitleTarget::NewTrack { look } => {
                    let lane = match target_lanes
                        .iter()
                        .copied()
                        .find(|lane| is_free(self.d, *lane, cue.start, cue.len, &[]))
                    {
                        Some(lane) => lane,
                        None => {
                            let lane = self.new_lane(sequence, Stack::Top)?;
                            let mut look = look.as_ref().clone();
                            look.title.content.clear();
                            look.title.runs.clear();
                            self.d.lanes.update(lane, |l| {
                                l.captions = Some(look);
                                l.subtitle_track = Some(track.clone());
                            })?;
                            target_lanes.push(lane);
                            lane
                        }
                    };
                    let mut copy = self.copy_of(&source)?;
                    copy.lane = lane;
                    copy.content = Content::Title(look.title_for(change.text.clone(), Vec::new()));
                    copy.name = first_line(&change.text);
                    copy.picture.offset_y.value = look.offset_y;
                    // A translated title is not a second linked sound or a transition.
                    copy.cut_in = None;
                    copy.link = None;
                    let old = source.subtitle.as_ref();
                    copy.subtitle = Some(SubtitleCueMeta {
                        cue_key: String::new(),
                        original_text: old
                            .map(|s| s.original_text.clone())
                            .unwrap_or_else(|| cue.text.clone()),
                        source_language: old
                            .map(|s| s.source_language.clone())
                            .unwrap_or_else(|| track.source_language.clone()),
                        speaker: old.and_then(|s| s.speaker.clone()),
                        source_item: Some(cue.item),
                        source_snapshot: SubtitleSourceSnapshot::capture(&source).map(Box::new),
                        provenance: Some(provenance),
                        stale: false,
                        ..SubtitleCueMeta::default()
                    });
                    let id = self.insert_item(copy)?;
                    // Insert assigns a fresh identity; this is a fresh validated application.
                    self.update(id, |item| {
                        if let Some(s) = &mut item.subtitle {
                            s.stale = false;
                        }
                    })?;
                    selected.push(id);
                }
                SubtitleTarget::Existing { .. } => {
                    let mut meta = source.subtitle.clone().ok_or_else(|| {
                        CommandError::Refused("The target caption has no subtitle identity.".into())
                    })?;
                    meta.provenance = Some(provenance);
                    meta.stale = false;
                    if let Some(original) = meta.source_item.and_then(|id| self.d.items.get(id)) {
                        meta.source_snapshot =
                            SubtitleSourceSnapshot::capture(original).map(Box::new);
                        if let Content::Title(title) = &original.content {
                            meta.original_text = original
                                .subtitle
                                .as_ref()
                                .map(|s| s.original_text.clone())
                                .unwrap_or_else(|| title.content.clone());
                        }
                    }
                    self.update(cue.item, |item| {
                        if let Content::Title(title) = &mut item.content {
                            title.content.clone_from(&change.text);
                            title.runs.clear();
                        }
                        item.name = first_line(&change.text);
                        item.subtitle = Some(meta);
                    })?;
                    selected.push(cue.item);
                }
            }
        }
        if let SubtitleTarget::Existing { group_key } = target {
            self.set_subtitle_track(group_key, track, None)?;
        }
        self.out.created = selected.first().map(|id| id.any());
        self.out.selection = Some(selected);
        Ok(())
    }

    pub(crate) fn set_subtitle_track(
        &mut self,
        group_key: &str,
        track: &SubtitleTrackMeta,
        visible: Option<bool>,
    ) -> Result<(), CommandError> {
        if !valid_track(track) || track.group_key != group_key {
            return refuse("A subtitle group must keep its identity and a valid language.");
        }
        let showing = self.showing()?;
        let lanes: Vec<_> = self
            .d
            .lanes
            .iter()
            .filter(|(_, lane)| {
                lane.sequence == showing
                    && lane
                        .subtitle_track
                        .as_ref()
                        .is_some_and(|s| s.group_key == group_key)
            })
            .map(|(id, _)| id)
            .collect();
        if lanes.is_empty() {
            return refuse("The subtitle group no longer exists in this timeline.");
        }
        for lane in lanes {
            self.d.lanes.update(lane, |l| {
                l.subtitle_track = Some(track.clone());
                if let Some(on) = visible {
                    l.visible = on;
                }
            })?;
        }
        Ok(())
    }

    pub(crate) fn edit_subtitle_cues(
        &mut self,
        edits: &[SubtitleCueEdit],
    ) -> Result<(), CommandError> {
        let sequence = self.showing()?;
        let mut seen = BTreeSet::new();
        let mut groups = BTreeSet::new();
        for edit in edits {
            let item = self.item(edit.item)?;
            if !seen.insert(edit.item)
                || item.subtitle.is_none()
                || self.sequence_of(item.lane)? != sequence
                || edit
                    .text
                    .as_ref()
                    .is_some_and(|text| text.trim().is_empty())
                || edit.start.is_some_and(|start| start < Tick::ZERO)
            {
                return refuse(
                    "A subtitle edit needs unique existing captions, words and a nonnegative clock.",
                );
            }
            if edit.start.is_some() || edit.len.is_some() {
                let group = self
                    .d
                    .lanes
                    .get(item.lane)
                    .and_then(|l| l.subtitle_track.as_ref())
                    .ok_or_else(|| {
                        CommandError::Refused(
                            "A retimed subtitle must belong to a logical track.".into(),
                        )
                    })?;
                groups.insert(group.group_key.clone());
            }
        }
        for edit in edits {
            self.update(edit.item, |item| {
                if let Some(words) = &edit.text {
                    if let Content::Title(title) = &mut item.content {
                        title.content.clone_from(words);
                        title.runs.clear();
                    }
                    item.name = first_line(words);
                }
                if let Some(start) = edit.start {
                    item.start = start;
                }
                if let Some(len) = edit.len {
                    item.len = len;
                }
            })?;
        }
        for group in groups {
            self.reflow_subtitles(&group)?;
        }
        Ok(())
    }

    fn reflow_subtitles(&mut self, group: &str) -> Result<(), CommandError> {
        let lanes: Vec<_> = self
            .d
            .lanes
            .iter()
            .filter(|(_, l)| {
                l.subtitle_track
                    .as_ref()
                    .is_some_and(|s| s.group_key == group)
            })
            .map(|(id, l)| (id, l.clone()))
            .collect();
        let Some((_, base)) = lanes.first() else {
            return Ok(());
        };
        let lane_ids: BTreeSet<_> = lanes.iter().map(|(id, _)| *id).collect();
        let mut captions: Vec<_> = self
            .d
            .items
            .iter()
            .filter(|(_, item)| lane_ids.contains(&item.lane) && item.subtitle.is_some())
            .map(|(id, item)| (id, item.as_ref().clone()))
            .collect();
        captions.sort_by_key(|(id, item)| (item.start, item.len.get(), *id));
        for (id, _) in &captions {
            self.d.items.remove(*id)?;
        }
        let mut available: Vec<_> = lanes.iter().map(|(id, _)| *id).collect();
        for (id, mut item) in captions {
            let lane = match available
                .iter()
                .copied()
                .find(|lane| is_free(self.d, *lane, item.start, item.len, &[]))
            {
                Some(lane) => lane,
                None => {
                    let lane = self.new_lane(base.sequence, Stack::Top)?;
                    self.d.lanes.update(lane, |l| {
                        l.captions.clone_from(&base.captions);
                        l.subtitle_track.clone_from(&base.subtitle_track);
                        l.visible = base.visible;
                    })?;
                    available.push(lane);
                    lane
                }
            };
            item.lane = lane;
            self.d.items.insert(id, item)?;
        }
        Ok(())
    }
}
