//! Window-independent preview guards and the exact document Apply bridge.
use cutsub_doc::{
    Document, Origin, Tick, TickLen,
    commands::{self, ExpectedCue},
    model::*,
};
use cutsub_host::translation::session::*;
use cutsub_translation::{model::*, orchestrator::*, prompt::PROMPT_VERSION};

fn fixture() -> (Document<Model>, ItemId) {
    let doc = Document::<Model>::new();
    let mut d = doc.begin("fixture", Origin(0));
    let seq = d.mint().unwrap();
    let lane = d.mint().unwrap();
    let item = d.mint().unwrap();
    d.sequences
        .insert(seq, Sequence::new("One", Frame::hd()))
        .unwrap();
    d.view.showing = Some(seq);
    d.view.tabs = vec![seq];
    let mut row = Lane::new(seq, OrderKey::parse("a").unwrap());
    row.captions = Some(CaptionLook::default());
    d.lanes.insert(lane, row).unwrap();
    d.items
        .insert(
            item,
            Item::new(
                lane,
                Tick::new(705_600_001),
                TickLen::new(1_411_200_001).unwrap(),
                Content::Title(Title {
                    content: "Hello".into(),
                    ..Title::default()
                }),
            ),
        )
        .unwrap();
    (d.commit().unwrap().into_document(), item)
}
fn setup() -> (Document<Model>, TranslationJob, Ticket) {
    let (doc, _) = fixture();
    let choices = sources(doc.tables(), &[]);
    let snapshot = SourceSnapshot::capture(doc.tables(), &choices[0]).unwrap();
    let r = TranslationRequest::new(
        "pending",
        snapshot.inputs(),
        "auto",
        "vi",
        ProviderProfile::new("google", ProviderId::GoogleWeb),
    );
    let mut state = TranslationJob::default();
    let ticket = state.start(1, snapshot, r).unwrap();
    (doc, state, ticket)
}
fn setup_two_cues() -> (Document<Model>, TranslationJob, Ticket) {
    let (doc, first) = fixture();
    let lane = doc.items.get(first).unwrap().lane;
    let mut d = doc.begin("second cue", Origin(0));
    let second = d.mint().unwrap();
    d.items
        .insert(
            second,
            Item::new(
                lane,
                Tick::new(4_000_000_000),
                TickLen::new(705_600_000).unwrap(),
                Content::Title(Title {
                    content: "Second source".into(),
                    ..Title::default()
                }),
            ),
        )
        .unwrap();
    let doc = d.commit().unwrap().into_document();
    let choice = sources(doc.tables(), &[]).remove(0);
    let snapshot = SourceSnapshot::capture(doc.tables(), &choice).unwrap();
    let r = TranslationRequest::new(
        "pending",
        snapshot.inputs(),
        "auto",
        "vi",
        ProviderProfile::new("google", ProviderId::GoogleWeb),
    );
    let mut state = TranslationJob::default();
    let ticket = state.start(1, snapshot, r).unwrap();
    (doc, state, ticket)
}
fn output(state: &TranslationJob) -> TranslationOutput {
    TranslationOutput {
        job_id: state.request().unwrap().job_id.clone(),
        cues: state
            .request()
            .unwrap()
            .cues
            .iter()
            .map(|cue| TranslatedCue {
                key: cue.key.clone(),
                text: "Xin chào".into(),
                provider: Some(ProviderId::GoogleWeb),
                profile_id: Some("google".into()),
                model: None,
                prompt_version: PROMPT_VERSION,
                attempts: 1,
                fallback: false,
                rewritten: false,
                retained_draft: false,
                warnings: vec![],
            })
            .collect(),
        warnings: vec![],
    }
}
#[test]
fn translation_late_result_after_cancel_is_ignored() {
    let (doc, mut state, ticket) = setup();
    let result = output(&state);
    let flag = state.cancel_flag().unwrap();
    state.cancel();
    assert!(flag.load(std::sync::atomic::Ordering::Acquire));
    assert!(!state.finish(1, doc.tables(), &ticket, Ok(result)));
    assert_eq!(state.phase(), Phase::Cancelled);
    assert!(state.preview().is_none());
}
#[test]
fn translation_old_job_cannot_finish_new_job() {
    let (doc, mut state, old) = setup();
    let result = output(&state);
    let new = state
        .start(
            1,
            state.snapshot().unwrap().clone(),
            state.request().unwrap().clone(),
        )
        .unwrap();
    assert_ne!(old, new);
    assert!(!state.finish(1, doc.tables(), &old, Ok(result)));
    assert_eq!(state.phase(), Phase::Running);
}
#[test]
fn translation_project_switch_discards_progress() {
    let (doc, mut state, ticket) = setup();
    let result = output(&state);
    state.sync_scope(2, doc.tables().view.showing);
    assert!(!state.finish(2, doc.tables(), &ticket, Ok(result)));
    assert_eq!(state.phase(), Phase::Idle);
    assert_eq!(state.completed(), 0);
}
#[test]
fn translation_sequence_switch_and_back_cannot_revive_old_job() {
    let (doc, mut state, ticket) = setup();
    let result = output(&state);
    state.sync_scope(1, None);
    state.sync_scope(1, doc.tables().view.showing);
    assert!(!state.finish(1, doc.tables(), &ticket, Ok(result)));
    assert!(state.preview().is_none());
}
#[test]
fn translation_edited_source_blocks_apply() {
    let (doc, mut state, ticket) = setup();
    let result = output(&state);
    assert!(state.finish(1, doc.tables(), &ticket, Ok(result)));
    let id = state.snapshot().unwrap().expected[0].item;
    let mut d = doc.begin("edit", Origin(0));
    d.items
        .update(id, |item| {
            if let Content::Title(t) = &mut item.content {
                t.content = "Changed".into();
            }
        })
        .unwrap();
    let changed = d.commit().unwrap().into_document();
    assert!(
        state
            .apply_command(1, changed.tables(), CaptionLook::default())
            .is_err()
    );
    assert_eq!(state.phase(), Phase::Stale);
    assert!(state.preview().is_some());
}
#[test]
fn translation_preview_apply_preserves_exact_timing_and_source() {
    let (doc, mut state, ticket) = setup();
    let result = output(&state);
    state.finish(1, doc.tables(), &ticket, Ok(result));
    let expected = state.snapshot().unwrap().expected[0].clone();
    let command = state
        .apply_command(1, doc.tables(), CaptionLook::default())
        .unwrap();
    let (applied, _) = commands::made(&doc, &command).unwrap();
    let targets = applied
        .items
        .iter()
        .filter(|(id, _)| *id != expected.item)
        .map(|(_, i)| i)
        .collect::<Vec<_>>();
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].start, expected.start);
    assert_eq!(targets[0].len, expected.len);
    assert_eq!(
        ExpectedCue::capture(expected.item, applied.tables())
            .unwrap()
            .text,
        "Hello"
    );
    assert!(matches!(&targets[0].content,Content::Title(t) if t.content=="Xin chào"));
}
#[test]
fn translation_preview_edit_changes_only_the_matching_key_before_apply() {
    let (doc, mut state, ticket) = setup_two_cues();
    let result = output(&state);
    assert!(state.finish(1, doc.tables(), &ticket, Ok(result)));
    let inputs = state.request().unwrap().cues.clone();
    assert_eq!(inputs.len(), 2);
    let source_ids = state
        .snapshot()
        .unwrap()
        .expected
        .iter()
        .map(|cue| cue.item)
        .collect::<Vec<_>>();
    let first_key = inputs[0].key.clone();
    let edited_key = inputs[1].key.clone();

    assert!(state.edit_preview(&edited_key, "Bản dịch đã sửa"));
    assert!(!state.edit_preview(&CueKey::from("missing"), "không được thêm"));

    let preview = state.preview().unwrap();
    assert_eq!(preview.cues[0].key, first_key);
    assert_eq!(preview.cues[0].text, "Xin chào");
    assert_eq!(preview.cues[1].key, edited_key);
    assert_eq!(preview.cues[1].text, "Bản dịch đã sửa");
    assert_eq!(preview.cues[1].provider, Some(ProviderId::GoogleWeb));
    assert_eq!(preview.cues[1].profile_id.as_deref(), Some("google"));
    assert_eq!(state.accepted()[&edited_key].text, "Bản dịch đã sửa");

    let command = state
        .apply_command(1, doc.tables(), CaptionLook::default())
        .unwrap();
    let (applied, _) = commands::made(&doc, &command).unwrap();
    let mut target_texts = applied
        .items
        .iter()
        .filter(|(id, _)| !source_ids.contains(id))
        .filter_map(|(_, item)| match &item.content {
            Content::Title(title) => Some(title.content.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    target_texts.sort();
    assert_eq!(
        target_texts,
        vec!["Bản dịch đã sửa".to_owned(), "Xin chào".to_owned()]
    );
}
#[test]
fn translation_invalid_finish_never_enables_apply() {
    let (doc, mut state, ticket) = setup();
    let mut result = output(&state);
    result.cues[0].key = CueKey::from("unexpected");
    assert!(state.finish(1, doc.tables(), &ticket, Ok(result)));
    assert_eq!(state.phase(), Phase::Failed);
    assert!(
        state
            .apply_command(1, doc.tables(), CaptionLook::default())
            .is_err()
    );
}
#[test]
fn translation_sources_exclude_unselected_decorative_titles() {
    let (doc, id) = fixture();
    let lane = doc.items.get(id).unwrap().lane;
    let mut d = doc.begin("not captions", Origin(0));
    d.lanes.update(lane, |row| row.captions = None).unwrap();
    let plain = d.commit().unwrap().into_document();
    assert!(sources(plain.tables(), &[]).is_empty());
    let chosen = sources(plain.tables(), &[id]);
    assert_eq!(chosen.len(), 1);
    assert_eq!(
        SourceSnapshot::capture(plain.tables(), &chosen[0])
            .unwrap()
            .expected[0]
            .item,
        id
    );
}
#[test]
fn translation_new_source_member_invalidates_snapshot() {
    let (doc, id) = fixture();
    let choice = sources(doc.tables(), &[]).remove(0);
    let snapshot = SourceSnapshot::capture(doc.tables(), &choice).unwrap();
    let mut d = doc.begin("add", Origin(0));
    let other = d.mint().unwrap();
    let lane = doc.items.get(id).unwrap().lane;
    d.items
        .insert(
            other,
            Item::new(
                lane,
                Tick::new(4_000_000_000),
                TickLen::new(705_600_000).unwrap(),
                Content::Title(Title {
                    content: "new".into(),
                    ..Title::default()
                }),
            ),
        )
        .unwrap();
    let changed = d.commit().unwrap().into_document();
    assert!(!snapshot.matches(changed.tables()));
}

#[test]
fn translation_selected_source_identity_changes_with_the_selected_items() {
    let (doc, id) = fixture();
    let lane = doc.items.get(id).unwrap().lane;
    let mut d = doc.begin("another", Origin(0));
    let other = d.mint().unwrap();
    d.items
        .insert(
            other,
            Item::new(
                lane,
                Tick::new(4_000_000_000),
                TickLen::new(705_600_000).unwrap(),
                Content::Title(Title {
                    content: "Other".into(),
                    ..Title::default()
                }),
            ),
        )
        .unwrap();
    let doc = d.commit().unwrap().into_document();
    assert_ne!(
        sources(doc.tables(), &[id])[0].key,
        sources(doc.tables(), &[other])[0].key
    );
}

#[test]
fn translation_elapsed_time_stops_when_preview_is_ready() {
    let (doc, mut state, ticket) = setup();
    let result = output(&state);
    state.finish(1, doc.tables(), &ticket, Ok(result));
    let elapsed = state.elapsed_seconds();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert_eq!(state.elapsed_seconds(), elapsed);
}

fn accept_first(doc: &Document<Model>, state: &mut TranslationJob, ticket: &Ticket) {
    let cue = output(state).cues.remove(0);
    assert!(state.event(
        1,
        doc.tables(),
        ticket,
        TranslationEvent {
            job_id: ticket.job_id.clone(),
            kind: EventKind::BatchAccepted {
                cues: vec![cue],
                completed: 1,
                total: 2
            },
        }
    ));
}

#[test]
fn translation_partial_apply_after_failure_preserves_sources_clocks_and_undo() {
    use cutsub_doc::history::{Budget, Entry, History};
    let (doc, mut state, ticket) = setup_two_cues();
    let sources = state.snapshot().unwrap().expected.clone();
    accept_first(&doc, &mut state, &ticket);
    assert!(
        state
            .apply_command(1, doc.tables(), CaptionLook::default())
            .is_err(),
        "running jobs cannot apply"
    );
    assert!(state.finish(
        1,
        doc.tables(),
        &ticket,
        Err(cutsub_translation::TranslationError::new(
            cutsub_translation::TranslationErrorKind::Timeout,
            "Second batch did not complete",
        ))
    ));
    assert_eq!(state.phase(), Phase::Failed);
    assert_eq!(
        state
            .preview()
            .expect("accepted batch must remain an applicable preview")
            .cues
            .len(),
        1
    );
    assert!(state.edit_preview(&CueKey(sources[0].key.clone()), "Đã sửa"));
    assert!(!state.edit_preview(&CueKey(sources[1].key.clone()), "Không được thêm"));
    let command = state
        .apply_command(1, doc.tables(), CaptionLook::default())
        .unwrap();
    let outcome = commands::run(&doc, &command, Origin(0)).unwrap();
    let applied = outcome.commit.as_ref().unwrap().document();
    let targets = applied
        .items
        .iter()
        .filter(|(id, _)| !sources.iter().any(|c| c.item == *id))
        .map(|(_, item)| item)
        .collect::<Vec<_>>();
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].start, Tick::new(705_600_001));
    assert_eq!(targets[0].len, TickLen::new(1_411_200_001).unwrap());
    assert!(matches!(&targets[0].content,Content::Title(t) if t.content=="Đã sửa"));
    for source in &sources {
        assert_eq!(
            ExpectedCue::capture(source.item, applied.tables()).unwrap(),
            *source
        );
    }
    let mut history: History<Model, commands::Command, Vec<ItemId>> =
        History::new(doc.clone(), Budget::default());
    history
        .record(
            outcome.commit.unwrap(),
            Entry::new(
                vec![command],
                vec![sources[0].item],
                outcome.applied.selection.unwrap(),
            ),
        )
        .unwrap();
    assert_eq!(history.undo().unwrap().document.tables(), doc.tables());
    state.applied();
    assert_eq!(state.phase(), Phase::Applied);
    assert!(
        state
            .apply_command(1, doc.tables(), CaptionLook::default())
            .is_err()
    );
}

#[test]
fn translation_invalid_terminal_output_retains_only_previously_accepted_batches() {
    for kind in ["missing", "duplicate", "unknown", "no-provider", "draft"] {
        let (doc, mut state, ticket) = setup_two_cues();
        accept_first(&doc, &mut state, &ticket);
        let mut bad = output(&state);
        match kind {
            "missing" => {
                bad.cues.pop();
            }
            "duplicate" => bad.cues[1] = bad.cues[0].clone(),
            "unknown" => bad.cues[1].key = CueKey::from("unknown"),
            "no-provider" => bad.cues[1].provider = None,
            "draft" => bad.cues[1].retained_draft = true,
            _ => unreachable!(),
        }
        bad.cues[0].text = "Unvalidated replacement".into();
        assert!(state.finish(1, doc.tables(), &ticket, Ok(bad)));
        assert_eq!(state.phase(), Phase::Failed);
        let preview = state
            .preview()
            .expect("earlier accepted batch was discarded");
        assert_eq!(preview.cues.len(), 1, "{kind}");
        assert_eq!(preview.cues[0].text, "Xin chào", "{kind}");
        let command = state
            .apply_command(1, doc.tables(), CaptionLook::default())
            .unwrap();
        assert!(commands::made(&doc, &command).is_ok(), "{kind}");
    }
}

#[test]
fn translation_partial_apply_rejects_changes_even_to_an_untranslated_source() {
    let (doc, mut state, ticket) = setup_two_cues();
    accept_first(&doc, &mut state, &ticket);
    state.finish(
        1,
        doc.tables(),
        &ticket,
        Err(cutsub_translation::TranslationError::new(
            cutsub_translation::TranslationErrorKind::InvalidOutput,
            "Missing later result",
        )),
    );
    assert!(
        state
            .apply_command(1, doc.tables(), CaptionLook::default())
            .is_ok()
    );
    let second = state.snapshot().unwrap().expected[1].item;
    let mut d = doc.begin("change untranslated source", Origin(0));
    d.items
        .update(second, |item| {
            if let Content::Title(t) = &mut item.content {
                t.content = "changed".into();
            }
        })
        .unwrap();
    let changed = d.commit().unwrap().into_document();
    assert!(
        state
            .apply_command(1, changed.tables(), CaptionLook::default())
            .is_err()
    );
    assert_eq!(state.phase(), Phase::Stale);
}

#[test]
fn translation_partial_preview_rejects_unverified_batch_events() {
    for kind in ["no-provider", "draft", "blank"] {
        let (doc, mut state, ticket) = setup_two_cues();
        let mut cue = output(&state).cues.remove(0);
        match kind {
            "no-provider" => cue.provider = None,
            "draft" => cue.retained_draft = true,
            "blank" => cue.text = " ".into(),
            _ => unreachable!(),
        }
        assert!(
            !state.event(
                1,
                doc.tables(),
                &ticket,
                TranslationEvent {
                    job_id: ticket.job_id.clone(),
                    kind: EventKind::BatchAccepted {
                        cues: vec![cue],
                        completed: 1,
                        total: 2
                    }
                }
            ),
            "{kind}"
        );
        state.finish(
            1,
            doc.tables(),
            &ticket,
            Err(cutsub_translation::TranslationError::new(
                cutsub_translation::TranslationErrorKind::InvalidOutput,
                "Invalid batch",
            )),
        );
        assert!(state.preview().is_none());
        assert!(
            state
                .apply_command(1, doc.tables(), CaptionLook::default())
                .is_err()
        );
    }
}

#[test]
fn translation_cancel_keeps_accepted_words_editable_and_applicable() {
    let (doc, mut state, ticket) = setup_two_cues();
    accept_first(&doc, &mut state, &ticket);
    state.cancel();
    assert_eq!(state.phase(), Phase::Cancelled);
    assert!(
        state.can_apply(),
        "stopping work must preserve a validated partial preview"
    );
    let key = state.request().unwrap().cues[0].key.clone();
    assert!(state.edit_preview(&key, "Đã sửa sau khi dừng"));
    let command = state
        .apply_command(1, doc.tables(), CaptionLook::default())
        .unwrap();
    assert!(commands::made(&doc, &command).is_ok());
    assert!(!state.finish(1, doc.tables(), &ticket, Ok(output(&state))));
    state.applied();
    assert_eq!(state.phase(), Phase::Applied);
    assert!(!state.can_apply());
}

#[test]
fn translation_cancel_after_apply_never_rearms_the_same_preview() {
    let (doc, mut state, ticket) = setup();
    assert!(state.finish(1, doc.tables(), &ticket, Ok(output(&state))));
    state.applied();
    state.cancel();
    assert_eq!(state.phase(), Phase::Applied);
    assert!(!state.can_apply());
}
