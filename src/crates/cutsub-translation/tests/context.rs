//! Context sampling, user feedback and accepted-pair continuity.
mod support;
use cutsub_translation::{
    TranslationError, TranslationErrorKind as Kind,
    context::*,
    model::*,
    parser::{ParsedCue, ParsedReply},
    provider::{Provider, ProviderBatch},
};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};
use support::request;

#[test]
fn analysis_messages_match_executed_capcap_reference() {
    let fixtures: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/capcap/payloads.json")).unwrap();
    for case in fixtures["analyses"].as_array().unwrap() {
        let mut r = input(1);
        r.translation.cues = serde_json::from_value(case["cues"].clone()).unwrap();
        r.translation.source_language = case["source"].as_str().unwrap().into();
        r.translation.target_language = case["target"].as_str().unwrap().into();
        r.previous_rules = case["previous_rules"].as_str().unwrap().into();
        r.feedback = case["feedback"].as_str().unwrap().into();
        let actual = analysis_messages(&r);
        assert_eq!(
            actual.system,
            case["system"].as_str().unwrap(),
            "{} system",
            case["name"]
        );
        assert_eq!(
            actual.user,
            case["user"].as_str().unwrap(),
            "{} user",
            case["name"]
        );
    }
}

#[test]
fn accepted_continuity_and_address_memory_match_executed_capcap_reference() {
    let fixtures: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/capcap/payloads.json")).unwrap();
    for case in fixtures["ledgers"].as_array().unwrap() {
        let mut ledger = SequentialLedger::default();
        for step in case["steps"].as_array().unwrap() {
            let pairs = step["pairs"].as_array().unwrap();
            let cues = pairs
                .iter()
                .enumerate()
                .map(|(i, p)| InputCue {
                    key: CueKey(format!("accepted-{i}")),
                    source: p[0].as_str().unwrap().into(),
                    draft: None,
                    speaker: None,
                })
                .collect::<Vec<_>>();
            let translated = pairs
                .iter()
                .enumerate()
                .map(|(i, p)| ParsedCue {
                    key: cues[i].key.clone(),
                    text: p[1].as_str().unwrap().into(),
                })
                .collect::<Vec<_>>();
            ledger.record(&cues, &translated).unwrap();
            assert_eq!(
                ledger.with_rules(case["rules"].as_str().unwrap()),
                step["guidance"].as_str().unwrap(),
                "{}",
                case["name"]
            );
            let actual_pairs = ledger
                .pairs()
                .iter()
                .map(|p| (&p.source, &p.translated))
                .collect::<Vec<_>>();
            let expected_pairs: Vec<(String, String)> =
                serde_json::from_value(step["preceding_cues"].clone()).unwrap();
            assert_eq!(
                actual_pairs,
                expected_pairs
                    .iter()
                    .map(|(s, t)| (s, t))
                    .collect::<Vec<_>>()
            );
        }
    }
}

#[derive(Default)]
struct Analyzer {
    calls: Mutex<Vec<ContextRequest>>,
    fail: bool,
}
impl Provider for Analyzer {
    fn run_batch(
        &self,
        _: &ProviderBatch<'_>,
        _: &AtomicBool,
    ) -> Result<ParsedReply, TranslationError> {
        panic!("not translation")
    }
    fn analyze(&self, r: &ContextRequest, _: &AtomicBool) -> Result<String, TranslationError> {
        self.calls.lock().unwrap().push(r.clone());
        if self.fail {
            Err(TranslationError::new(
                Kind::Network,
                "private upstream failure",
            ))
        } else {
            Ok("Character A addresses B formally.".into())
        }
    }
}
fn input(n: usize) -> ContextRequest {
    let mut r = request(n, ProviderId::OpenAi);
    r.context.auto_analyze = true;
    ContextRequest::new(r)
}

#[test]
fn analysis_uses_all_299_cues_but_only_first_200_of_301() {
    for (count, want) in [(299, 299), (300, 300), (301, 200)] {
        let provider = Analyzer::default();
        let result = analyze(&provider, input(count), &AtomicBool::new(false)).unwrap();
        assert_eq!((result.sampled_cues, result.total_cues), (want, count));
        assert!(result.analyzed);
        let calls = provider.calls.lock().unwrap();
        assert_eq!(calls[0].translation.cues.len(), want);
        assert_eq!(
            calls[0].translation.cues[want - 1].key,
            CueKey(format!("cue-{}", want - 1))
        );
    }
}

