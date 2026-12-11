// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The selected clip's masks: which one the inspector and the monitor work
//! on, and what the Mask section's controls do to them.
//!
//! A clip carries a list of masks, top first. One of them is current: the
//! one picked in the section's list, or the first when none is or the one
//! picked is gone. Its numbers are the section's knobs, its outline and
//! grips the monitor's, and its keys the keyframe cluster's mask rows. The
//! pick is the studio's, not the document's - it is where the person is
//! looking, not a fact about the edit - so undo leaves it, and a pick of a
//! mask the clip no longer has falls back to the first.

use super::*;
use cutsub_core::mask::{MaskMode as EngineMode, MaskShape as EngineShape};
use cutsub_doc::commands::MaskNumber;
use cutsub_doc::model::{Entry, Mask};

/// The number of a mask a field writes; None for a field that is not one
/// of a mask's numbers.
pub(super) fn mask_number_of(field: ClipField) -> Option<MaskNumber> {
    Some(match field {
        ClipField::MaskX => MaskNumber::X,
        ClipField::MaskY => MaskNumber::Y,
        ClipField::MaskWidth => MaskNumber::Width,
        ClipField::MaskHeight => MaskNumber::Height,
        ClipField::MaskRotation => MaskNumber::Rotation,
        ClipField::MaskRoundness => MaskNumber::Roundness,
        ClipField::MaskFeather => MaskNumber::Feather,
        ClipField::MaskExpand => MaskNumber::Expand,
        ClipField::MaskOpacity => MaskNumber::Opacity,
        _ => return None,
    })
}

/// The mask fields, in the order the keyframe cluster publishes their
/// rows after the clip's own six.
pub(super) const MASK_KEY_FIELDS: [ClipField; 9] = [
    ClipField::MaskX,
    ClipField::MaskY,
    ClipField::MaskWidth,
    ClipField::MaskHeight,
    ClipField::MaskRotation,
    ClipField::MaskRoundness,
    ClipField::MaskFeather,
    ClipField::MaskExpand,
    ClipField::MaskOpacity,
];

/// How a mask's number reads on a keyframe row: its label, its range, the
/// knob's step and default, its format, its unit and the factor the unit
/// is shown at. The inspector's knobs have the same.
pub(super) struct MaskKnob {
    pub label: String,
    pub minimum: f64,
    pub maximum: f64,
    pub step: f32,
    pub default_value: f32,
    pub fmt: ParamFormat,
    pub unit: &'static str,
    pub unit_scale: f32,
}

/// See [`MaskKnob`]. None for the mask's scale, which no knob shows.
pub(super) fn mask_knob(number: MaskNumber) -> Option<MaskKnob> {
    let knob = |label: String,
                (minimum, maximum): (f64, f64),
                step,
                default_value,
                fmt,
                unit,
                unit_scale| MaskKnob {
        label,
        minimum,
        maximum,
        step,
        default_value,
        fmt,
        unit,
        unit_scale,
    };
    Some(match number {
        MaskNumber::X => knob(
            t("common.positionX"),
            (-1.0, 1.0),
            0.005,
            0.0,
            ParamFormat::Centred,
            "%",
            100.0,
        ),
        MaskNumber::Y => knob(
            t("common.positionY"),
            (-1.0, 1.0),
            0.005,
            0.0,
            ParamFormat::Centred,
            "%",
            100.0,
        ),
        MaskNumber::Width => knob(
            t("common.width"),
            (0.01, 4.0),
            0.01,
            0.66,
            ParamFormat::Fraction,
            "%",
            100.0,
        ),
        MaskNumber::Height => knob(
            t("common.height"),
            (0.01, 4.0),
            0.01,
            0.66,
            ParamFormat::Fraction,
            "%",
            100.0,
        ),
        MaskNumber::Rotation => knob(
            t("common.rotation"),
            (-180.0, 180.0),
            1.0,
            0.0,
            ParamFormat::Degrees,
            "°",
            1.0,
        ),
        MaskNumber::Roundness => knob(
            t("mask.roundness"),
            (0.0, 1.0),
            0.01,
            0.0,
            ParamFormat::Fraction,
            "%",
            100.0,
        ),
        MaskNumber::Feather => knob(
            t("clipInspector.feather"),
            (0.0, 1.0),
            0.01,
            0.0,
            ParamFormat::Fraction,
            "%",
            100.0,
        ),
        MaskNumber::Expand => knob(
            t("mask.expand"),
            (-0.5, 0.5),
            0.005,
            0.0,
            ParamFormat::Centred,
            "%",
            100.0,
        ),
        MaskNumber::Opacity => knob(
            t("common.opacity"),
            (0.0, 1.0),
            0.01,
            1.0,
            ParamFormat::Fraction,
            "%",
            100.0,
        ),
        MaskNumber::Scale => return None,
    })
}

/// The name the panel gives a mask: its own, or "Mask N" by its place.
pub(super) fn mask_label(mask: &Mask, index: usize) -> String {
    if mask.name.is_empty() {
        tf("mask.numbered", &[&(index + 1).to_string()])
    } else {
        mask.name.clone()
    }
}

/// Whether a field is the Mask section's.
fn is_mask_field(field: ClipField) -> bool {
    mask_number_of(field).is_some()
        || matches!(
            field,
            ClipField::EffectMask
                | ClipField::MaskShape
                | ClipField::MaskInvert
                | ClipField::MaskMode
                | ClipField::MaskAdd
                | ClipField::MaskSelect
                | ClipField::MaskRemove
                | ClipField::MaskMove
        )
}

