// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors
//! Text formatting targets and document commands, independent of the window.

use std::collections::HashSet;

use cutsub_doc::commands::{Command, ItemPatch};
use cutsub_doc::model::{Content, ItemId, LaneId, Model, Title};

pub(super) fn targets(
    doc: &Model,
    selected: &[ItemId],
    whole_lane: bool,
    locked: impl Fn(LaneId) -> bool,
) -> Vec<ItemId> {
    let mut seen = HashSet::new();
    let mut ids: Vec<_> = selected
        .iter()
        .copied()
        .filter(|id| {
            doc.items
                .get(*id)
                .is_some_and(|item| matches!(item.content, Content::Title(_)) && !locked(item.lane))
                && seen.insert(*id)
        })
        .collect();
    if whole_lane {
        let mut lanes = HashSet::new();
        let selected_lanes: Vec<_> = ids
            .iter()
            .filter_map(|id| {
                let lane = doc.items.get(*id)?.lane;
                lanes.insert(lane).then_some(lane)
            })
            .collect();
        for lane in selected_lanes {
            for (id, _, _) in doc.items.index().on_lane(lane) {
                if title(doc, id).is_some() && seen.insert(id) {
                    ids.push(id);
                }
            }
        }
    }
    ids
}

pub(super) fn preset_commands(
    doc: &Model,
    ids: &[ItemId],
    style: &Title,
    whole_lane: bool,
) -> Vec<Command> {
    let mut commands = Vec::new();
    let mut lanes = HashSet::new();
    let mut seen = HashSet::new();
    for id in ids.iter().copied().filter(|id| seen.insert(*id)) {
        let Some(current) = title(doc, id) else {
            continue;
        };
        let next = preset_title(style, current);
        if next != *current {
            commands.push(Command::UpdateClip {
                item: id,
                patch: ItemPatch {
                    title: Some(next),
                    ..Default::default()
                },
            });
            // UpdateClip derives a title's name from its words; retain a custom name.
            let item = doc.items.get(id).unwrap();
            commands.push(Command::UpdateClip {
                item: id,
                patch: ItemPatch {
                    name: Some(item.name.clone()),
                    ..Default::default()
                },
            });
        }
        let lane_id = doc.items.get(id).unwrap().lane;
        if whole_lane
            && lanes.insert(lane_id)
            && let Some(look) = doc
                .lanes
                .get(lane_id)
                .and_then(|lane| lane.captions.as_ref())
        {
            let mut next = look.clone();
            next.title = preset_title(style, &look.title);
            if next != *look {
                commands.push(Command::SetCaptionDefaults {
                    lane: lane_id,
                    look: Some(next),
                });
            }
        }
    }
    commands
}

pub(super) fn default_commands(
    before: &Model,
    after: &Model,
    ids: &[ItemId],
    lanes: &[LaneId],
    replace_colours: [bool; 2],
) -> Vec<Command> {
    let mut commands = Vec::new();
    let mut seen = HashSet::new();
    for lane_id in lanes.iter().copied().filter(|id| seen.insert(*id)) {
        let Some(look) = before
            .lanes
            .get(lane_id)
            .and_then(|lane| lane.captions.as_ref())
        else {
            continue;
        };
        let changes: Vec<_> = ids
            .iter()
            .filter_map(|id| {
                if before.items.get(*id)?.lane != lane_id {
                    return None;
                }
                Some((title(before, *id)?, title(after, *id)?))
            })
            .collect();
        let mut next = look.clone();
        // A lane inherits only the fields edited, never a cue's unrelated overrides.
        macro_rules! changed {
            ($($field:ident),+ $(,)?) => {$(
                if let Some(value) = changes.iter().find_map(|(old, new)| {
                    (old.$field != new.$field).then(|| new.$field.clone())
                }) {
                    next.title.$field = value;
                }
            )+};
        }
        changed!(
            font_family,
            font_size,
            font_weight,
            italic,
            underline,
            strikethrough,
            color,
            opacity,
            align,
            case,
            line_height,
            tracking,
            max_width,
            max_height,
            stroke_width,
            shadow,
            plate_padding_x,
            plate_padding_y,
            plate_radius
        );
        if let Some((_, new)) = changes
            .iter()
            .find(|(old, new)| old.stroke_color != new.stroke_color)
        {
            if replace_colours[0] {
                next.title.stroke_color = new.stroke_color;
            } else {
                next.title.stroke_color.a = new.stroke_color.a;
            }
        }
        if let Some((_, new)) = changes.iter().find(|(old, new)| old.plate != new.plate) {
            next.title.plate = if replace_colours[1] {
                new.plate
            } else {
                new.plate.map(|colour| cutsub_doc::model::Color {
                    a: colour.a,
                    ..next.title.plate.unwrap_or(colour)
                })
            };
        }
        if next != *look {
            commands.push(Command::SetCaptionDefaults {
                lane: lane_id,
                look: Some(next),
            });
        }
    }
    commands
}

