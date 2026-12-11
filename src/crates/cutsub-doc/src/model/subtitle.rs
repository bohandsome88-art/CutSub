// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Subtitle identity and provenance. The displayed words remain ordinary titles.

use super::{Content, Item, ItemId, Model, Residual};
use crate::time::{Tick, TickLen};

/// The purpose of a logical subtitle track, possibly spread across physical lanes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SubtitleRole {
    /// Original transcript words.
    Original,
    /// The principal displayed translation.
    #[default]
    Primary,
    /// An independently timed second language.
    Secondary,
    /// A later build's role, retained when this build saves the project.
    Unknown(String),
}

/// Configuration shared by the lanes of one logical subtitle track.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubtitleTrackMeta {
    /// Stable identity of the logical track.
    pub group_key: String,
    /// Original, principal or secondary captions.
    pub role: SubtitleRole,
    /// Displayed language.
    pub language: String,
    /// Language of the source words, including `auto` where appropriate.
    pub source_language: String,
    /// Historical source group, not a required live foreign key.
    pub source_group: Option<String>,
    /// The selected bundled genre.
    pub preset_id: String,
    /// A custom prompt, if one was chosen.
    pub custom_prompt: String,
    /// Character and address rules approved for this track.
    pub context_rules: String,
    /// Source/request signature used by the host's cache.
    pub source_signature: String,
    /// The host has found a source or configuration change.
    pub stale: bool,
    /// Unknown fields preserved through a read and save.
    pub residual: Residual,
}

impl Default for SubtitleTrackMeta {
    fn default() -> Self {
        Self {
            group_key: String::new(),
            role: SubtitleRole::Primary,
            language: String::new(),
            source_language: "auto".into(),
            source_group: None,
            preset_id: "general_default".into(),
            custom_prompt: String::new(),
            context_rules: String::new(),
            source_signature: String::new(),
            stale: false,
            residual: Residual::default(),
        }
    }
}

impl SubtitleTrackMeta {
    /// A track with default prompt choices and an explicit identity and language.
    pub fn new(
        group_key: impl Into<String>,
        language: impl Into<String>,
        role: SubtitleRole,
    ) -> Self {
        Self {
            group_key: group_key.into(),
            language: language.into(),
            role,
            ..Self::default()
        }
    }

    /// Heap storage retained by this metadata.
    pub fn weight(&self) -> usize {
        self.group_key.len()
            + self.language.len()
            + self.source_language.len()
            + self.source_group.as_ref().map_or(0, String::len)
            + self.preset_id.len()
            + self.custom_prompt.len()
            + self.context_rules.len()
            + self.source_signature.len()
            + match &self.role {
                SubtitleRole::Unknown(s) => s.len(),
                _ => 0,
            }
            + self.residual.weight()
    }
}

/// How a cue's current translation was obtained. No authentication material belongs here.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TranslationProvenance {
    /// Actual service used for this cue, including fallback.
    pub provider: String,
    /// Actual model, when applicable.
    pub model: String,
    /// Profile identity, not the API key.
    pub profile_id: String,
    /// Version of the rendered prompt semantics.
    pub prompt_version: u32,
    /// Host-computed signature of the request.
    pub request_fingerprint: String,
    /// Recoveries or caveats affecting this cue.
    pub warnings: Vec<String>,
    /// Words last applied by the translation command, for detecting older-editor changes.
    pub applied_text: String,
    /// Clock last applied, without a floating point or SRT conversion.
    pub applied_start: Option<Tick>,
    /// Length last applied.
    pub applied_len: Option<TickLen>,
    /// Content window last applied.
    pub applied_offset: Option<Tick>,
    /// Future fields kept through editing and saves.
    pub residual: Residual,
}

impl TranslationProvenance {
    /// Heap storage retained by the provenance.
    pub fn weight(&self) -> usize {
        self.provider.len()
            + self.model.len()
            + self.profile_id.len()
            + self.request_fingerprint.len()
            + self.applied_text.len()
            + self
                .warnings
                .iter()
                .map(|s| s.len() + std::mem::size_of::<String>())
                .sum::<usize>()
            + self.residual.weight()
    }
}

