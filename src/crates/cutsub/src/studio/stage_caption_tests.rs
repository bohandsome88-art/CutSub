// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Preview gestures land as one edit across the physical caption lane.

use cutsub_doc::commands::{self, Command, Cue};
use cutsub_doc::model::{
    Animated, CaptionLook, Color, Effect, Entry, Item, ItemId, Key, LaneId, Mask, MediaKind, Model,
    SubtitleCueMeta, SubtitleRole, SubtitleTrackMeta, TextRun,
};
use cutsub_doc::{Budget, History, Origin, file};

use super::stage::stage_edit_commands;
use crate::doc_view::{self, bench::Bench};

struct Captions {
    bench: Bench,
    first: ItemId,
    later: ItemId,
    other: ItemId,
    title: ItemId,
    video: ItemId,
}

fn caption_lane(bench: &mut Bench, words: &[(&str, f64)]) -> LaneId {
    bench
        .apply(&Command::PlaceCaptions {
            cues: words
                .iter()
                .map(|(words, start)| Cue {
                    start: doc_view::tick(*start),
                    len: doc_view::len(2.0),
                    words: (*words).into(),
                })
                .collect(),
            look: CaptionLook::default(),
            lane: None,
        })
        .created
        .and_then(|id| id.typed())
        .expect("the caption lane")
}

impl Captions {
    fn new() -> Self {
        let mut bench = Bench::new();
        let media = bench.add_media("scene.mp4", MediaKind::Video, 10.0);
        let main = bench.main_lane();
        let video = bench.add_clip(media, main, 0.0);
        let lane = caption_lane(&mut bench, &[("First words", 0.0), ("Later words", 3.0)]);
        let ids: Vec<_> = doc_view::on_lane(bench.doc(), lane)
            .map(|(id, _)| id)
            .collect();
        let (first, later) = (ids[0], ids[1]);
        let other_lane = caption_lane(&mut bench, &[("Other language", 0.0)]);
        let other = doc_view::on_lane(bench.doc(), other_lane).next().unwrap().0;
        let title = bench
            .apply(&Command::AddTextClip {
                start: doc_view::tick(6.0),
                len: Some(doc_view::len(2.0)),
                lane: Some(main),
                above: true,
                offset_y: None,
                title: None,
            })
            .created
            .and_then(|id| id.typed())
            .expect("the ordinary title");
        let mut draft = bench.document.begin("Distinct cue styling", Origin(0));
        // The logical group is deliberately shared: only the physical lane follows.
        for id in [lane, other_lane] {
            draft
                .lanes
                .update(id, |lane| {
                    lane.subtitle_track = Some(SubtitleTrackMeta::new(
                        "shared-group",
                        "en",
                        SubtitleRole::Primary,
                    ));
                })
                .unwrap();
        }
        let effect = Effect::new(draft.mint().unwrap(), "cutsub.blur");
        let mask = Mask::circle(draft.mint().unwrap());
        draft
            .items
            .update(later, |item| {
                item.name = "Individually styled later cue".into();
                item.offset = doc_view::tick(0.4);
                item.picture.offset_x = Animated::fixed(-0.2);
                item.picture.offset_y = Animated::fixed(0.1);
                item.picture.scale = Animated::fixed(0.8);
                item.picture.rotation = Animated::fixed(7.0);
                item.picture.opacity = Animated::fixed(0.65);
                item.effects.push(Entry::Known(effect));
                item.masks.push(Entry::Known(mask));
                item.subtitle = Some(SubtitleCueMeta {
                    cue_key: "later-cue".into(),
                    original_text: "Original later words".into(),
                    source_language: "en".into(),
                    speaker: Some("Speaker B".into()),
                    ..Default::default()
                });
                let text = doc_view::title_mut(item).unwrap();
                text.font_family = "Distinct family".into();
                text.font_size = 0.055;
                text.color = Color::BLACK;
                text.max_width = 0.7;
                text.max_height = 0.25;
                text.runs.push(TextRun {
                    start: 0,
                    end: 5,
                    color: Some(Color::WHITE),
                    font_scale: Some(1.2),
                    font_weight: Some(800.0),
                    italic: Some(true),
                    underline: None,
                    strikethrough: None,
                    stroke_color: None,
                });
            })
            .unwrap();
        bench.document = draft.commit().expect("a valid styled cue").into_document();
        Self {
            bench,
            first,
            later,
            other,
            title,
            video,
        }
    }