#[test]
fn skipping_analysis_never_contacts_a_provider() {
    let provider = Analyzer::default();
    let mut r = input(2);
    r.translation.context.auto_analyze = false;
    r.translation.context.approved_rules = Some(String::new());
    let result = analyze(&provider, r, &AtomicBool::new(false)).unwrap();
    assert!(!result.analyzed && result.rules.is_empty());
    assert!(provider.calls.lock().unwrap().is_empty());
}

#[test]
fn reanalysis_includes_old_rules_and_user_feedback_as_separate_data() {
    let provider = Analyzer::default();
    let mut r = input(2);
    r.previous_rules = "OLD RULES".into();
    r.feedback = "USER CORRECTION".into();
    let messages = analysis_messages(&r);
    assert!(messages.system.contains("OLD RULES") && messages.system.contains("USER CORRECTION"));
    assert_eq!(messages.user, "1. a\n2. a");
    analyze(&provider, r, &AtomicBool::new(false)).unwrap();
    let calls = provider.calls.lock().unwrap();
    assert_eq!(calls[0].previous_rules, "OLD RULES");
    assert_eq!(calls[0].feedback, "USER CORRECTION");
}

#[test]
fn cancelled_analysis_has_no_calls_and_provider_failures_are_not_hidden() {
    let provider = Analyzer {
        fail: true,
        ..Analyzer::default()
    };
    assert_eq!(
        analyze(&provider, input(2), &AtomicBool::new(true))
            .unwrap_err()
            .kind,
        Kind::Cancelled
    );
    assert!(provider.calls.lock().unwrap().is_empty());
    let error = analyze(&provider, input(2), &AtomicBool::new(false)).unwrap_err();
    assert_eq!(error.kind, Kind::Network);
    assert!(!format!("{error:?}").contains("private upstream"));
}

#[test]
fn a_late_cancelled_analysis_is_not_returned() {
    struct Late;
    impl Provider for Late {
        fn run_batch(
            &self,
            _: &ProviderBatch<'_>,
            _: &AtomicBool,
        ) -> Result<ParsedReply, TranslationError> {
            unreachable!()
        }
        fn analyze(
            &self,
            _: &ContextRequest,
            cancel: &AtomicBool,
        ) -> Result<String, TranslationError> {
            cancel.store(true, Ordering::Release);
            Ok("late rules".into())
        }
    }
    assert_eq!(
        analyze(&Late, input(2), &AtomicBool::new(false))
            .unwrap_err()
            .kind,
        Kind::Cancelled
    );
}

#[test]
fn ledger_keeps_exactly_the_last_four_complete_pairs() {
    let mut cues = request(6, ProviderId::OpenAi).cues;
    for (i, cue) in cues.iter_mut().enumerate() {
        cue.source = format!("source-{i}");
    }
    let translated = cues
        .iter()
        .enumerate()
        .map(|(i, c)| ParsedCue {
            key: c.key.clone(),
            text: format!("target-{i}"),
        })
        .collect::<Vec<_>>();
    let mut ledger = SequentialLedger::default();
    ledger.record(&cues, &translated).unwrap();
    assert_eq!(ledger.pairs().len(), 4);
    assert_eq!(ledger.pairs().front().unwrap().source, "source-2");
    assert_eq!(ledger.pairs().back().unwrap().translated, "target-5");
}

#[test]
fn ledger_reference_pairs_are_not_new_numbered_cues() {
    let cues = request(1, ProviderId::OpenAi).cues;
    let mut ledger = SequentialLedger::default();
    ledger
        .record(
            &cues,
            &[ParsedCue {
                key: cues[0].key.clone(),
                text: "old target".into(),
            }],
        )
        .unwrap();
    let mut next = request(1, ProviderId::OpenAi);
    next.cues[0].source = "NEW SOURCE".into();
    let messages = cutsub_translation::prompt::build_messages(
        &next.cues,
        next.mode,
        "en",
        "vi",
        &next.prompt,
        &ledger.with_rules("RULES"),
    )
    .unwrap();
    assert_eq!(messages.user, "1. NEW SOURCE");
    assert!(messages.system.contains("old target") && messages.system.contains("reference ONLY"));
}

#[test]
fn invalid_ledger_input_cannot_replace_previous_accepted_pairs() {
    let cues = request(2, ProviderId::OpenAi).cues;
    let mut ledger = SequentialLedger::default();
    assert!(
        ledger
            .record(
                &cues,
                &[ParsedCue {
                    key: cues[0].key.clone(),
                    text: "partial".into()
                }]
            )
            .is_err()
    );
    assert!(ledger.pairs().is_empty());
}