pub(super) fn preset_font(
    family: &str,
    required: bool,
    installed: Option<(String, String)>,
    carried: impl IntoIterator<Item = (String, String)>,
) -> Result<Option<(String, String)>, ()> {
    let installed = installed.or_else(|| {
        carried.into_iter().find(|(name, path)| {
            name == family.trim().trim_matches('"') && std::path::Path::new(path).is_file()
        })
    });
    if required && installed.is_none() {
        Err(())
    } else {
        Ok(installed)
    }
}

fn title(doc: &Model, id: ItemId) -> Option<&Title> {
    match &doc.items.get(id)?.content {
        Content::Title(title) => Some(title),
        _ => None,
    }
}

fn preset_title(style: &Title, current: &Title) -> Title {
    Title {
        content: current.content.clone(),
        runs: current.runs.clone(),
        max_width: current.max_width,
        max_height: current.max_height,
        align: current.align.clone(),
        ..style.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cutsub_doc::commands::{self, Cue};
    use cutsub_doc::model::{CaptionLook, Color, Content, Key, TextAlign, TextRun};
    use cutsub_doc::{Budget, Document, Entry, History, Origin, Tick, TickLen, file};

    fn run(doc: &mut Document<Model>, command: Command) -> Option<cutsub_doc::AnyId> {
        let outcome = commands::run(doc, &command, Origin(0)).unwrap();
        if let Some(commit) = outcome.commit {
            *doc = commit.into_document();
        }
        outcome.applied.created
    }

    fn captions(doc: &mut Document<Model>, count: usize, offset: f64) -> (LaneId, Vec<ItemId>) {
        let lane = run(
            doc,
            Command::PlaceCaptions {
                cues: (0..count)
                    .map(|i| Cue {
                        start: Tick::new(i as i64 * 3_000_000_000),
                        len: TickLen::new(1_000_000_000).unwrap(),
                        words: format!("Cue {i} — tiếng Việt"),
                    })
                    .collect(),
                look: CaptionLook {
                    offset_y: offset,
                    ..Default::default()
                },
                lane: None,
            },
        )
        .unwrap()
        .typed::<LaneId>()
        .unwrap();
        let ids = doc
            .items
            .index()
            .on_lane(lane)
            .map(|(id, _, _)| id)
            .collect();
        (lane, ids)
    }

    fn fixture() -> (Document<Model>, LaneId, Vec<ItemId>, LaneId, Vec<ItemId>) {
        let mut doc = Document::new();
        run(&mut doc, Command::AddTimeline);
        let (a, first) = captions(&mut doc, 2, 0.3);
        let (b, other) = captions(&mut doc, 1, -0.2);
        (doc, a, first, b, other)
    }

    fn sample() -> Title {
        Title {
            content: "PRESET SAMPLE MUST NOT REPLACE CUES".into(),
            font_family: "New preset face".into(),
            font_size: 0.065,
            font_weight: 900.0,
            color: Color::BLACK,
            stroke_width: 0.012,
            max_width: 0.99,
            max_height: 0.9,
            align: TextAlign::Right,
            runs: vec![TextRun {
                start: 0,
                end: 3,
                italic: Some(true),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn selected_mode_does_not_expand_caption_lane() {
        let (doc, _, ids, _, _) = fixture();
        assert_eq!(targets(&doc, &[ids[0]], false, |_| false), vec![ids[0]]);
        assert_eq!(
            targets(&doc, &[ids[1], ids[0], ids[1]], false, |_| false),
            vec![ids[1], ids[0]]
        );
    }

    #[test]
    fn whole_lane_expands_each_selected_physical_lane_once() {
        let (doc, _, ids, _, other) = fixture();
        let found = targets(&doc, &[ids[1], other[0]], true, |_| false);
        assert_eq!(found, vec![ids[1], other[0], ids[0]]);
        assert_eq!(targets(&doc, &[ids[0]], true, |_| false), ids);
    }

    #[test]
    fn locked_lanes_and_non_text_are_never_targets() {
        let (mut doc, lane, ids, _, other) = fixture();
        let shape = run(
            &mut doc,
            Command::AddShapeClip {
                start: Tick::new(6_000_000_000),
                len: None,
                name: "Shape".into(),
                style: None,
                lane: Some(lane),
                above: true,
            },
        )
        .unwrap()
        .typed::<ItemId>()
        .unwrap();
        assert!(targets(&doc, &[ids[0]], false, |l| l == lane).is_empty());
        assert!(targets(&doc, &[ids[0]], true, |l| l == lane).is_empty());
        assert_eq!(
            targets(&doc, &[shape, ids[0], other[0]], true, |l| l == lane),
            other
        );
        assert_eq!(targets(&doc, &[ids[0]], true, |_| false), ids);
        assert!(targets(&doc, &[], true, |_| false).is_empty());
    }

    #[test]
    fn ordinary_text_lanes_support_whole_lane_formatting() {
        let (mut doc, _, _, _, _) = fixture();
        let (lane, ids) = captions(&mut doc, 2, 0.0);
        run(&mut doc, Command::SetCaptionDefaults { lane, look: None });
        assert_eq!(targets(&doc, &[ids[0]], true, |_| false), ids);
    }

    #[test]
    fn preset_preserves_each_cues_words_runs_layout_animation_and_metadata() {
        let (mut doc, _, ids, _, _) = fixture();
        let mut draft = doc.begin("Individual cue", Origin(0));
        draft
            .items
            .update(ids[0], |item| {
                item.name = "Keep name".into();
                item.picture.offset_x.value = -0.15;
                item.picture.offset_y.keys = vec![Key::linear(Tick::new(100), -0.12)];
                item.subtitle = Some(cutsub_doc::model::SubtitleCueMeta {
                    cue_key: "keep-cue-identity".into(),
                    original_text: "Keep original words".into(),
                    source_language: "vi".into(),
                    ..Default::default()
                });
                if let Content::Title(text) = &mut item.content {
                    text.max_width = 0.64;
                    text.max_height = 0.19;
                    text.align = TextAlign::Left;
                    text.runs = vec![TextRun {
                        start: 0,
                        end: 3,
                        color: Some(Color::WHITE),
                        ..Default::default()
                    }];
                }
            })
            .unwrap();
        doc = draft.commit().unwrap().into_document();
        let before = doc.clone();
        let commands = preset_commands(&doc, &ids, &sample(), false);
        run(&mut doc, Command::Batch { commands });
        for id in ids {
            let mut expected = before.items.get(id).unwrap().as_ref().clone();
            if let Content::Title(text) = &mut expected.content {
                text.font_family = "New preset face".into();
                text.font_size = 0.065;
                text.font_weight = 900.0;
                text.color = Color::BLACK;
                text.stroke_width = 0.012;
            }
            assert_eq!(doc.items.get(id).unwrap().as_ref(), &expected);
        }
        assert_eq!(
            doc.lanes, before.lanes,
            "selected formatting never updates lane defaults"
        );
        assert_eq!(
            doc.items.len(),
            before.items.len(),
            "presets never insert text"
        );
    }

    #[test]
    fn whole_lane_preset_updates_defaults_on_each_lane_even_with_one_cue() {
        let (mut doc, a, ids, b, other) = fixture();
        let before = doc.clone();
        let selected: Vec<_> = ids.into_iter().chain(other).collect();
        let commands = preset_commands(&doc, &selected, &sample(), true);
        run(&mut doc, Command::Batch { commands });
        for lane in [a, b] {
            let look = doc.lanes.get(lane).unwrap().captions.as_ref().unwrap();
            let old = before.lanes.get(lane).unwrap().captions.as_ref().unwrap();
            assert_eq!(look.title.font_family, "New preset face");
            assert_eq!(look.title.font_weight, 900.0);
            assert_eq!(look.title.align, old.title.align);
            assert_eq!(look.title.max_width, old.title.max_width);
            assert_eq!(look.offset_y, old.offset_y);
            assert!(look.title.content.is_empty());
            assert!(look.title.runs.is_empty());
        }
    }

    #[test]
    fn manual_defaults_copy_only_the_changed_fields_per_lane() {
        let (mut doc, a, ids, b, other) = fixture();
        let mut draft = doc.begin("Cue overrides", Origin(0));
        for id in [ids[0], other[0]] {
            draft
                .items
                .update(id, |item| {
                    if let Content::Title(text) = &mut item.content {
                        text.max_width = 0.75;
                        text.italic = true;
                    }
                })
                .unwrap();
        }
        doc = draft.commit().unwrap().into_document();
        let before = doc.clone();
        let selected: Vec<_> = ids.into_iter().chain(other).collect();
        let mut echo = (*doc).clone();
        for id in &selected {
            echo.items
                .update(*id, |item| {
                    if let Content::Title(text) = &mut item.content {
                        text.font_size = 0.045;
                    }
                })
                .unwrap();
        }
        let commands = default_commands(&doc, &echo, &selected, &[a, b], [false; 2]);
        run(&mut doc, Command::Batch { commands });
        for lane in [a, b] {
            let mut expected = before.lanes.get(lane).unwrap().captions.clone().unwrap();
            expected.title.font_size = 0.045;
            assert_eq!(
                doc.lanes.get(lane).unwrap().captions.as_ref(),
                Some(&expected)
            );
        }
        assert_eq!(
            doc.items, before.items,
            "defaults-only commands leave existing cues alone"
        );
        assert!(default_commands(&before, &echo, &selected, &[], [false; 2]).is_empty());
    }

    #[test]
    fn opacity_changes_keep_default_rgb_but_explicit_colour_choices_replace_it() {
        for replace in [false, true] {
            let (mut doc, lane, ids, _, _) = fixture();
            let red = Color {
                r: 255,
                g: 0,
                b: 0,
                a: 255,
            };
            let mut draft = doc.begin("Cue colour override", Origin(0));
            draft
                .items
                .update(ids[0], |item| {
                    if let Content::Title(text) = &mut item.content {
                        text.stroke_color = red;
                        text.plate = Some(red);
                    }
                })
                .unwrap();
            draft
                .lanes
                .update(lane, |lane| {
                    lane.captions.as_mut().unwrap().title.plate = Some(Color::WHITE);
                })
                .unwrap();
            doc = draft.commit().unwrap().into_document();
            let mut echo = (*doc).clone();
            echo.items
                .update(ids[0], |item| {
                    if let Content::Title(text) = &mut item.content {
                        text.stroke_color.a = 128;
                        text.plate.as_mut().unwrap().a = 128;
                    }
                })
                .unwrap();
            let commands = default_commands(&doc, &echo, &ids, &[lane], [replace; 2]);
            run(&mut doc, Command::Batch { commands });
            let look = &doc
                .lanes
                .get(lane)
                .unwrap()
                .captions
                .as_ref()
                .unwrap()
                .title;
            assert_eq!(
                look.stroke_color,
                Color {
                    a: 128,
                    ..if replace { red } else { Color::BLACK }
                }
            );
            assert_eq!(
                look.plate,
                Some(Color {
                    a: 128,
                    ..if replace { red } else { Color::WHITE }
                })
            );
        }
    }

    #[test]
    fn missing_preset_source_uses_a_carried_font_but_absent_required_fonts_fail() {
        let cache =
            std::env::temp_dir().join(format!("cutsub-style-font-{}.ttf", std::process::id()));
        std::fs::write(&cache, b"a previously installed font file").unwrap();
        let carried = (
            "Cached face".to_owned(),
            cache.to_string_lossy().into_owned(),
        );
        assert_eq!(
            preset_font("Cached face", true, None, [carried.clone()]),
            Ok(Some(carried))
        );
        assert_eq!(preset_font("Missing face", true, None, []), Err(()));
        assert_eq!(preset_font("System face", false, None, []), Ok(None));
        std::fs::remove_file(cache).unwrap();
    }

    #[test]
    fn preset_batch_is_one_atomic_undo_and_roundtrips() {
        let (doc, _, ids, _, _) = fixture();
        let before = doc.clone();
        let command = Command::Batch {
            commands: preset_commands(&doc, &ids, &sample(), true),
        };
        let mut history: History<Model, Command, ()> = History::new(doc, Budget::default());
        let commit = commands::run(history.current(), &command, Origin(0))
            .unwrap()
            .commit
            .expect("preset changes document");
        history
            .record(commit, Entry::new(vec![command], (), ()))
            .unwrap();
        let after = history.current().clone();
        assert_eq!(history.undo_len(), 1);
        assert!(history.undo().unwrap().document.same_content(&before));
        assert!(!history.can_undo());
        assert!(history.redo().unwrap().document.same_content(&after));
        let reopened = file::read(file::write(&after).as_bytes()).unwrap();
        assert_eq!(reopened.document.tables(), after.tables());
        assert!(
            preset_commands(&after, &ids, &sample(), true).is_empty(),
            "unchanged presets add no undo step"
        );
    }
}