    fn item(&self, id: ItemId) -> Item {
        doc_view::item(self.bench.doc(), id).unwrap().clone()
    }

    fn echo(&self, id: ItemId, edit: impl FnOnce(&mut Item)) -> Model {
        let mut echo = self.bench.doc().clone();
        echo.items.update(id, edit).unwrap();
        echo
    }

    fn release(&mut self, id: ItemId, echo: &Model) {
        let commands = stage_edit_commands(self.bench.doc(), echo, &[id.to_string()], 0.5);
        assert!(!commands.is_empty(), "a changed gesture makes an edit");
        self.bench.apply(&Command::Batch { commands });
    }

    fn unchanged_outside(&self, before: &Model, touched: &[ItemId]) {
        for (id, item) in before.items.iter() {
            if !touched.contains(&id) {
                assert_eq!(
                    doc_view::item(self.bench.doc(), id),
                    Some(item.as_ref()),
                    "{id}"
                );
            }
        }
        assert_eq!(
            self.bench.doc().lanes,
            before.lanes,
            "lane defaults stay intact"
        );
    }
}

#[test]
fn moving_one_caption_sets_absolute_position_on_the_later_cue_only_in_its_lane() {
    let mut captions = Captions::new();
    let before = captions.bench.doc().clone();
    let echo = captions.echo(captions.first, |item| {
        item.picture.offset_x.value = 0.3;
        item.picture.offset_y.value = -0.25;
    });
    let mut expected = captions.item(captions.later);
    expected.picture.offset_x.value = 0.3;
    expected.picture.offset_y.value = -0.25;
    captions.release(captions.first, &echo);
    assert_eq!(
        captions.item(captions.first),
        *doc_view::item(&echo, captions.first).unwrap()
    );
    assert_eq!(
        captions.item(captions.later),
        expected,
        "all other cue data survives"
    );
    captions.unchanged_outside(&before, &[captions.first, captions.later]);
    assert_ne!(captions.item(captions.other).lane, expected.lane);
    assert!(
        doc_view::start_s(&expected) > 0.5,
        "the sibling is off the playhead"
    );
}

#[test]
fn scale_and_both_text_box_grips_keep_each_cues_words_and_styling() {
    for dimension in ["scale", "width", "height"] {
        let mut captions = Captions::new();
        let before = captions.bench.doc().clone();
        let change = |item: &mut Item| match dimension {
            "scale" => item.picture.scale.value = 1.45,
            "width" => doc_view::title_mut(item).unwrap().max_width = 0.42,
            "height" => doc_view::title_mut(item).unwrap().max_height = 0.19,
            _ => unreachable!(),
        };
        let echo = captions.echo(captions.first, change);
        let mut expected = captions.item(captions.later);
        change(&mut expected);
        captions.release(captions.first, &echo);
        assert_eq!(captions.item(captions.later), expected, "{dimension}");
        assert_eq!(
            captions.item(captions.first),
            *doc_view::item(&echo, captions.first).unwrap()
        );
        captions.unchanged_outside(&before, &[captions.first, captions.later]);
    }
}

#[test]
fn a_click_without_a_change_emits_no_commands() {
    let captions = Captions::new();
    assert!(
        stage_edit_commands(
            captions.bench.doc(),
            captions.bench.doc(),
            &[captions.first.to_string()],
            0.5,
        )
        .is_empty()
    );
}

#[test]
fn ordinary_titles_video_and_rotation_stay_local() {
    for kind in ["title", "video", "rotation"] {
        let mut captions = Captions::new();
        let before = captions.bench.doc().clone();
        let id = match kind {
            "title" => captions.title,
            "video" => captions.video,
            _ => captions.first,
        };
        let echo = captions.echo(id, |item| {
            if kind == "rotation" {
                item.picture.rotation.value = 32.0;
            } else {
                item.picture.offset_x.value = 0.3;
                item.picture.scale.value = 1.4;
            }
        });
        captions.release(id, &echo);
        assert_eq!(
            captions.item(id),
            *doc_view::item(&echo, id).unwrap(),
            "{kind}"
        );
        captions.unchanged_outside(&before, &[id]);
    }
}

