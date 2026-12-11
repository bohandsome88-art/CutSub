// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Subtitle translations keep clocks, source words and one-step document history.

mod fixture;

use cutsub_doc::commands::{
    self, Command, ExpectedCue, SubtitleCueEdit, SubtitleTarget, SubtitleTextChange,
};
use cutsub_doc::model::{
    CaptionLook, Content, Item, ItemId, Model, SubtitleRole, SubtitleTrackMeta, Title,
    TranslationProvenance,
};
use cutsub_doc::{Budget, Document, Entry, History, Origin, Tick, TickLen};

fn source() -> (Document<Model>, ItemId) {
    let f = fixture::fixture();
    let mut draft = f.doc.begin("source captions", Origin(0));
    let id = draft.mint().unwrap();
    let title = Title {
        content: "Hello 👋".into(),
        font_weight: 700.0,
        ..Title::default()
    };
    let mut item = Item::new(
        f.low,
        Tick::new(705_600_001),
        TickLen::new(1_411_200_001).unwrap(),
        Content::Title(title),
    );
    item.offset = Tick::new(123);
    draft.items.insert(id, item).unwrap();
    (draft.commit().unwrap().into_document(), id)
}

fn provenance() -> TranslationProvenance {
    TranslationProvenance {
        provider: "test-provider".into(),
        profile_id: "test-profile".into(),
        request_fingerprint: "request-1".into(),
        prompt_version: 1,
        ..TranslationProvenance::default()
    }
}

fn apply(doc: &Document<Model>, ids: &[ItemId], group: &str) -> Command {
    Command::ApplySubtitleTranslation {
        expected: ids
            .iter()
            .map(|id| ExpectedCue::capture(*id, doc.tables()).unwrap())
            .collect(),
        changes: ids
            .iter()
            .map(|id| SubtitleTextChange {
                key: ExpectedCue::capture(*id, doc.tables()).unwrap().key,
                text: "Xin chào 👋".into(),
                provenance: provenance(),
            })
            .collect(),
        target: SubtitleTarget::NewTrack {
            look: Box::new(CaptionLook::default()),
        },
        track: SubtitleTrackMeta::new(group, "vi", SubtitleRole::Primary),
    }
}

fn translated(doc: &Document<Model>, group: &str) -> Vec<ItemId> {
    doc.tables()
        .items
        .iter()
        .filter_map(|(id, item)| {
            let lane = doc.tables().lanes.get(item.lane)?;
            (lane.subtitle_track.as_ref()?.group_key == group).then_some(id)
        })
        .collect()
}

#[test]
fn translation_keeps_exact_ticks_and_never_overwrites_the_source() {
    let (before, source) = source();
    let (after, _) = commands::made(&before, &apply(&before, &[source], "vi")).unwrap();
    assert_eq!(
        before.tables().items.get(source),
        after.tables().items.get(source)
    );
    let ids = translated(&after, "vi");
    assert_eq!(ids.len(), 1);
    let result = after.tables().items.get(ids[0]).unwrap();
    assert_eq!(result.start, Tick::new(705_600_001));
    assert_eq!(result.len.get(), 1_411_200_001);
    assert_eq!(result.offset, Tick::new(123));
    assert!(matches!(&result.content, Content::Title(t) if t.content == "Xin chào 👋"));
    let meta = result.subtitle.as_ref().unwrap();
    assert_eq!(meta.original_text, "Hello 👋");
    assert_eq!(meta.source_item, Some(source));
    assert!(!meta.is_stale(result));
}