/// Source words and identity of one caption, independent of the title's displayed text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SubtitleCueMeta {
    /// Stable identity; new copies receive new keys.
    pub cue_key: String,
    /// Original words retained for rewriting and comparison.
    pub original_text: String,
    /// Source language.
    pub source_language: String,
    /// Speaker label used as context.
    pub speaker: Option<String>,
    /// Historical original item; it may have been deleted or split.
    pub source_item: Option<ItemId>,
    /// Exact linked source words and clock when the translation was applied.
    pub source_snapshot: Option<Box<SubtitleSourceSnapshot>>,
    /// Actual translation provenance.
    pub provenance: Option<TranslationProvenance>,
    /// Explicit invalidation, in addition to comparison with the applied snapshot.
    pub stale: bool,
    /// Future fields retained by the document codec.
    pub residual: Residual,
}

impl SubtitleCueMeta {
    /// Whether this item's words or exact clock changed since translation was applied.
    /// This remains reliable if an older editor preserved but did not update metadata.
    pub fn is_stale(&self, item: &Item) -> bool {
        if self.stale {
            return true;
        }
        let Some(p) = &self.provenance else {
            return false;
        };
        let Content::Title(title) = &item.content else {
            return true;
        };
        title.content != p.applied_text
            || p.applied_start != Some(item.start)
            || p.applied_len != Some(item.len)
            || p.applied_offset != Some(item.offset)
    }

    /// Whether this caption or any linked original changed, split or disappeared.
    /// Historical links remain soft: a missing source marks stale, not an invalid file.
    pub fn is_stale_in(&self, item: &Item, model: &Model) -> bool {
        let mut current_meta = self;
        let mut current_item = item;
        let mut seen = std::collections::BTreeSet::new();
        loop {
            if current_meta.is_stale(current_item) {
                return true;
            }
            let Some(source_id) = current_meta.source_item else {
                return false;
            };
            if !seen.insert(source_id) {
                return true;
            }
            let Some(source) = model.items.get(source_id) else {
                return true;
            };
            if current_meta
                .source_snapshot
                .as_ref()
                .is_none_or(|s| !s.matches(source))
            {
                return true;
            }
            let Some(meta) = &source.subtitle else {
                return false;
            };
            current_meta = meta;
            current_item = source;
        }
    }

    /// Heap storage retained by the source snapshot and provenance.
    pub fn weight(&self) -> usize {
        self.cue_key.len()
            + self.original_text.len()
            + self.source_language.len()
            + self.speaker.as_ref().map_or(0, String::len)
            + self
                .provenance
                .as_ref()
                .map_or(0, TranslationProvenance::weight)
            + self.source_snapshot.as_ref().map_or(0, |s| {
                std::mem::size_of::<SubtitleSourceSnapshot>() + s.weight()
            })
            + self.residual.weight()
    }
}

/// Exact source text and clock kept without a hard reference constraint.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SubtitleSourceSnapshot {
    /// Source words used for the translation.
    pub text: String,
    /// Exact start.
    pub start: Option<Tick>,
    /// Exact length.
    pub len: Option<TickLen>,
    /// Exact content offset.
    pub offset: Option<Tick>,
    /// Source subtitle identity, where present.
    pub cue_key: Option<String>,
    /// The source's retained original words, where present.
    pub original_text: Option<String>,
    /// Source speaker context.
    pub speaker: Option<String>,
    /// Source language context.
    pub language: Option<String>,
    /// Future fields preserved by the codec.
    pub residual: Residual,
}

impl SubtitleSourceSnapshot {
    /// Capture a title's words, exact clock and speaker context.
    pub fn capture(item: &Item) -> Option<Self> {
        let Content::Title(title) = &item.content else {
            return None;
        };
        let meta = item.subtitle.as_ref();
        Some(Self {
            text: title.content.clone(),
            start: Some(item.start),
            len: Some(item.len),
            offset: Some(item.offset),
            cue_key: meta.map(|m| m.cue_key.clone()),
            original_text: meta.map(|m| m.original_text.clone()),
            speaker: meta.and_then(|m| m.speaker.clone()),
            language: meta.map(|m| m.source_language.clone()),
            residual: Residual::default(),
        })
    }

    /// Compare known source fields without interpreting a future extension's residual.
    pub fn matches(&self, item: &Item) -> bool {
        let Some(mut current) = Self::capture(item) else {
            return false;
        };
        current.residual.clone_from(&self.residual);
        current == *self
    }

    fn weight(&self) -> usize {
        self.text.len()
            + self.cue_key.as_ref().map_or(0, String::len)
            + self.original_text.as_ref().map_or(0, String::len)
            + self.speaker.as_ref().map_or(0, String::len)
            + self.language.as_ref().map_or(0, String::len)
            + self.residual.weight()
    }
}