#[test]
fn a_keyed_move_writes_the_siblings_own_content_time_and_keeps_its_other_keys() {
    let mut captions = Captions::new();
    let mut draft = captions.bench.document.begin("Key both cues", Origin(0));
    draft
        .items
        .update(captions.first, |item| {
            item.picture.offset_x.keys = vec![
                Key::linear(doc_view::tick(0.0), 0.0),
                Key::linear(doc_view::tick(1.0), 0.2),
            ];
        })
        .unwrap();
    draft
        .items
        .update(captions.later, |item| {
            item.picture.offset_x.keys = vec![
                Key::linear(doc_view::tick(0.4), -0.1),
                Key::linear(doc_view::tick(1.4), -0.3),
            ];
        })
        .unwrap();
    captions.bench.document = draft.commit().unwrap().into_document();
    let before = captions.bench.doc().clone();
    let echo = captions.echo(captions.first, |item| {
        let at = doc_view::content_at(item, doc_view::tick(0.5));
        doc_view::write_at(&mut item.picture.offset_x, 0.35, at);
    });
    let mut expected = captions.item(captions.later);
    let at = doc_view::content_at(&expected, doc_view::tick(0.5));
    assert_eq!(at, doc_view::tick(0.4), "held to the later cue's head");
    doc_view::write_at(&mut expected.picture.offset_x, 0.35, at);
    captions.release(captions.first, &echo);
    assert_eq!(
        captions.item(captions.first),
        *doc_view::item(&echo, captions.first).unwrap()
    );
    assert_eq!(captions.item(captions.later), expected);
    captions.unchanged_outside(&before, &[captions.first, captions.later]);
}

#[test]
fn a_sibling_already_at_the_final_position_keeps_its_eased_animation() {
    let mut captions = Captions::new();
    let mut draft = captions
        .bench
        .document
        .begin("Ease the later cue's position", Origin(0));
    draft
        .items
        .update(captions.later, |item| {
            item.offset = doc_view::tick(0.5);
            item.picture.offset_x.keys = vec![
                Key::linear(doc_view::tick(0.0), 0.0),
                Key {
                    at: doc_view::tick(1.0),
                    value: 1.0,
                    ease: cutsub_doc::model::Ease::Bezier {
                        x1: 1.0 / 3.0,
                        y1: 0.0,
                        x2: 2.0 / 3.0,
                        y2: 0.0,
                    },
                },
            ];
        })
        .unwrap();
    captions.bench.document = draft.commit().unwrap().into_document();
    let before = captions.bench.doc().clone();
    let sibling = captions.item(captions.later);
    let at = doc_view::content_at(&sibling, doc_view::tick(0.5));
    assert_eq!(at, doc_view::tick(0.5));
    assert!((doc_view::value_at(&sibling.picture.offset_x, at) - 0.125).abs() < 1e-9);
    let echo = captions.echo(captions.first, |item| item.picture.offset_x.value = 0.125);

    captions.release(captions.first, &echo);

    assert_eq!(captions.item(captions.first).picture.offset_x.value, 0.125);
    assert_eq!(
        captions.item(captions.later),
        sibling,
        "an already matching sibling must keep its keys and easing intact"
    );
    captions.unchanged_outside(&before, &[captions.first]);
}