#[test]
fn apply_is_one_undo_step_for_text_metadata_lanes_and_selection() {
    let (before, source) = source();
    let command = apply(&before, &[source], "vi");
    let outcome = commands::run(&before, &command, Origin(0)).unwrap();
    let expected_after = outcome.commit.as_ref().unwrap().document().clone();
    let mut history: History<Model, Command, Vec<ItemId>> =
        History::new(before.clone(), Budget::default());
    history
        .record(
            outcome.commit.unwrap(),
            Entry::new(
                vec![command],
                vec![source],
                outcome.applied.selection.unwrap(),
            ),
        )
        .unwrap();
    let undone = history.undo().unwrap();
    assert_eq!(undone.document.tables(), before.tables());
    assert_eq!(undone.selection, vec![source]);
    let redone = history.redo().unwrap();
    assert_eq!(redone.document.tables(), expected_after.tables());
}

#[test]
fn overlapping_import_uses_multiple_lanes_without_shortening_cues() {
    let f = fixture::fixture();
    let mut draft = f.doc.begin("overlapping source", Origin(0));
    let mut ids = Vec::new();
    for (lane, start, words) in [(f.low, 0, "A"), (f.high, 705_600_000, "B")] {
        let id = draft.mint().unwrap();
        draft
            .items
            .insert(
                id,
                Item::new(
                    lane,
                    Tick::new(start),
                    TickLen::new(1_411_200_000).unwrap(),
                    Content::Title(Title {
                        content: words.into(),
                        ..Title::default()
                    }),
                ),
            )
            .unwrap();
        ids.push(id);
    }
    let doc = draft.commit().unwrap().into_document();
    let (after, _) = commands::made(&doc, &apply(&doc, &ids, "vi")).unwrap();
    let mut cues: Vec<_> = translated(&after, "vi")
        .into_iter()
        .map(|id| after.tables().items.get(id).unwrap())
        .collect();
    cues.sort_by_key(|item| item.start);
    assert_eq!((cues[0].start.get(), cues[0].len.get()), (0, 1_411_200_000));
    assert_eq!(
        (cues[1].start.get(), cues[1].len.get()),
        (705_600_000, 1_411_200_000)
    );
    assert_ne!(cues[0].lane, cues[1].lane);
}

#[test]
fn invalid_cue_changes_nothing_and_does_not_mint_ids() {
    let (doc, source) = source();
    let mut command = apply(&doc, &[source], "vi");
    if let Command::ApplySubtitleTranslation { changes, .. } = &mut command {
        changes[0].text = " \n ".into();
    }
    let before = cutsub_doc::file::write(&doc);
    assert!(commands::made(&doc, &command).is_err());
    assert_eq!(cutsub_doc::file::write(&doc), before);
}

#[test]
fn edited_source_blocks_apply_without_overwriting_new_words() {
    let (doc, source) = source();
    let command = apply(&doc, &[source], "vi");
    let mut draft = doc.begin("manual source edit", Origin(0));
    draft
        .items
        .update(source, |item| {
            if let Content::Title(t) = &mut item.content {
                t.content = "Changed".into();
            }
        })
        .unwrap();
    let edited = draft.commit().unwrap().into_document();
    assert!(commands::made(&edited, &command).is_err());
    assert!(translated(&edited, "vi").is_empty());
}

#[test]
fn another_sequence_cannot_accept_a_late_translation() {
    let (doc, source) = source();
    let command = apply(&doc, &[source], "vi");
    let mut draft = doc.begin("other timeline", Origin(0));
    let sequence = draft.mint().unwrap();
    draft
        .sequences
        .insert(
            sequence,
            cutsub_doc::model::Sequence::new("Other", cutsub_doc::model::Frame::hd()),
        )
        .unwrap();
    draft.view.showing = Some(sequence);
    draft.view.tabs.push(sequence);
    let other = draft.commit().unwrap().into_document();
    assert!(commands::made(&other, &command).is_err());
}

#[test]
fn replaying_new_track_apply_does_not_duplicate_a_translation() {
    let (doc, source) = source();
    let command = apply(&doc, &[source], "vi");
    let (after, _) = commands::made(&doc, &command).unwrap();
    assert!(commands::made(&after, &command).is_err());
    assert_eq!(translated(&after, "vi").len(), 1);
}

