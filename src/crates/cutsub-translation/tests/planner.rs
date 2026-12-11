//! Provider thresholds and conservative source/draft/token budgets.
mod support;
use cutsub_translation::{
    model::*,
    planner::{estimate_tokens, plan, plan_ordered},
};
use support::request;

#[test]
fn single_pass_stops_at_the_provider_cue_limits() {
    for (provider, cap) in [
        (ProviderId::Ollama, 30),
        (ProviderId::BrowserChatGpt, 120),
        (ProviderId::OpenAi, 400),
    ] {
        let at = plan(&request(cap, provider)).unwrap();
        assert!(at.single_pass);
        assert_eq!(at.batches.len(), 1);
        let over = plan(&request(cap + 1, provider)).unwrap();
        assert!(!over.single_pass);
        assert!(
            over.batches
                .iter()
                .all(|b| !b.cues.is_empty() && b.cues.len() <= cap)
        );
        assert_eq!(
            over.batches.iter().map(|b| b.cues.len()).sum::<usize>(),
            cap + 1
        );
    }
}

#[test]
fn ordered_ollama_defaults_to_twenty_five_cues() {
    let p = plan_ordered(&request(31, ProviderId::Ollama)).unwrap();
    assert_eq!(
        p.batches.iter().map(|b| b.cues.len()).collect::<Vec<_>>(),
        [25, 6]
    );
}

#[test]
fn explicit_count_and_source_draft_character_limits_share_one_boundary() {
    let mut r = request(6, ProviderId::OpenAi);
    r.limits.max_segments = 2;
    assert_eq!(
        plan(&r)
            .unwrap()
            .batches
            .iter()
            .map(|b| b.cues.len())
            .collect::<Vec<_>>(),
        [2, 2, 2]
    );
    r.mode = TranslationMode::Rewrite;
    r.limits.max_chars = 25;
    for cue in &mut r.cues {
        cue.source = "original".into();
        cue.draft = Some("sixteen letters!".into());
    }
    let p = plan(&r).unwrap();
    assert!(p.batches.iter().all(|b| b.cues.len() == 1 && !b.oversized));
    assert!(
        p.batches
            .iter()
            .flat_map(|b| &b.cues)
            .all(|cue| cue.draft.as_deref() == Some("sixteen letters!"))
    );
}

#[test]
fn cjk_budgets_are_not_estimated_as_four_characters_per_token() {
    assert!(estimate_tokens("漢字漢字漢字漢字") > estimate_tokens("abcdefgh"));
    let mut r = request(12, ProviderId::OpenAi);
    for cue in &mut r.cues {
        cue.source = "漢字".repeat(100);
    }
    r.limits.context_tokens = 3000;
    r.limits.max_output_tokens = 500;
    r.limits.batch_response_tokens = 500;
    let p = plan(&r).unwrap();
    assert!(p.batches.len() > 1);
    for b in p.batches {
        assert!(b.oversized || b.input_tokens + b.output_limit <= 3000);
    }
}

#[test]
fn one_oversized_cue_is_reported_without_empty_or_lost_batches() {
    let mut r = request(1, ProviderId::OpenAi);
    r.limits.context_tokens = 16;
    let p = plan(&r).unwrap();
    assert_eq!(p.batches.len(), 1);
    assert!(p.batches[0].oversized);
    assert_eq!(p.batches[0].cues[0].key, CueKey::from("cue-0"));
}

#[test]
fn rendered_instructions_and_approved_context_consume_the_budget() {
    let mut r = request(1, ProviderId::OpenAi);
    r.prompt.custom_system_prompt = "漢".repeat(5000);
    r.context.approved_rules = Some("rules ".repeat(100));
    r.limits.context_tokens = 3000;
    assert!(plan(&r).unwrap().batches[0].oversized);
}

#[test]
fn a_small_output_budget_forces_batches_or_an_explicit_oversize() {
    let mut r = request(20, ProviderId::OpenAi);
    r.limits.max_output_tokens = 20;
    r.limits.batch_response_tokens = 20;
    let p = plan(&r).unwrap();
    assert!(p.batches.len() > 1);
    assert!(
        p.batches
            .iter()
            .all(|b| b.oversized || b.output_tokens <= 20)
    );
}

#[test]
fn invalid_requests_never_produce_a_plan() {
    assert!(plan(&request(0, ProviderId::OpenAi)).is_err());
    let mut r = request(2, ProviderId::OpenAi);
    r.cues[1].key = r.cues[0].key.clone();
    assert!(plan(&r).is_err());
}