#[test]
fn a_horizontal_drag_does_not_commit_or_propagate_an_unchanged_keyed_y() {
    let mut captions = Captions::new();
    let mut draft = captions
        .bench
        .document
        .begin("Key the vertical position", Origin(0));
    draft
        .items
        .update(captions.first, |item| {
            item.picture.offset_y.keys = vec![
                Key::linear(doc_view::tick(0.0), 0.0),
                Key::linear(doc_view::tick(1.0), 0.4),
            ];
        })
        .unwrap();
    captions.bench.document = draft.commit().unwrap().into_document();
    let before = captions.bench.doc().clone();
    let original_y = captions.item(captions.first).picture.offset_y;
    let echo = captions.echo(captions.first, |item| {
        let at = doc_view::content_at(item, doc_view::tick(0.5));
        let shown_y = doc_view::value_at(&item.picture.offset_y, at);
        assert!((shown_y - 0.2).abs() < 1e-9);
        // A stage move writes both axes even when the pointer only moves across.
        doc_view::write_at(&mut item.picture.offset_x, 0.3, at);
        doc_view::write_at(&mut item.picture.offset_y, shown_y, at);
    });
    let mut expected = captions.item(captions.later);
    expected.picture.offset_x.value = 0.3;
    captions.release(captions.first, &echo);
    assert_eq!(captions.item(captions.first).picture.offset_x.value, 0.3);
    assert_eq!(
        captions.item(captions.first).picture.offset_y,
        original_y,
        "an unchanged axis must keep its original keys and easing"
    );
    assert_eq!(
        captions.item(captions.later),
        expected,
        "only the changed horizontal position follows to the sibling"
    );
    captions.unchanged_outside(&before, &[captions.first, captions.later]);
}

#[test]
fn a_keyed_drag_returning_to_its_start_emits_no_commands() {
    let mut captions = Captions::new();
    let mut draft = captions
        .bench
        .document
        .begin("Key both position axes", Origin(0));
    draft
        .items
        .update(captions.first, |item| {
            item.picture.offset_x.keys = vec![
                Key::linear(doc_view::tick(0.0), -0.2),
                Key::linear(doc_view::tick(1.0), 0.4),
            ];
            item.picture.offset_y.keys = vec![
                Key::linear(doc_view::tick(0.0), 0.0),
                Key::linear(doc_view::tick(1.0), 0.4),
            ];
        })
        .unwrap();
    captions.bench.document = draft.commit().unwrap().into_document();
    let before = captions.bench.doc().clone();
    let echo = captions.echo(captions.first, |item| {
        let at = doc_view::content_at(item, doc_view::tick(0.5));
        let x = doc_view::value_at(&item.picture.offset_x, at);
        let y = doc_view::value_at(&item.picture.offset_y, at);
        doc_view::write_at(&mut item.picture.offset_x, x, at);
        doc_view::write_at(&mut item.picture.offset_y, y, at);
    });
    let commands = stage_edit_commands(
        captions.bench.doc(),
        &echo,
        &[captions.first.to_string()],
        0.5,
    );
    assert!(
        commands.is_empty(),
        "returning to the displayed values creates no history: {commands:?}"
    );
    captions.bench.apply(&Command::Batch { commands });
    assert_eq!(
        captions.bench.doc(),
        &before,
        "no cue, including a sibling, changes"
    );
}

#[test]
fn a_lane_gesture_is_one_undo_step_and_survives_a_project_round_trip() {
    let captions = Captions::new();
    let before = captions.bench.document.clone();
    let echo = captions.echo(captions.first, |item| item.picture.offset_y.value = -0.3);
    let command = Command::Batch {
        commands: stage_edit_commands(
            captions.bench.doc(),
            &echo,
            &[captions.first.to_string()],
            0.5,
        ),
    };
    let mut history: History<cutsub_doc::model::Model, Command, ()> =
        History::new(before.clone(), Budget::default());
    let commit = commands::run(history.current(), &command, Origin(0))
        .unwrap()
        .commit
        .unwrap();
    history
        .record(commit, cutsub_doc::Entry::new(vec![command], (), ()))
        .unwrap();
    let after = history.current().clone();
    for id in [captions.first, captions.later] {
        assert_eq!(
            doc_view::item(&after, id).unwrap().picture.offset_y.value,
            -0.3
        );
    }
    assert_eq!(history.undo_len(), 1);
    assert!(history.undo().unwrap().document.same_content(&before));
    assert!(!history.can_undo());
    assert!(history.redo().unwrap().document.same_content(&after));
    let reopened = file::read(file::write(history.current()).as_bytes()).unwrap();
    assert!(reopened.notes.is_empty(), "{:?}", reopened.notes);
    assert_eq!(reopened.document.tables(), after.tables());
}