#[test]
fn subtitle_metadata_round_trips_and_preserves_unknown_fields() {
    let (doc, source) = source();
    let (after, _) = commands::made(&doc, &apply(&doc, &[source], "vi")).unwrap();
    let text = cutsub_doc::file::write(&after);
    let opened = cutsub_doc::file::read(text.as_bytes()).unwrap();
    assert!(opened.notes.is_empty(), "{:?}", opened.notes);
    assert_eq!(opened.document.tables(), after.tables());
    let id = translated(&after, "vi")[0];
    let mut future: serde_json::Value = serde_json::from_str(&text).unwrap();
    future["items"][id.to_string()]["subtitle"]["future_field"] = serde_json::json!({"keep": 17});
    let reopened =
        cutsub_doc::file::read(serde_json::to_string(&future).unwrap().as_bytes()).unwrap();
    assert!(reopened.notes.is_empty());
    let saved: serde_json::Value =
        serde_json::from_str(&cutsub_doc::file::write(&reopened.document)).unwrap();
    assert_eq!(
        saved["items"][id.to_string()]["subtitle"]["future_field"]["keep"],
        17
    );
}

#[test]
fn old_project_opens_without_subtitle_fields_and_does_not_gain_them_on_save() {
    let (doc, _) = source();
    let text = cutsub_doc::file::write(&doc);
    assert!(!text.contains("subtitle"));
    let opened = cutsub_doc::file::read(text.as_bytes()).unwrap();
    assert!(opened.notes.is_empty());
    assert_eq!(cutsub_doc::file::write(&opened.document), text);
}

#[test]
fn edited_old_title_invalidates_translation_even_if_metadata_survived() {
    let (doc, source) = source();
    let (after, _) = commands::made(&doc, &apply(&doc, &[source], "vi")).unwrap();
    let id = translated(&after, "vi")[0];
    let mut draft = after.begin("an older editor only knows title words", Origin(0));
    draft
        .items
        .update(id, |item| {
            if let Content::Title(t) = &mut item.content {
                t.content = "Sửa tay".into();
            }
        })
        .unwrap();
    let edited = draft.commit().unwrap().into_document();
    let item = edited.tables().items.get(id).unwrap();
    assert!(item.subtitle.as_ref().unwrap().is_stale(item));
}

#[test]
fn replacing_a_translation_preserves_its_original_and_clock() {
    let (doc, source) = source();
    let (after, _) = commands::made(&doc, &apply(&doc, &[source], "vi")).unwrap();
    let id = translated(&after, "vi")[0];
    let mut command = apply(&after, &[id], "vi");
    if let Command::ApplySubtitleTranslation {
        target, changes, ..
    } = &mut command
    {
        *target = SubtitleTarget::Existing {
            group_key: "vi".into(),
        };
        changes[0].text = "Chào bạn".into();
    }
    let (rewritten, _) = commands::made(&after, &command).unwrap();
    let result = rewritten.tables().items.get(id).unwrap();
    assert_eq!(result.subtitle.as_ref().unwrap().original_text, "Hello 👋");
    assert_eq!(result.start.get(), 705_600_001);
    assert_eq!(translated(&rewritten, "vi"), vec![id]);
}

#[test]
fn group_configuration_and_visibility_change_together_without_deleting_captions() {
    let (doc, source) = source();
    let (after, _) = commands::made(&doc, &apply(&doc, &[source], "vi")).unwrap();
    let command = Command::SetSubtitleTrack {
        group_key: "vi".into(),
        track: SubtitleTrackMeta::new("vi", "vi", SubtitleRole::Secondary),
        visible: Some(false),
    };
    let (hidden, _) = commands::made(&after, &command).unwrap();
    let ids = translated(&hidden, "vi");
    assert_eq!(ids.len(), 1);
    let lane = hidden
        .tables()
        .lanes
        .get(hidden.tables().items.get(ids[0]).unwrap().lane)
        .unwrap();
    assert!(!lane.visible);
    assert_eq!(
        lane.subtitle_track.as_ref().unwrap().role,
        SubtitleRole::Secondary
    );
}