/// The place of the current mask in `masks`: the one `focus` names, or the
/// first; None when there are none. A mask made on the echo has no id of
/// the document's yet: a focus on one is on the newest, the last.
pub(super) fn current_index(masks: &[&Mask], focus: Option<&str>) -> Option<usize> {
    let fresh = doc_view::new_mask_id().to_string();
    focus
        .and_then(|focus| {
            if focus == fresh {
                masks.len().checked_sub(1)
            } else {
                masks.iter().position(|mask| mask.id.to_string() == focus)
            }
        })
        .or((!masks.is_empty()).then_some(0))
}

/// Where a mask's shape sits in the picker's list; -1 for none.
pub(super) fn shape_place(mask: &Mask) -> i32 {
    doc_view::mask_shape(mask)
        .and_then(|shape| EngineShape::ALL.iter().position(|s| *s == shape))
        .map_or(-1, |place| place as i32)
}

/// Where a mask's mode sits in the picker's list; the first for one this
/// build does not know.
pub(super) fn mode_place(mask: &Mask) -> i32 {
    doc_view::engine_mask_mode(&mask.mode)
        .and_then(|mode| EngineMode::ALL.iter().position(|m| *m == mode))
        .map_or(0, |place| place as i32)
}

impl Studio {
    /// The clip's current mask; see the module.
    pub(super) fn current_mask<'a>(&self, clip: &'a Item) -> Option<&'a Mask> {
        let masks = doc_view::masks(&clip.masks);
        current_index(&masks, self.mask_focus.as_deref()).map(|index| masks[index])
    }

    /// A layer edits a mask that currently limits its effects. A stored
    /// disabled mask must not hide another active mask after reopening.
    pub(super) fn layer_mask<'a>(&self, clip: &'a Item) -> Option<&'a Mask> {
        let active = |mask: &&Mask| {
            doc_view::engine_mask_mode(&mask.mode).is_some_and(|mode| mode != EngineMode::None)
                && doc_view::mask_shape(mask).is_some()
        };
        self.current_mask(clip)
            .filter(active)
            .or_else(|| doc_view::masks(&clip.masks).into_iter().find(active))
    }

    /// A Mask section field, on the echo of every clip the inspector writes
    /// to, each one's own current mask. True when `field` is the section's
    /// - handled, or nothing to handle - so the general setter leaves it.
    pub(super) fn mask_set(&mut self, field: ClipField, value: f64) -> bool {
        if !is_mask_field(field) {
            return false;
        }
        if field == ClipField::EffectMask {
            // A switch click is its own undo step, even beside another mask edit.
            self.flush_commit();
            self.last_commit = None;
        }
        let ids: Vec<_> = self
            .edit_targets()
            .into_iter()
            .filter(|id| {
                self.clip(id).is_some_and(|clip| {
                    !self.lane_locked(clip.lane)
                        && if field == ClipField::EffectMask {
                            self.kind(clip) == Kind::Layer
                        } else {
                            self.kind(clip).is_visual() || self.kind(clip) == Kind::Layer
                        }
                })
            })
            .collect();
        if ids.is_empty() {
            return true;
        }
        self.commit_targets = ids.clone();
        self.begin_echo();
        let focus = self.mask_focus.clone();
        let place = (value >= 0.0).then_some(value.round() as usize);
        // What the current mask becomes once the edit lands: Some(None) for
        // none, None to leave the pick alone.
        let mut refocus: Option<Option<String>> = None;
        let fresh = doc_view::new_mask_id();
        for id in ids {
            let Some(clip) = self.clip(&id) else {
                continue;
            };
            let at = doc_view::content_at(clip, doc_view::tick(f64::from(self.playhead)));
            self.echo_edit(&id, |clip| {
                // The masks this build read, edited as a list; the entries it
                // could not read stay, after them.
                let mut masks = doc_view::masks_owned(&clip.masks);
                let unread: Vec<Entry<Mask>> = clip
                    .masks
                    .iter()
                    .filter(|entry| entry.known().is_none())
                    .cloned()
                    .collect();
                let current = current_index(&masks.iter().collect::<Vec<_>>(), focus.as_deref());
                let shape = place.and_then(|place| EngineShape::ALL.get(place).copied());
                match field {
                    ClipField::EffectMask => {
                        if value == 0.0 {
                            for mask in &mut masks {
                                mask.mode = model::MaskMode::None;
                            }
                        } else if let Some(index) = current {
                            masks[index].mode = model::MaskMode::Add;
                            refocus = Some(Some(masks[index].id.to_string()));
                        } else {
                            masks.push(doc_view::mask_of(fresh, EngineShape::Rectangle));
                            refocus = Some(Some(fresh.to_string()));
                        }
                    }
                    ClipField::MaskAdd => {
                        if let Some(shape) = shape {
                            masks.push(doc_view::mask_of(fresh, shape));
                            refocus = Some(Some(fresh.to_string()));
                        }
                    }
                    ClipField::MaskSelect => {
                        if let Some(mask) = place.and_then(|place| masks.get(place)) {
                            refocus = Some(Some(mask.id.to_string()));
                        }
                    }
                    ClipField::MaskRemove => {
                        if let Some(index) = current {
                            masks.remove(index);
                            // The one below takes its place, or the one above
                            // when it was the last.
                            let next = index.min(masks.len().saturating_sub(1));
                            refocus = Some(masks.get(next).map(|mask| mask.id.to_string()));
                        }
                    }
                    ClipField::MaskMove => {
                        if let Some(index) = current {
                            let last = masks.len() as i64 - 1;
                            let to = (index as i64 + value.round() as i64).clamp(0, last) as usize;
                            let mask = masks.remove(index);
                            refocus = Some(Some(mask.id.to_string()));
                            masks.insert(to, mask);
                        }
                    }
                    ClipField::MaskShape => {
                        if let Some(shape) = shape {
                            match current {
                                // A new shape keeps where the mask was, its
                                // turn, softness, mode, invert and keys, and
                                // takes the new shape's own size.
                                Some(index) => {
                                    let held = &mut masks[index];
                                    if doc_view::mask_shape(held) != Some(shape) {
                                        let roundness =
                                            doc_view::mask_number(held, MaskNumber::Roundness)
                                                .cloned();
                                        held.source = doc_view::mask_of(fresh, shape).source;
                                        if let (Some(roundness), Some(number)) = (
                                            roundness,
                                            doc_view::mask_number_mut(held, MaskNumber::Roundness),
                                        ) {
                                            *number = roundness;
                                        }
                                    }
                                }
                                // A shape picked on a clip with no mask puts
                                // one on.
                                None => {
                                    masks.push(doc_view::mask_of(fresh, shape));
                                    refocus = Some(Some(fresh.to_string()));
                                }
                            }
                        }
                    }
                    ClipField::MaskMode => {
                        let mode = place.and_then(|place| EngineMode::ALL.get(place).copied());
                        if let (Some(index), Some(mode)) = (current, mode) {
                            masks[index].mode = doc_view::doc_mask_mode(mode);
                        }
                    }
                    ClipField::MaskInvert => {
                        if let Some(index) = current {
                            masks[index].invert = value != 0.0;
                        }
                    }
                    field => {
                        if let (Some(index), Some(number)) = (current, mask_number_of(field))
                            && let Some(held) = doc_view::mask_number_mut(&mut masks[index], number)
                        {
                            doc_view::write_at(held, doc_view::mask_clamp(number, value), at);
                        }
                    }
                }
                clip.masks = masks.into_iter().map(Entry::Known).chain(unread).collect();
            });
        }
        if let Some(focus) = refocus {
            self.mask_focus = focus;
        }
        true
    }

    /// The cluster's mask rows, after the clip's six: the current mask's
    /// numbers in [`MASK_KEY_FIELDS`] order, each blank when it has no such
    /// number or the clip has no mask.
    pub(super) fn mask_key_rows(&self, clip: &Item, at: Tick) -> Vec<ClipKeyData> {
        let current = self.current_mask(clip);
        MASK_KEY_FIELDS
            .iter()
            .map(|&field| {
                let number = mask_number_of(field).expect("a mask field");
                let Some(held) = current.and_then(|mask| doc_view::mask_number(mask, number))
                else {
                    return ClipKeyData {
                        field,
                        keyed: false,
                        here: false,
                        prev: false,
                        next: false,
                    };
                };
                let keys = &held.keys;
                let (prev, next) = doc_view::keys_around(keys, at);
                ClipKeyData {
                    field,
                    keyed: !keys.is_empty(),
                    here: doc_view::key_near(keys, at).is_some(),
                    prev: prev.is_some(),
                    next: next.is_some(),
                }
            })
            .collect()
    }

    /// The commands a press on a mask field's diamond makes: a key on the
    /// current mask's number at the playhead, at the value it shows there,
    /// or the key there taken off. Empty when there is nothing to key.
    pub(super) fn mask_toggle_commands(&self, field: ClipField) -> Vec<Command> {
        let Some(number) = mask_number_of(field) else {
            return Vec::new();
        };
        let Some(item) = self
            .sole_selection()
            .and_then(|id| doc_view::parse::<ItemId>(&id))
        else {
            return Vec::new();
        };
        let Some((clip, at)) = self.key_point() else {
            return Vec::new();
        };
        let Some(mask) = self.current_mask(clip) else {
            return Vec::new();
        };
        let Some(held) = doc_view::mask_number(mask, number) else {
            return Vec::new();
        };
        match doc_view::key_near(&held.keys, at) {
            Some(key) => vec![Command::ClearMaskKey {
                item,
                mask: mask.id,
                number,
                at: key.at,
            }],
            None => vec![Command::SetMaskKey {
                item,
                mask: mask.id,
                number,
                at,
                value: doc_view::value_at(held, at),
                ease: doc_view::ease_before(&held.keys, at),
            }],
        }
    }

    /// The current mask's keys on a mask field's number, in order; empty
    /// when the field is not a mask's or there is no mask. What stepping
    /// between keys walks.
    pub(super) fn mask_key_times(&self, field: ClipField) -> Vec<Tick> {
        let Some(number) = mask_number_of(field) else {
            return Vec::new();
        };
        self.sole_selection()
            .and_then(|id| self.clip(&id))
            .and_then(|clip| self.current_mask(clip))
            .and_then(|mask| doc_view::mask_number(mask, number))
            .map(|held| held.keys.iter().map(|key| key.at).collect())
            .unwrap_or_default()
    }

    /// The command that takes every key off a mask field's number of the
    /// current mask, if it has any.
    pub(super) fn mask_clear_command(&self, field: ClipField) -> Option<Command> {
        let number = mask_number_of(field)?;
        let id = self.sole_selection()?;
        let clip = self.clip(&id)?;
        let mask = self.current_mask(clip).filter(|mask| {
            doc_view::mask_number(mask, number).is_some_and(|held| held.is_keyed())
        })?;
        Some(Command::ClearMaskKeys {
            item: doc_view::parse(&id)?,
            mask: mask.id,
            number,
        })
    }

    /// The Mask section's rows for the selected clip, and the current
    /// one's place among them.
    pub(super) fn mask_rows(&self, clip: &Item) -> (Vec<MaskRowData>, i32) {
        let masks = doc_view::masks(&clip.masks);
        let rows = masks
            .iter()
            .map(|mask| MaskRowData {
                name: mask.name.as_str().into(),
                shape: shape_place(mask),
                mode: mode_place(mask),
                invert: mask.invert,
                keyed: doc_view::mask_keyed(mask),
            })
            .collect();
        let current =
            current_index(&masks, self.mask_focus.as_deref()).map_or(-1, |index| index as i32);
        (rows, current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct EffectsMaskStudio {
        studio: Studio,
        project: cutsub_host::ProjectInfo,
        root: std::path::PathBuf,
        layer: String,
        video: String,
    }

    impl EffectsMaskStudio {
        fn new(name: &str) -> Self {
            struct Quiet;
            impl cutsub_host::playback::PlaybackEvents for Quiet {
                fn position(&self, _: f64) {}
                fn error(&self, _: String) {}
            }
            let root = std::env::temp_dir().join(format!(
                "cutsub-effects-mask-{name}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let dirs = cutsub_host::AppDirs::under(&root.join("app"));
            std::fs::create_dir_all(&dirs.config).unwrap();
            let host = crate::host::Host {
                titles: Arc::new(cutsub_host::Titles::new(&dirs)),
                cutouts: Arc::new(cutsub_host::Cutouts::new(&dirs.data)),
                stabilizers: Arc::new(cutsub_host::Stabilizers::new()),
                brushes: Arc::new(cutsub_host::Brushes::new(&dirs.data)),
                enhancers: Arc::new(cutsub_host::Enhancers::new(&dirs.data)),
                reversers: Arc::new(cutsub_host::Reversers::new()),
                playback: cutsub_host::playback::Playback::start(Arc::new(Quiet)).unwrap(),
                monitor: cutsub_host::preview::Monitor::new(),
                exporter: cutsub_host::export::Exporter::new(),
                transcriber: Arc::new(cutsub_speech::Transcriber::new()),
                speech: Arc::new(cutsub_speech::Speech::new()),
                capcut: Arc::new(cutsub_speech::capcut::Service::default()),
                server: None,
                open_projects: cutsub_api::OpenProjects::default(),
                dirs,
            };
            let project = cutsub_host::projects::create(
                &root.to_string_lossy(),
                name,
                1920,
                1080,
                30,
                1,
                [0, 0, 0, 255],
            )
            .unwrap();
            let mut session = cutsub_host::Session::open_info(&project).unwrap();
            let media: MediaId = session
                .apply(&Command::AddMedia {
                    media: model::Media {
                        path: root.join("scene.mp4").to_string_lossy().into_owned(),
                        name: "Scene".into(),
                        kind: model::MediaKind::Video,
                        size: model::Size::new(1920, 1080),
                        length: Some(doc_view::len(5.0)),
                        ..Default::default()
                    },
                })
                .unwrap()
                .applied
                .created
                .unwrap()
                .typed()
                .unwrap();
            let lane = doc_view::lanes(&session.document())[0];
            let video = session
                .apply(&Command::AddClip {
                    media,
                    lane,
                    start: Tick::ZERO,
                    ripple: false,
                })
                .unwrap()
                .applied
                .created
                .unwrap()
                .to_string();
            let layer = session
                .apply(&Command::AddLayerClip {
                    start: Tick::ZERO,
                    len: Some(doc_view::len(5.0)),
                    package: "cutsub.blur".into(),
                    name: "Blur".into(),
                    sound: false,
                    lane: None,
                })
                .unwrap()
                .applied
                .created
                .unwrap()
                .to_string();
            let mut studio = Studio::new(host);
            studio.document = session.document();
            studio.session = Some(session);
            studio.selection = vec![layer.clone()];
            studio.playhead = 0.5;
            Self {
                studio,
                project,
                root,
                layer,
                video,
            }
        }

        fn toggle(&mut self, on: bool) {
            self.studio
                .clip_set(ClipField::EffectMask, if on { 1.0 } else { 0.0 });
            self.studio.commit_now();
        }

        fn mask(&self) -> &Mask {
            self.studio
                .current_mask(self.studio.clip(&self.layer).unwrap())
                .unwrap()
        }
    }

    impl Drop for EffectsMaskStudio {
        fn drop(&mut self) {
            self.studio.session.take();
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn effects_mask_toggle_survives_save_and_undo_and_keeps_geometry_when_off() {
        let mut fixture = EffectsMaskStudio::new("toggle");
        fixture.toggle(true);
        assert_eq!(
            doc_view::mask_shape(fixture.mask()),
            Some(EngineShape::Rectangle)
        );
        assert_eq!(fixture.mask().mode, model::MaskMode::Add);
        assert_eq!(
            doc_view::mask_value_at(fixture.mask(), MaskNumber::Width, Tick::ZERO),
            0.66
        );
        fixture.studio.undo();
        assert!(
            fixture
                .studio
                .clip(&fixture.layer)
                .unwrap()
                .masks
                .is_empty()
        );
        fixture.studio.redo();
        assert_eq!(
            doc_view::mask_shape(fixture.mask()),
            Some(EngineShape::Rectangle)
        );

        fixture.studio.clip_set(ClipField::MaskX, 0.2);
        fixture.studio.commit_now();
        let before = fixture.mask().clone();
        fixture.toggle(false);
        assert_eq!(fixture.mask().mode, model::MaskMode::None);
        let mut kept = fixture.mask().clone();
        kept.mode = model::MaskMode::Add;
        assert_eq!(kept, before, "off retains the rectangle and its placement");
        fixture.toggle(true);
        assert_eq!(fixture.mask(), &before);
        fixture.studio.undo();
        assert_eq!(
            fixture.mask().mode,
            model::MaskMode::None,
            "Undo takes off the last switch click"
        );
        fixture.studio.undo();
        assert_eq!(
            fixture.mask(),
            &before,
            "the preceding switch click is a separate undo step"
        );
        fixture.studio.redo();
        fixture.studio.redo();

        fixture.studio.session.as_mut().unwrap().save(None).unwrap();
        let reopened = cutsub_host::Session::open_info(&fixture.project).unwrap();
        assert_eq!(
            doc_view::item_by(&reopened.document(), &fixture.layer)
                .unwrap()
                .masks,
            fixture.studio.clip(&fixture.layer).unwrap().masks,
        );
    }

    #[test]
    fn effects_mask_ignores_locked_layers_and_ordinary_video() {
        let mut fixture = EffectsMaskStudio::new("locked");
        let lane = fixture.studio.clip(&fixture.layer).unwrap().lane;
        fixture
            .studio
            .lanes
            .lane_view
            .entry(lane.to_string())
            .or_default()
            .locked = true;
        fixture.toggle(true);
        assert!(
            fixture
                .studio
                .clip(&fixture.layer)
                .unwrap()
                .masks
                .is_empty()
        );
        fixture.studio.selection = vec![fixture.video.clone()];
        fixture.toggle(true);
        assert!(
            fixture
                .studio
                .clip(&fixture.video)
                .unwrap()
                .masks
                .is_empty()
        );
    }

    #[test]
    fn effects_mask_off_disables_every_mask_and_on_restores_only_current_mask() {
        let mut fixture = EffectsMaskStudio::new("multiple");
        fixture.toggle(true);
        fixture.studio.clip_set(ClipField::MaskAdd, 2.0);
        fixture.studio.commit_now();
        assert_eq!(
            doc_view::masks(&fixture.studio.clip(&fixture.layer).unwrap().masks).len(),
            2
        );
        fixture.toggle(false);
        assert!(
            doc_view::masks(&fixture.studio.clip(&fixture.layer).unwrap().masks)
                .iter()
                .all(|mask| mask.mode == model::MaskMode::None)
        );
        assert!(!fixture.studio.selected().effect_mask);
        fixture.toggle(true);
        let masks = doc_view::masks(&fixture.studio.clip(&fixture.layer).unwrap().masks);
        assert_eq!(masks[0].mode, model::MaskMode::None);
        assert_eq!(masks[1].mode, model::MaskMode::Add);
        assert!(fixture.studio.selected().effect_mask);

        // Reopening loses focus; the first mask is disabled, the second is active.
        fixture.studio.mask_focus = None;
        let item = fixture
            .studio
            .stage_items()
            .into_iter()
            .find(|item| item.id.as_str() == fixture.layer)
            .expect("the active mask stays editable");
        assert_eq!(
            item.mask, 2,
            "the active circle is shown rather than the disabled rectangle"
        );
        fixture
            .studio
            .stage_grip_pressed(&fixture.layer, 20, item.mask_cx, item.mask_cy);
        fixture.studio.stage_dragged(0.6, 0.5, false);
        fixture.studio.stage_released();
        let masks = doc_view::masks(&fixture.studio.clip(&fixture.layer).unwrap().masks);
        assert_eq!(
            doc_view::mask_value_at(masks[0], MaskNumber::X, Tick::ZERO),
            0.0
        );
        assert!((doc_view::mask_value_at(masks[1], MaskNumber::X, Tick::ZERO) - 0.1).abs() < 1e-6);
    }

    #[test]
    fn effects_mask_stage_uses_output_coordinates_for_move_and_resize() {
        let mut fixture = EffectsMaskStudio::new("stage");
        fixture.toggle(true);
        let video_before = fixture.studio.clip(&fixture.video).unwrap().clone();
        // A layer has no picture transform: its mask always uses the output frame.
        fixture.studio.begin_echo();
        fixture.studio.echo_edit(&fixture.layer, |clip| {
            clip.picture.scale.value = 2.0;
            clip.picture.offset_x.value = 0.2;
            clip.picture.rotation.value = 30.0;
            clip.picture.stretch_x.value = 0.5;
        });
        fixture.studio.commit_now();
        let item = fixture
            .studio
            .stage_items()
            .into_iter()
            .find(|item| item.id.as_str() == fixture.layer)
            .expect("selected layer mask on stage");
        assert_eq!((item.mask_cx, item.mask_cy), (0.5, 0.5));
        assert!((item.mask_wx - 0.685625).abs() < 1e-6);
        assert!((item.mask_hy - 0.72).abs() < 1e-6);
        fixture
            .studio
            .stage_grip_pressed(&fixture.layer, 20, 0.5, 0.5);
        fixture.studio.stage_dragged(0.6, 0.4, false);
        fixture.studio.stage_released();
        assert!(
            (doc_view::mask_value_at(fixture.mask(), MaskNumber::X, Tick::ZERO) - 0.1).abs() < 1e-6
        );
        assert!(
            (doc_view::mask_value_at(fixture.mask(), MaskNumber::Y, Tick::ZERO) + 0.1).abs() < 1e-6
        );
        fixture.studio.undo();
        assert_eq!(
            doc_view::mask_value_at(fixture.mask(), MaskNumber::X, Tick::ZERO),
            0.0
        );
        fixture.studio.redo();
        let item = fixture
            .studio
            .stage_items()
            .into_iter()
            .find(|item| item.id.as_str() == fixture.layer)
            .unwrap();
        fixture
            .studio
            .stage_grip_pressed(&fixture.layer, 21, item.mask_wx, item.mask_wy);
        fixture.studio.stage_dragged(0.825, 0.4, false);
        fixture.studio.stage_released();
        assert!(
            (doc_view::mask_value_at(fixture.mask(), MaskNumber::Width, Tick::ZERO) - 0.8).abs()
                < 1e-6
        );
        assert_eq!(fixture.studio.clip(&fixture.video).unwrap(), &video_before);
        fixture.toggle(false);
        assert!(
            !fixture
                .studio
                .stage_items()
                .iter()
                .any(|item| item.id.as_str() == fixture.layer)
        );
    }

    #[test]
    fn effects_mask_preview_reselects_and_drags_the_mask_after_picking_a_picture() {
        let mut fixture = EffectsMaskStudio::new("preview-reselect");
        fixture.toggle(true);
        let video_before = fixture.studio.clip(&fixture.video).unwrap().clone();
        fixture.studio.stage_pressed(0.1, 0.1, false);
        fixture.studio.stage_released();
        assert_eq!(fixture.studio.selection, vec![fixture.video.clone()]);

        fixture.studio.stage_pressed(0.55, 0.5, false);
        assert_eq!(fixture.studio.selection, vec![fixture.layer.clone()]);
        assert!(matches!(
            fixture.studio.gesture,
            Gesture::StageMask {
                grip: MaskGrip::Move,
                ..
            }
        ));
        assert!(
            fixture.studio.stage_items().iter().any(|item| {
                item.id.as_str() == fixture.layer && item.selected && item.mask >= 0
            })
        );
        fixture.studio.stage_dragged(0.65, 0.5, false);
        fixture.studio.stage_released();
        assert!(
            (doc_view::mask_value_at(fixture.mask(), MaskNumber::X, Tick::ZERO) - 0.1).abs() < 1e-6
        );
        assert_eq!(fixture.studio.clip(&fixture.video).unwrap(), &video_before);
        fixture.studio.undo();
        assert_eq!(
            doc_view::mask_value_at(fixture.mask(), MaskNumber::X, Tick::ZERO),
            0.0
        );
    }

    #[test]
    fn effects_mask_preview_picks_coverage_instead_of_the_shapes_bounding_box() {
        let mut fixture = EffectsMaskStudio::new("preview-coverage");
        fixture.toggle(true);
        fixture.studio.clip_set(ClipField::MaskShape, 2.0);
        fixture.studio.commit_now();
        // The circle is 0.66 short sides wide on a 1920 x 1080 frame.
        for ((x, y), layer) in [((0.5, 0.5), true), ((0.67, 0.8), false)] {
            fixture.studio.selection.clear();
            fixture.studio.stage_pressed(x, y, false);
            fixture.studio.stage_released();
            let expected = if layer {
                &fixture.layer
            } else {
                &fixture.video
            };
            assert_eq!(fixture.studio.selection, vec![expected.clone()]);
        }

        fixture.studio.selection = vec![fixture.layer.clone()];
        fixture.studio.clip_set(ClipField::MaskShape, 3.0);
        fixture.studio.clip_set(ClipField::MaskWidth, 0.8);
        fixture.studio.clip_set(ClipField::MaskHeight, 0.2);
        fixture.studio.clip_set(ClipField::MaskRotation, 90.0);
        fixture.studio.commit_now();
        for ((x, y), layer) in [((0.5, 0.8), true), ((0.65, 0.5), false)] {
            fixture.studio.selection.clear();
            fixture.studio.stage_pressed(x, y, false);
            fixture.studio.stage_released();
            let expected = if layer {
                &fixture.layer
            } else {
                &fixture.video
            };
            assert_eq!(fixture.studio.selection, vec![expected.clone()]);
        }

        fixture.studio.selection = vec![fixture.layer.clone()];
        fixture.studio.clip_set(ClipField::MaskInvert, 1.0);
        fixture.studio.commit_now();
        for ((x, y), layer) in [((0.5, 0.5), false), ((0.1, 0.1), true)] {
            fixture.studio.selection.clear();
            fixture.studio.stage_pressed(x, y, false);
            fixture.studio.stage_released();
            let expected = if layer {
                &fixture.layer
            } else {
                &fixture.video
            };
            assert_eq!(fixture.studio.selection, vec![expected.clone()]);
        }
    }

    #[test]
    fn effects_mask_preview_resolves_mixed_selection_before_a_mask_drag() {
        let mut fixture = EffectsMaskStudio::new("preview-mixed");
        fixture.toggle(true);
        let video_before = fixture.studio.clip(&fixture.video).unwrap().clone();
        fixture.studio.selection = vec![fixture.video.clone(), fixture.layer.clone()];
        fixture.studio.stage_pressed(0.55, 0.5, false);
        assert_eq!(fixture.studio.selection, vec![fixture.layer.clone()]);
        fixture.studio.stage_dragged(0.65, 0.5, false);
        fixture.studio.stage_released();
        assert_eq!(fixture.studio.clip(&fixture.video).unwrap(), &video_before);

        fixture.studio.selection = vec![fixture.video.clone()];
        fixture.studio.stage_pressed(0.6, 0.5, true);
        assert_eq!(
            fixture.studio.selection,
            vec![fixture.video.clone(), fixture.layer.clone()]
        );
        assert!(matches!(fixture.studio.gesture, Gesture::None));
        fixture.studio.stage_pressed(0.6, 0.5, true);
        assert_eq!(fixture.studio.selection, vec![fixture.video.clone()]);
        assert!(matches!(fixture.studio.gesture, Gesture::None));
    }

    #[test]
    fn effects_mask_preview_picks_visible_feather_and_expansion() {
        let mut fixture = EffectsMaskStudio::new("preview-soft-edge");
        fixture.toggle(true);
        fixture.studio.clip_set(ClipField::MaskFeather, 0.2);
        fixture.studio.commit_now();
        // The hard right edge is x=0.685625; the feather reaches beyond it.
        fixture.studio.selection.clear();
        fixture.studio.stage_pressed(0.7, 0.5, false);
        fixture.studio.stage_released();
        assert_eq!(fixture.studio.selection, vec![fixture.layer.clone()]);
        fixture.studio.stage_pressed(0.75, 0.5, false);
        fixture.studio.stage_released();
        assert_eq!(fixture.studio.selection, vec![fixture.video.clone()]);

        fixture.studio.selection = vec![fixture.layer.clone()];
        fixture.studio.clip_set(ClipField::MaskFeather, 0.0);
        fixture.studio.clip_set(ClipField::MaskExpand, 0.1);
        fixture.studio.commit_now();
        fixture.studio.selection.clear();
        fixture.studio.stage_pressed(0.72, 0.5, false);
        fixture.studio.stage_released();
        assert_eq!(fixture.studio.selection, vec![fixture.layer.clone()]);
    }

    #[test]
    fn effects_mask_preview_skips_disabled_invisible_locked_and_expired_layers() {
        let mut fixture = EffectsMaskStudio::new("preview-guards");
        fixture.toggle(true);
        let lane = fixture.studio.clip(&fixture.layer).unwrap().lane;
        fixture.studio.clip_set(ClipField::MaskOpacity, 0.0);
        fixture.studio.commit_now();
        fixture.studio.selection.clear();
        fixture.studio.stage_pressed(0.5, 0.5, false);
        fixture.studio.stage_released();
        assert_eq!(fixture.studio.selection, vec![fixture.video.clone()]);

        fixture.studio.selection = vec![fixture.layer.clone()];
        fixture.studio.clip_set(ClipField::MaskOpacity, 1.0);
        fixture.studio.commit_now();
        fixture.toggle(false);
        fixture.studio.selection.clear();
        fixture.studio.stage_pressed(0.5, 0.5, false);
        fixture.studio.stage_released();
        assert_eq!(fixture.studio.selection, vec![fixture.video.clone()]);

        fixture.studio.selection = vec![fixture.layer.clone()];
        fixture.toggle(true);
        fixture
            .studio
            .lanes
            .lane_view
            .entry(lane.to_string())
            .or_default()
            .locked = true;
        fixture.studio.selection.clear();
        fixture.studio.stage_pressed(0.5, 0.5, false);
        fixture.studio.stage_released();
        assert_eq!(fixture.studio.selection, vec![fixture.video.clone()]);
        fixture
            .studio
            .lanes
            .lane_view
            .get_mut(&lane.to_string())
            .unwrap()
            .locked = false;

        fixture.studio.apply(Command::SetTrackFlag {
            lane,
            flag: LaneFlag::Visible,
            value: false,
        });
        fixture.studio.selection.clear();
        fixture.studio.stage_pressed(0.5, 0.5, false);
        fixture.studio.stage_released();
        assert_eq!(fixture.studio.selection, vec![fixture.video.clone()]);
        fixture.studio.apply(Command::SetTrackFlag {
            lane,
            flag: LaneFlag::Visible,
            value: true,
        });
        fixture.studio.playhead = 5.0;
        fixture.studio.stage_pressed(0.5, 0.5, false);
        fixture.studio.stage_released();
        assert!(fixture.studio.selection.is_empty());
    }

    #[test]
    fn effects_mask_preview_picks_the_topmost_overlapping_layer() {
        let mut fixture = EffectsMaskStudio::new("preview-overlap");
        fixture.toggle(true);
        let upper = fixture
            .studio
            .apply_making(Command::AddLayerClip {
                start: Tick::ZERO,
                len: Some(doc_view::len(5.0)),
                package: "cutsub.blur".into(),
                name: "Upper blur".into(),
                sound: false,
                lane: None,
            })
            .unwrap();
        fixture.studio.selection = vec![upper.clone()];
        fixture.toggle(true);
        fixture.studio.clip_set(ClipField::MaskX, 0.2);
        fixture.studio.commit_now();
        for ((x, y), expected) in [
            ((0.6, 0.5), upper.clone()),
            ((0.4, 0.5), fixture.layer.clone()),
            ((0.1, 0.1), fixture.video.clone()),
        ] {
            fixture.studio.selection.clear();
            fixture.studio.stage_pressed(x, y, false);
            fixture.studio.stage_released();
            assert_eq!(fixture.studio.selection, vec![expected]);
        }
    }

    #[test]
    fn effects_mask_preview_picks_the_animated_mask_at_the_playhead() {
        let mut fixture = EffectsMaskStudio::new("preview-keyed");
        fixture.toggle(true);
        let mask = fixture.mask().id;
        let item = doc_view::parse::<ItemId>(&fixture.layer).unwrap();
        for (at, value) in [(0.0, -0.25), (1.0, 0.25)] {
            fixture.studio.apply(Command::SetMaskKey {
                item,
                mask,
                number: MaskNumber::X,
                at: doc_view::tick(at),
                value,
                ease: model::Ease::LINEAR,
            });
        }
        fixture.studio.playhead = 1.0;
        fixture.studio.selection.clear();
        fixture.studio.stage_pressed(0.75, 0.5, false);
        fixture.studio.stage_released();
        assert_eq!(fixture.studio.selection, vec![fixture.layer.clone()]);
        fixture.studio.stage_pressed(0.25, 0.5, false);
        fixture.studio.stage_released();
        assert_eq!(fixture.studio.selection, vec![fixture.video.clone()]);
    }

    #[test]
    fn effects_mask_batch_skips_locked_layers_and_has_no_ambiguous_stage_gizmo() {
        let mut fixture = EffectsMaskStudio::new("batch");
        let other = fixture
            .studio
            .apply_making(Command::AddLayerClip {
                start: Tick::ZERO,
                len: Some(doc_view::len(5.0)),
                package: "cutsub.blur".into(),
                name: "Other blur".into(),
                sound: false,
                lane: None,
            })
            .unwrap();
        let locked_lane = fixture.studio.clip(&other).unwrap().lane;
        fixture
            .studio
            .lanes
            .lane_view
            .entry(locked_lane.to_string())
            .or_default()
            .locked = true;
        fixture.studio.selection = vec![fixture.layer.clone(), other.clone()];
        fixture.toggle(true);
        assert!(
            fixture
                .studio
                .current_mask(fixture.studio.clip(&fixture.layer).unwrap())
                .is_some()
        );
        assert!(fixture.studio.clip(&other).unwrap().masks.is_empty());
        assert!(
            !fixture
                .studio
                .stage_items()
                .iter()
                .any(|item| item.kind == ClipKind::Effect)
        );
        fixture.studio.selection = vec![fixture.layer.clone()];
        fixture.studio.playhead = 5.0;
        assert!(
            !fixture
                .studio
                .stage_items()
                .iter()
                .any(|item| item.id.as_str() == fixture.layer)
        );
        fixture.studio.playhead = 0.5;
        let lane = fixture.studio.clip(&fixture.layer).unwrap().lane;
        fixture
            .studio
            .lanes
            .lane_view
            .entry(lane.to_string())
            .or_default()
            .locked = true;
        assert!(
            !fixture
                .studio
                .stage_items()
                .iter()
                .any(|item| item.id.as_str() == fixture.layer)
        );
        fixture
            .studio
            .stage_grip_pressed(&fixture.layer, 20, 0.5, 0.5);
        assert!(matches!(fixture.studio.gesture, Gesture::None));
    }

    fn masks(ids: &[&str]) -> Vec<Mask> {
        ids.iter()
            .map(|id| doc_view::mask_of(doc_view::parse(id).unwrap(), EngineShape::Circle))
            .collect()
    }

    #[test]
    fn the_current_mask_is_the_picked_one_or_the_first() {
        let list = masks(&["mk1", "mk2"]);
        let list: Vec<&Mask> = list.iter().collect();
        assert_eq!(current_index(&list, Some("mk2")), Some(1));
        assert_eq!(current_index(&list, Some("mk9")), Some(0));
        assert_eq!(current_index(&list, None), Some(0));
        assert_eq!(current_index(&[], Some("mk1")), None);
        // A mask made on the echo is the newest.
        let fresh = doc_view::new_mask_id().to_string();
        assert_eq!(current_index(&list, Some(&fresh)), Some(1));
    }

    #[test]
    fn every_mask_number_field_names_a_number_a_shape_has() {
        let mask = doc_view::mask_of(doc_view::new_mask_id(), EngineShape::Rectangle);
        for field in MASK_KEY_FIELDS {
            let number = mask_number_of(field).expect("a number");
            assert!(doc_view::mask_number(&mask, number).is_some(), "{number:?}");
            assert!(mask_knob(number).is_some(), "{number:?}");
            assert!(is_mask_field(field));
        }
        assert!(!is_mask_field(ClipField::Scale));
    }
}