#[test]
fn editing_a_cue_keeps_original_metadata_and_invalidates_its_translation() {
    let (doc, source) = source();
    let (after, _) = commands::made(&doc, &apply(&doc, &[source], "vi")).unwrap();
    let id = translated(&after, "vi")[0];
    let command = Command::EditSubtitleCues {
        edits: vec![SubtitleCueEdit {
            item: id,
            text: Some("Sửa tay".into()),
            start: None,
            len: None,
        }],
    };
    let (edited, _) = commands::made(&after, &command).unwrap();
    let item = edited.tables().items.get(id).unwrap();
    assert_eq!(item.subtitle.as_ref().unwrap().original_text, "Hello 👋");
    assert!(item.subtitle.as_ref().unwrap().is_stale(item));
    assert_eq!(item.start.get(), 705_600_001);
}

#[test]
fn copying_a_subtitle_mints_a_new_cue_key() {
    let (doc, source) = source();
    let (after, _) = commands::made(&doc, &apply(&doc, &[source], "vi")).unwrap();
    let id = translated(&after, "vi")[0];
    let (copied, _) = commands::made(&after, &Command::DuplicateClips { items: vec![id] }).unwrap();
    let ids = translated(&copied, "vi");
    assert_eq!(ids.len(), 2);
    let a = &copied
        .tables()
        .items
        .get(ids[0])
        .unwrap()
        .subtitle
        .as_ref()
        .unwrap()
        .cue_key;
    let b = &copied
        .tables()
        .items
        .get(ids[1])
        .unwrap()
        .subtitle
        .as_ref()
        .unwrap()
        .cue_key;
    assert_ne!(a, b);
}

#[test]
fn a_duplicate_cue_identity_is_refused_by_document_validation() {
    let (doc, source) = source();
    let (after, _) = commands::made(&doc, &apply(&doc, &[source], "vi")).unwrap();
    let id = translated(&after, "vi")[0];
    let (copied, _) = commands::made(&after, &Command::DuplicateClips { items: vec![id] }).unwrap();
    let ids = translated(&copied, "vi");
    let first_key = copied
        .tables()
        .items
        .get(ids[0])
        .unwrap()
        .subtitle
        .as_ref()
        .unwrap()
        .cue_key
        .clone();
    let mut draft = copied.begin("a caller incorrectly reuses a cue key", Origin(0));
    draft
        .items
        .update(ids[1], |item| {
            item.subtitle.as_mut().unwrap().cue_key = first_key
        })
        .unwrap();
    assert!(
        draft.commit().is_err(),
        "two cues may not have the same stable identity"
    );
}

#[test]
fn empty_track_language_and_empty_original_words_are_refused() {
    let (doc, source) = source();
    let (after, _) = commands::made(&doc, &apply(&doc, &[source], "vi")).unwrap();
    let id = translated(&after, "vi")[0];
    let lane = after.tables().items.get(id).unwrap().lane;
    let mut draft = after.begin("invalid group", Origin(0));
    draft
        .lanes
        .update(lane, |l| {
            l.subtitle_track.as_mut().unwrap().language.clear()
        })
        .unwrap();
    assert!(
        draft.commit().is_err(),
        "an empty language is not a subtitle track"
    );
    let mut draft = after.begin("lost original", Origin(0));
    draft
        .items
        .update(id, |item| {
            item.subtitle.as_mut().unwrap().original_text.clear()
        })
        .unwrap();
    assert!(
        draft.commit().is_err(),
        "rewriting must not lose the original words"
    );
}

#[test]
fn a_subtitle_group_cannot_cross_timelines() {
    let (doc, source) = source();
    let (after, _) = commands::made(&doc, &apply(&doc, &[source], "vi")).unwrap();
    let id = translated(&after, "vi")[0];
    let original_lane = after.tables().items.get(id).unwrap().lane;
    let metadata = after
        .tables()
        .lanes
        .get(original_lane)
        .unwrap()
        .subtitle_track
        .clone();
    let mut draft = after.begin("incorrectly share a group across timelines", Origin(0));
    let sequence = draft.mint().unwrap();
    draft
        .sequences
        .insert(
            sequence,
            cutsub_doc::model::Sequence::new("Other", cutsub_doc::model::Frame::hd()),
        )
        .unwrap();
    let lane = draft.mint().unwrap();
    let mut new_lane =
        cutsub_doc::model::Lane::new(sequence, cutsub_doc::model::OrderKey::middle());
    new_lane.subtitle_track = metadata;
    draft.lanes.insert(lane, new_lane).unwrap();
    assert!(draft.commit().is_err(), "a group is owned by one sequence");
}

#[test]
fn retiming_overlapping_captions_allocates_lanes_and_keeps_each_clock() {
    let (doc, source) = source();
    let (after, _) = commands::made(&doc, &apply(&doc, &[source], "vi")).unwrap();
    let id = translated(&after, "vi")[0];
    let (copied, _) = commands::made(&after, &Command::DuplicateClips { items: vec![id] }).unwrap();
    let ids = translated(&copied, "vi");
    let edits = ids
        .iter()
        .map(|id| SubtitleCueEdit {
            item: *id,
            text: None,
            start: Some(Tick::new(999)),
            len: None,
        })
        .collect();
    let (retimed, _) = commands::made(&copied, &Command::EditSubtitleCues { edits }).unwrap();
    let a = retimed.tables().items.get(ids[0]).unwrap();
    let b = retimed.tables().items.get(ids[1]).unwrap();
    assert_eq!(a.start.get(), 999);
    assert_eq!(b.start.get(), 999);
    assert_eq!(a.len.get(), 1_411_200_001);
    assert_eq!(b.len.get(), 1_411_200_001);
    assert_ne!(a.lane, b.lane);
    assert!(a.subtitle.as_ref().unwrap().is_stale(a));
}

#[test]
fn subtitle_project_can_be_saved_and_reopened_on_disk() {
    let (doc, source) = source();
    let (after, _) = commands::made(&doc, &apply(&doc, &[source], "vi")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("project.cutsub");
    cutsub_doc::save::save_document(&path, &after).unwrap();
    let opened = cutsub_doc::save::open(&path).unwrap();
    assert_eq!(opened.document.tables(), after.tables());
}

fn existing_apply(doc: &Document<Model>, id: ItemId) -> Command {
    let mut command = apply(doc, &[id], "vi");
    if let Command::ApplySubtitleTranslation { target, .. } = &mut command {
        *target = SubtitleTarget::Existing {
            group_key: "vi".into(),
        };
    }
    command
}

#[test]
fn pending_existing_apply_refuses_an_edited_deleted_or_split_original() {
    let (doc, source) = source();
    let (after, _) = commands::made(&doc, &apply(&doc, &[source], "vi")).unwrap();
    let id = translated(&after, "vi")[0];
    let pending = existing_apply(&after, id);
    let operations = [
        Command::UpdateClip {
            item: source,
            patch: cutsub_doc::commands::ItemPatch {
                title: Some(Title {
                    content: "New source".into(),
                    ..Title::default()
                }),
                ..cutsub_doc::commands::ItemPatch::default()
            },
        },
        Command::RemoveClips {
            items: vec![source],
            ripple: false,
        },
        Command::SplitClips {
            items: vec![source],
            at: Tick::new(1_411_200_001),
        },
    ];
    for edit in operations {
        let (edited, _) = commands::made(&after, &edit).unwrap();
        assert!(
            commands::made(&edited, &pending).is_err(),
            "accepted stale original after {edit:?}"
        );
        assert_eq!(
            translated(&edited, "vi"),
            vec![id],
            "keep the last applied target"
        );
    }
}

#[test]
fn pending_apply_does_not_overwrite_newer_track_configuration() {
    let (doc, source) = source();
    let (after, _) = commands::made(&doc, &apply(&doc, &[source], "vi")).unwrap();
    let id = translated(&after, "vi")[0];
    let pending = existing_apply(&after, id);
    let mut track = SubtitleTrackMeta::new("vi", "vi", SubtitleRole::Primary);
    track.custom_prompt = "Keep my new prompt".into();
    let (edited, _) = commands::made(
        &after,
        &Command::SetSubtitleTrack {
            group_key: "vi".into(),
            track,
            visible: None,
        },
    )
    .unwrap();
    assert!(commands::made(&edited, &pending).is_err());
    let lane = edited.tables().items.get(id).unwrap().lane;
    assert_eq!(
        edited
            .tables()
            .lanes
            .get(lane)
            .unwrap()
            .subtitle_track
            .as_ref()
            .unwrap()
            .custom_prompt,
        "Keep my new prompt"
    );
}

#[test]
fn moving_to_a_new_timeline_lane_keeps_subtitle_group_operations_working() {
    let (doc, source) = source();
    let (after, _) = commands::made(&doc, &apply(&doc, &[source], "vi")).unwrap();
    let id = translated(&after, "vi")[0];
    let move_command = Command::MoveClipsToNewTrack {
        moves: vec![cutsub_doc::commands::ClipMove {
            item: id,
            start: Tick::new(777),
            lane: None,
        }],
        bottom: false,
    };
    let (moved, _) = commands::made(&after, &move_command).unwrap();
    assert_eq!(translated(&moved, "vi"), vec![id]);
    let (hidden, _) = commands::made(
        &moved,
        &Command::SetSubtitleTrack {
            group_key: "vi".into(),
            track: SubtitleTrackMeta::new("vi", "vi", SubtitleRole::Primary),
            visible: Some(false),
        },
    )
    .unwrap();
    let lane = hidden.tables().items.get(id).unwrap().lane;
    assert!(!hidden.tables().lanes.get(lane).unwrap().visible);
    commands::made(&moved, &existing_apply(&moved, id)).unwrap();
}

#[test]
fn a_collision_move_keeps_subtitle_group_ownership() {
    let (doc, source) = source();
    let (after, _) = commands::made(&doc, &apply(&doc, &[source], "vi")).unwrap();
    let id = translated(&after, "vi")[0];
    let (copied, _) = commands::made(&after, &Command::DuplicateClips { items: vec![id] }).unwrap();
    let ids = translated(&copied, "vi");
    let at = copied.tables().items.get(ids[1]).unwrap().start;
    let (moved, _) = commands::made(
        &copied,
        &Command::MoveClips {
            moves: vec![cutsub_doc::commands::ClipMove {
                item: ids[0],
                start: at,
                lane: None,
            }],
        },
    )
    .unwrap();
    assert_eq!(translated(&moved, "vi").len(), 2);
    assert_eq!(moved.tables().items.get(ids[0]).unwrap().start, at);
}

#[test]
fn completed_target_detects_changed_or_deleted_original_without_a_hard_reference() {
    let (doc, source) = source();
    let (after, _) = commands::made(&doc, &apply(&doc, &[source], "vi")).unwrap();
    let id = translated(&after, "vi")[0];
    let item = after.tables().items.get(id).unwrap();
    assert!(
        !item
            .subtitle
            .as_ref()
            .unwrap()
            .is_stale_in(item, after.tables())
    );
    let (deleted, _) = commands::made(
        &after,
        &Command::RemoveClips {
            items: vec![source],
            ripple: false,
        },
    )
    .unwrap();
    let item = deleted.tables().items.get(id).unwrap();
    assert!(
        item.subtitle
            .as_ref()
            .unwrap()
            .is_stale_in(item, deleted.tables())
    );
    let opened = cutsub_doc::file::read(cutsub_doc::file::write(&deleted).as_bytes()).unwrap();
    assert!(
        opened.notes.is_empty(),
        "a missing historical source must not discard captions"
    );
}
