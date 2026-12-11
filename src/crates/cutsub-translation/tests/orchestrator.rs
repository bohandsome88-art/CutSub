//! Accepted-key progress, bounded recovery, review and cancellation state machine.
mod support;
use cutsub_translation::{
    TranslationError, TranslationErrorKind as Kind,
    context::ContextRequest,
    model::*,
    orchestrator::*,
    parser::{ParsedCue, ParsedReply},
    provider::{Provider, ProviderBatch},
};
use std::{
    sync::{
        Arc, Barrier, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use support::request;
type Reply = Result<ParsedReply, TranslationError>;
type Handler = dyn Fn(&ProviderBatch<'_>, &AtomicBool) -> Reply + Send + Sync;
#[derive(Clone, Debug)]
struct Call {
    provider: ProviderId,
    keys: Vec<CueKey>,
    context: String,
}
struct Mock {
    calls: Mutex<Vec<Call>>,
    handler: Box<Handler>,
    analyses: AtomicUsize,
    analysis_fails: bool,
}
impl Mock {
    fn new(
        handler: impl Fn(&ProviderBatch<'_>, &AtomicBool) -> Reply + Send + Sync + 'static,
    ) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            handler: Box::new(handler),
            analyses: AtomicUsize::new(0),
            analysis_fails: false,
        }
    }
}
impl Provider for Mock {
    fn run_batch(&self, b: &ProviderBatch<'_>, cancel: &AtomicBool) -> Reply {
        self.calls.lock().unwrap().push(Call {
            provider: b.request.profile.provider,
            keys: b.cues.iter().map(|c| c.key.clone()).collect(),
            context: b.request.context.approved_rules.clone().unwrap_or_default(),
        });
        (self.handler)(b, cancel)
    }
    fn analyze(&self, _: &ContextRequest, _: &AtomicBool) -> Result<String, TranslationError> {
        self.analyses.fetch_add(1, Ordering::AcqRel);
        if self.analysis_fails {
            Err(fail(Kind::Network))
        } else {
            Ok("REVIEW THESE RULES".into())
        }
    }
}
fn fail(kind: Kind) -> TranslationError {
    TranslationError::new(kind, "private provider body fake-key")
}
fn success(b: &ProviderBatch<'_>) -> Reply {
    Ok(ParsedReply {
        cues: b
            .cues
            .iter()
            .map(|c| ParsedCue {
                key: c.key.clone(),
                text: format!("{:?}-{}", b.request.profile.provider, c.key.0),
            })
            .collect(),
        warnings: Vec::new(),
    })
}
fn service(p: &dyn Provider) -> TranslationService<'_> {
    TranslationService::new(p).with_policy(RunPolicy {
        max_attempts: 1,
        retry_delay: Duration::ZERO,
        split_invalid: false,
    })
}
fn run(
    s: &TranslationService<'_>,
    r: TranslationRequest,
) -> (
    Result<TranslationOutput, TranslationError>,
    Vec<TranslationEvent>,
) {
    let events = Mutex::new(Vec::new());
    let result = s.run(r, &AtomicBool::new(false), &|e| {
        events.lock().unwrap().push(e)
    });
    (result, events.into_inner().unwrap())
}

#[test]
fn partial_ai_failure_only_translates_missing_keys() {
    let p = Mock::new(|b, _| match b.request.profile.provider {
        ProviderId::OpenAi if b.cues[0].key.0 != "cue-0" => Err(fail(Kind::Network)),
        ProviderId::GoogleWeb if b.cues[0].key.0 != "cue-2" => Err(fail(Kind::Network)),
        _ => success(b),
    });
    let mut r = request(6, ProviderId::OpenAi);
    r.limits.max_segments = 2;
    r.fallback_policy = FallbackPolicy::Allowed(vec![ProviderId::GoogleWeb, ProviderId::BingWeb]);
    let (out, events) = run(&service(&p), r);
    let out = out.unwrap();
    assert_eq!(
        out.cues.iter().map(|c| c.provider).collect::<Vec<_>>(),
        [
            Some(ProviderId::OpenAi),
            Some(ProviderId::OpenAi),
            Some(ProviderId::GoogleWeb),
            Some(ProviderId::GoogleWeb),
            Some(ProviderId::BingWeb),
            Some(ProviderId::BingWeb)
        ]
    );
    let calls = p.calls.lock().unwrap();
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.provider == ProviderId::GoogleWeb)
            .flat_map(|c| c.keys.clone())
            .collect::<Vec<_>>(),
        [
            CueKey::from("cue-2"),
            CueKey::from("cue-3"),
            CueKey::from("cue-4"),
            CueKey::from("cue-5")
        ]
    );
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.provider == ProviderId::BingWeb)
            .flat_map(|c| c.keys.clone())
            .collect::<Vec<_>>(),
        [CueKey::from("cue-4"), CueKey::from("cue-5")]
    );
    assert!(out.cues[4].fallback);
    assert!(events.iter().all(|e| e.job_id == "job-test"));
}

#[test]
fn cancel_never_falls_back() {
    let p = Mock::new(|_, _| Err(fail(Kind::Cancelled)));
    let mut r = request(2, ProviderId::OpenAi);
    r.fallback_policy = FallbackPolicy::Allowed(vec![ProviderId::GoogleWeb]);
    let (out, events) = run(&service(&p), r);
    assert_eq!(out.unwrap_err().kind, Kind::Cancelled);
    assert_eq!(p.calls.lock().unwrap().len(), 1);
    assert!(
        events
            .iter()
            .any(|e| matches!(e.kind, EventKind::Cancelled))
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e.kind, EventKind::Completed { .. }))
    );
}

#[test]
fn late_cancelled_results_are_not_published() {
    let p = Mock::new(|b, cancel| {
        cancel.store(true, Ordering::Release);
        success(b)
    });
    let (out, events) = run(&service(&p), request(2, ProviderId::OpenAi));
    assert_eq!(out.unwrap_err().kind, Kind::Cancelled);
    assert!(!events.iter().any(|e| matches!(
        e.kind,
        EventKind::BatchAccepted { .. } | EventKind::Completed { .. }
    )));
}

#[test]
fn parallel_out_of_order_progress_counts_unique_keys() {
    let gate = Arc::new(Barrier::new(3));
    let p = Mock::new(move |b, _| {
        gate.wait();
        let ms = match b.cues[0].key.0.as_str() {
            "cue-0" => 50,
            "cue-2" => 25,
            _ => 0,
        };
        std::thread::sleep(Duration::from_millis(ms));
        success(b)
    });
    let mut r = request(6, ProviderId::OpenAi);
    r.limits.max_segments = 2;
    r.limits.workers = 3;
    let (out, events) = run(&service(&p), r);
    let out = out.unwrap();
    assert_eq!(
        out.cues
            .iter()
            .map(|c| c.key.0.as_str())
            .collect::<Vec<_>>(),
        ["cue-0", "cue-1", "cue-2", "cue-3", "cue-4", "cue-5"]
    );
    let updates = events
        .iter()
        .filter_map(|e| {
            if let EventKind::BatchAccepted {
                completed, cues, ..
            } = &e.kind
            {
                Some((*completed, cues[0].key.clone()))
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(updates.iter().map(|u| u.0).collect::<Vec<_>>(), [2, 4, 6]);
    assert_eq!(updates[0].1, CueKey::from("cue-4"));
    assert!(
        p.calls
            .lock()
            .unwrap()
            .iter()
            .all(|c| !c.context.contains("Accepted pairs"))
    );
}

#[test]
fn repeated_batch_is_not_double_counted() {
    let p = Mock::new(|b, _| {
        if b.request.profile.provider == ProviderId::OpenAi {
            Err(fail(Kind::Network))
        } else {
            success(b)
        }
    });
    let mut r = request(2, ProviderId::OpenAi);
    r.fallback_policy = FallbackPolicy::Allowed(vec![ProviderId::GoogleWeb, ProviderId::GoogleWeb]);
    let (out, events) = run(&service(&p), r);
    assert_eq!(out.unwrap().cues.len(), 2);
    assert_eq!(
        p.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.provider == ProviderId::GoogleWeb)
            .count(),
        1
    );
    let progress = events
        .iter()
        .filter_map(|e| {
            if let EventKind::BatchAccepted { completed, .. } = e.kind {
                Some(completed)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(progress, [2]);
}

#[test]
fn rewrite_failure_keeps_original_draft() {
    let p = Mock::new(|_, _| Err(fail(Kind::Network)));
    let mut r = request(2, ProviderId::OpenAi);
    r.mode = TranslationMode::Rewrite;
    for (i, cue) in r.cues.iter_mut().enumerate() {
        cue.draft = Some(format!("draft-{i}"));
    }
    r.fallback_policy = FallbackPolicy::Allowed(vec![ProviderId::GoogleWeb]);
    let (out, _) = run(&service(&p), r);
    let out = out.unwrap();
    assert_eq!(
        out.cues.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
        ["draft-0", "draft-1"]
    );
    assert!(
        out.cues
            .iter()
            .all(|c| c.retained_draft && !c.rewritten && c.provider.is_none())
    );
    assert!(
        p.calls
            .lock()
            .unwrap()
            .iter()
            .all(|c| c.provider != ProviderId::GoogleWeb)
    );
}

#[test]
fn cancellation_during_rewrite_recovery_prevents_completion() {
    let p = Mock::new(|_, _| Err(fail(Kind::Network)));
    let mut r = request(2, ProviderId::OpenAi);
    r.mode = TranslationMode::Rewrite;
    for cue in &mut r.cues {
        cue.draft = Some("original".into());
    }
    let cancel = AtomicBool::new(false);
    let events = Mutex::new(Vec::new());
    let result = service(&p).run(r, &cancel, &|e| {
        if matches!(&e.kind,EventKind::Warning(s) if s.contains("original drafts")) {
            cancel.store(true, Ordering::Release);
        }
        events.lock().unwrap().push(e);
    });
    assert_eq!(result.unwrap_err().kind, Kind::Cancelled);
    let events = events.into_inner().unwrap();
    assert!(
        !events
            .iter()
            .any(|e| matches!(e.kind, EventKind::Completed { .. }))
    );
    assert!(matches!(events.last().unwrap().kind, EventKind::Cancelled));
}

#[test]
fn cancellation_in_first_split_never_starts_second_split() {
    let p = Mock::new(|b, _| {
        if b.cues.len() == 2 {
            Err(fail(Kind::InvalidOutput))
        } else if b.cues[0].key.0 == "cue-0" {
            Err(fail(Kind::Cancelled))
        } else {
            success(b)
        }
    });
    let s = TranslationService::new(&p).with_policy(RunPolicy {
        max_attempts: 1,
        retry_delay: Duration::ZERO,
        split_invalid: true,
    });
    let (out, events) = run(&s, request(2, ProviderId::OpenAi));
    assert_eq!(out.unwrap_err().kind, Kind::Cancelled);
    assert_eq!(p.calls.lock().unwrap().len(), 2);
    assert!(!events.iter().any(|e| matches!(
        e.kind,
        EventKind::BatchAccepted { .. } | EventKind::Completed { .. }
    )));
}

#[test]
fn parallel_peer_failure_retains_success_before_falling_back_only_missing() {
    let gate = Arc::new(Barrier::new(2));
    let p = Mock::new(move |b, _| {
        if b.request.profile.provider == ProviderId::OpenAi {
            gate.wait();
            if b.cues[0].key.0 == "cue-0" {
                return Err(fail(Kind::Authentication));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        success(b)
    });
    let mut r = request(4, ProviderId::OpenAi);
    r.limits.max_segments = 2;
    r.limits.workers = 2;
    r.fallback_policy = FallbackPolicy::Allowed(vec![ProviderId::GoogleWeb]);
    let (out, events) = run(&service(&p), r);
    let out = out.unwrap();
    assert_eq!(
        out.cues.iter().map(|c| c.provider).collect::<Vec<_>>(),
        [
            Some(ProviderId::GoogleWeb),
            Some(ProviderId::GoogleWeb),
            Some(ProviderId::OpenAi),
            Some(ProviderId::OpenAi)
        ]
    );
    let calls = p.calls.lock().unwrap();
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.provider == ProviderId::GoogleWeb)
            .flat_map(|c| c.keys.clone())
            .collect::<Vec<_>>(),
        [CueKey::from("cue-0"), CueKey::from("cue-1")]
    );
    let progress = events
        .iter()
        .filter_map(|e| {
            if let EventKind::BatchAccepted { completed, .. } = e.kind {
                Some(completed)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(progress, [2, 4]);
}

#[test]
fn optional_analysis_failure_warns_and_continues_without_learned_rules() {
    let mut p = Mock::new(|b, _| success(b));
    p.analysis_fails = true;
    let mut r = request(2, ProviderId::OpenAi);
    r.context.auto_analyze = true;
    let (out, _) = run(&service(&p), r);
    let out = out.unwrap();
    assert!(
        out.warnings
            .iter()
            .any(|s| s.contains("Context analysis failed"))
    );
    assert!(!out.warnings.iter().any(|s| s.contains("fake-key")));
    assert_eq!(p.analyses.load(Ordering::Acquire), 1);
    assert!(p.calls.lock().unwrap()[0].context.is_empty());
}

#[test]
fn missing_explicit_cloud_fallback_profile_refuses_before_any_call() {
    let p = Mock::new(|b, _| success(b));
    let mut r = request(2, ProviderId::OpenAi);
    r.fallback_policy = FallbackPolicy::Allowed(vec![ProviderId::GoogleAiStudio]);
    let (out, _) = run(&service(&p), r);
    assert_eq!(out.unwrap_err().kind, Kind::Configuration);
    assert!(p.calls.lock().unwrap().is_empty());
}

#[test]
fn duplicate_and_unexpected_structured_keys_never_publish() {
    for duplicate in [false, true] {
        let p = Mock::new(move |b, _| {
            let mut reply = success(b)?;
            reply.cues[1].key = if duplicate {
                reply.cues[0].key.clone()
            } else {
                CueKey::from("unknown")
            };
            Ok(reply)
        });
        let (out, events) = run(&service(&p), request(2, ProviderId::OpenAi));
        assert_eq!(out.unwrap_err().kind, Kind::InvalidOutput);
        assert!(!events.iter().any(|e| matches!(
            e.kind,
            EventKind::BatchAccepted { .. } | EventKind::Completed { .. }
        )));
    }
}

#[test]
fn retry_delay_is_cancellable_before_another_provider_attempt() {
    let p = Mock::new(|_, _| Err(fail(Kind::Network)));
    let s = TranslationService::new(&p).with_policy(RunPolicy {
        max_attempts: 3,
        retry_delay: Duration::from_secs(10),
        split_invalid: false,
    });
    let cancel = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| s.run(request(1, ProviderId::OpenAi), &cancel, &|_| {}));
        while p.calls.lock().unwrap().is_empty() {
            std::thread::yield_now();
        }
        cancel.store(true, Ordering::Release);
        assert_eq!(worker.join().unwrap().unwrap_err().kind, Kind::Cancelled);
    });
    assert_eq!(p.calls.lock().unwrap().len(), 1);
}

#[test]
fn split_children_share_the_original_deadline_and_drop_late_success() {
    let p = Mock::new(|b, _| {
        std::thread::sleep(Duration::from_millis(600));
        if b.cues.len() > 1 {
            Err(fail(Kind::InvalidOutput))
        } else {
            success(b)
        }
    });
    let s = TranslationService::new(&p).with_policy(RunPolicy {
        max_attempts: 1,
        retry_delay: Duration::ZERO,
        split_invalid: true,
    });
    let mut r = request(2, ProviderId::OpenAi);
    r.limits.timeout_seconds = 1;
    let (out, events) = run(&s, r);
    assert_eq!(out.unwrap_err().kind, Kind::Timeout);
    assert_eq!(p.calls.lock().unwrap().len(), 2);
    assert!(!events.iter().any(|e| matches!(
        e.kind,
        EventKind::BatchAccepted { .. } | EventKind::Completed { .. }
    )));
}

#[test]
fn oversized_primary_is_refused_before_automatic_context_analysis() {
    let p = Mock::new(|b, _| success(b));
    let mut r = request(1, ProviderId::OpenAi);
    r.context.auto_analyze = true;
    r.limits.context_tokens = 16;
    let (out, _) = run(&service(&p), r);
    assert_eq!(out.unwrap_err().kind, Kind::Configuration);
    assert_eq!(p.analyses.load(Ordering::Acquire), 0);
    assert!(p.calls.lock().unwrap().is_empty());
}

#[test]
fn parallel_failure_stops_queued_work_but_retains_in_flight_success() {
    let gate = Arc::new(Barrier::new(2));
    let released = Arc::new(AtomicBool::new(false));
    let release = released.clone();
    let p = Mock::new(move |b, _| {
        if b.request.profile.provider == ProviderId::OpenAi {
            match b.cues[0].key.0.as_str() {
                "cue-0" => {
                    gate.wait();
                    return Err(fail(Kind::Authentication));
                }
                "cue-1" => {
                    gate.wait();
                    while !released.load(Ordering::Acquire) {
                        std::thread::yield_now();
                    }
                }
                _ => {}
            }
        }
        success(b)
    });
    let mut r = request(6, ProviderId::OpenAi);
    r.limits.max_segments = 1;
    r.limits.workers = 2;
    r.fallback_policy = FallbackPolicy::Allowed(vec![ProviderId::GoogleWeb]);
    let output = service(&p)
        .run(r, &AtomicBool::new(false), &|e| {
            if matches!(&e.kind,EventKind::Warning(s) if s.contains("A batch failed")) {
                release.store(true, Ordering::Release);
            }
        })
        .unwrap();
    assert_eq!(output.cues[1].provider, Some(ProviderId::OpenAi));
    assert_eq!(
        output
            .cues
            .iter()
            .filter(|c| c.provider == Some(ProviderId::GoogleWeb))
            .count(),
        5
    );
    let calls = p.calls.lock().unwrap();
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.provider == ProviderId::OpenAi)
            .count(),
        2
    );
}

#[test]
fn recovery_warning_explains_the_failure_class_without_private_error_text() {
    for kind in [Kind::Quota, Kind::Authentication, Kind::InvalidOutput] {
        let p = Mock::new(move |b, _| {
            if b.request.profile.provider == ProviderId::OpenAi {
                Err(fail(kind))
            } else {
                success(b)
            }
        });
        let mut r = request(1, ProviderId::OpenAi);
        r.fallback_policy = FallbackPolicy::Allowed(vec![ProviderId::GoogleWeb]);
        let (out, _) = run(&service(&p), r);
        let out = out.unwrap();
        assert!(
            out.warnings
                .iter()
                .any(|s| s.contains(&format!("{kind:?}")))
        );
        assert!(
            !out.warnings
                .iter()
                .any(|s| s.contains("fake-key") || s.contains("private provider"))
        );
        assert_eq!(out.cues[0].provider, Some(ProviderId::GoogleWeb));
    }
}

#[test]
fn invalid_batch_is_never_cached_or_published() {
    let p = Mock::new(|b, _| {
        Ok(ParsedReply {
            cues: vec![ParsedCue {
                key: b.cues[0].key.clone(),
                text: "partial".into(),
            }],
            warnings: Vec::new(),
        })
    });
    let s = service(&p);
    for _ in 0..2 {
        let (out, events) = run(&s, request(2, ProviderId::OpenAi));
        assert_eq!(out.unwrap_err().kind, Kind::InvalidOutput);
        assert!(!events.iter().any(|e| matches!(
            e.kind,
            EventKind::BatchAccepted { .. } | EventKind::Completed { .. }
        )));
    }
    assert_eq!(p.calls.lock().unwrap().len(), 2);
}

#[test]
fn transient_retries_are_bounded_and_record_actual_attempts() {
    let counter = AtomicUsize::new(0);
    let p = Mock::new(move |b, _| {
        if counter.fetch_add(1, Ordering::AcqRel) < 2 {
            Err(fail(Kind::Quota))
        } else {
            success(b)
        }
    });
    let s = TranslationService::new(&p).with_policy(RunPolicy {
        max_attempts: 3,
        retry_delay: Duration::ZERO,
        split_invalid: false,
    });
    let (out, _) = run(&s, request(2, ProviderId::OpenAi));
    assert!(out.unwrap().cues.iter().all(|c| c.attempts == 3));
    assert_eq!(p.calls.lock().unwrap().len(), 3);
}

#[test]
fn authentication_is_not_retried_and_errors_are_redacted() {
    let p = Mock::new(|_, _| Err(fail(Kind::Authentication)));
    let s = TranslationService::new(&p).with_policy(RunPolicy {
        max_attempts: 3,
        retry_delay: Duration::ZERO,
        split_invalid: false,
    });
    let (out, events) = run(&s, request(2, ProviderId::OpenAi));
    let error = out.unwrap_err();
    assert_eq!(error.kind, Kind::Authentication);
    assert_eq!(p.calls.lock().unwrap().len(), 1);
    assert!(!format!("{error:?}{events:?}").contains("fake-key"));
}

#[test]
fn an_oversized_cue_is_refused_before_any_provider_call() {
    let p = Mock::new(|b, _| success(b));
    let mut r = request(1, ProviderId::OpenAi);
    r.limits.context_tokens = 16;
    assert_eq!(
        run(&service(&p), r).0.unwrap_err().kind,
        Kind::Configuration
    );
    assert!(p.calls.lock().unwrap().is_empty());
}

#[test]
fn context_review_requires_explicit_approval_before_translation() {
    let p = Mock::new(|b, _| success(b));
    let mut r = request(2, ProviderId::OpenAi);
    r.context.auto_analyze = true;
    r.context.review_before_translation = true;
    let (out, events) = run(&service(&p), r.clone());
    assert_eq!(out.unwrap_err().kind, Kind::Configuration);
    assert!(
        events
            .iter()
            .any(|e| matches!(e.kind, EventKind::ReviewRequired(_)))
    );
    assert!(p.calls.lock().unwrap().is_empty());
    r.context.approved_rules = Some(String::new());
    assert!(run(&service(&p), r).0.is_ok());
    assert_eq!(p.analyses.load(Ordering::Acquire), 1);
}

#[test]
fn required_context_failure_is_not_silently_bypassed() {
    let mut p = Mock::new(|b, _| success(b));
    p.analysis_fails = true;
    let mut r = request(2, ProviderId::OpenAi);
    r.context.auto_analyze = true;
    r.context.review_before_translation = true;
    assert_eq!(run(&service(&p), r).0.unwrap_err().kind, Kind::Network);
    assert!(p.calls.lock().unwrap().is_empty());
}

#[test]
fn local_only_rejects_a_cloud_fallback_before_network() {
    let p = Mock::new(|b, _| success(b));
    let mut r = request(2, ProviderId::Ollama);
    r.online_allowed = false;
    r.fallback_policy = FallbackPolicy::Allowed(vec![ProviderId::GoogleWeb]);
    assert_eq!(
        run(&service(&p), r).0.unwrap_err().kind,
        Kind::Configuration
    );
    assert!(p.calls.lock().unwrap().is_empty());
}

#[test]
fn earlier_accepted_batches_survive_a_terminal_failure_in_events() {
    let p = Mock::new(|b, _| {
        if b.cues[0].key.0 == "cue-0" {
            success(b)
        } else {
            Err(fail(Kind::Network))
        }
    });
    let mut r = request(4, ProviderId::OpenAi);
    r.limits.max_segments = 2;
    let (out, events) = run(&service(&p), r);
    assert!(out.is_err());
    let accepted = events
        .iter()
        .filter_map(|e| {
            if let EventKind::BatchAccepted { cues, .. } = &e.kind {
                Some(cues.len())
            } else {
                None
            }
        })
        .sum::<usize>();
    assert_eq!(accepted, 2);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e.kind, EventKind::Completed { .. }))
    );
}

#[test]
fn sequential_batches_carry_the_last_batch_tail_like_capcap() {
    let p = Mock::new(|b, _| success(b));
    let mut r = request(8, ProviderId::OpenAi);
    r.limits.max_segments = 2;
    for (i, cue) in r.cues.iter_mut().enumerate() {
        cue.source = format!("source-{i}");
    }
    assert_eq!(run(&service(&p), r).0.unwrap().cues.len(), 8);
    let calls = p.calls.lock().unwrap();
    let last = calls.last().unwrap();
    assert!(last.context.contains("source-4") && last.context.contains("source-5"));
    assert!(
        !last.context.contains("source-2"),
        "CapCap replaces the preceding tail after each accepted batch"
    );
    assert!(!last.context.contains("source-0"));
    assert_eq!(last.keys, [CueKey::from("cue-6"), CueKey::from("cue-7")]);
}

#[test]
fn invalid_full_batch_splits_once_and_never_publishes_the_invalid_parent() {
    let p = Mock::new(|b, _| {
        if b.cues.len() > 1 {
            Err(fail(Kind::InvalidOutput))
        } else {
            success(b)
        }
    });
    let s = TranslationService::new(&p).with_policy(RunPolicy {
        max_attempts: 3,
        retry_delay: Duration::ZERO,
        split_invalid: true,
    });
    let (out, events) = run(&s, request(2, ProviderId::OpenAi));
    assert_eq!(out.unwrap().cues.len(), 2);
    assert_eq!(p.calls.lock().unwrap().len(), 3);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e.kind, EventKind::BatchAccepted { .. }))
            .count(),
        2
    );
}

#[test]
fn browser_split_retains_verified_children_when_a_later_child_fails() {
    let p = Mock::new(|b, _| {
        if b.cues.len() == 4 {
            Err(fail(Kind::InvalidOutput))
        } else if b.cues[0].key == CueKey::from("cue-0") {
            success(b)
        } else {
            Err(fail(Kind::Unavailable))
        }
    });
    let service = TranslationService::new(&p).with_policy(RunPolicy {
        max_attempts: 1,
        retry_delay: Duration::ZERO,
        split_invalid: true,
    });
    let (result, events) = run(&service, request(4, ProviderId::BrowserChatGpt));
    assert!(result.is_err());
    let accepted = events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::BatchAccepted { cues, .. } => Some(cues),
            _ => None,
        })
        .flatten()
        .collect::<Vec<_>>();
    assert_eq!(
        accepted
            .iter()
            .map(|cue| cue.key.0.as_str())
            .collect::<Vec<_>>(),
        ["cue-0", "cue-1"]
    );
    assert_eq!(
        accepted
            .iter()
            .map(|cue| cue.text.as_str())
            .collect::<Vec<_>>(),
        ["BrowserChatGpt-cue-0", "BrowserChatGpt-cue-1"]
    );
}

#[test]
fn split_child_is_published_before_its_sibling_and_survives_cancel_without_fallback() {
    for workers in [1, 3] {
        let published = Arc::new(AtomicBool::new(false));
        let observed = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&published);
        let second = Arc::clone(&observed);
        let provider = Mock::new(move |batch, cancel| {
            if batch.cues.len() == 4 {
                return Err(fail(Kind::InvalidOutput));
            }
            if batch.cues[0].key == CueKey::from("cue-0") {
                return success(batch);
            }
            second.store(seen.load(Ordering::Acquire), Ordering::Release);
            cancel.store(true, Ordering::Release);
            Err(fail(Kind::Cancelled))
        });
        let mut request = request(4, ProviderId::BrowserChatGpt);
        request.limits.workers = workers;
        request.fallback_policy =
            FallbackPolicy::Allowed(vec![ProviderId::GoogleWeb, ProviderId::BingWeb]);
        let service = TranslationService::new(&provider).with_policy(RunPolicy {
            max_attempts: 1,
            retry_delay: Duration::ZERO,
            split_invalid: true,
        });
        let accepted = Mutex::new(Vec::new());
        let result = service.run(request, &AtomicBool::new(false), &|event| {
            if let EventKind::BatchAccepted { cues, .. } = event.kind {
                accepted.lock().unwrap().extend(cues);
                published.store(true, Ordering::Release);
            }
        });
        assert_eq!(result.unwrap_err().kind, Kind::Cancelled);
        assert!(
            observed.load(Ordering::Acquire),
            "validated child was buffered while its sibling started"
        );
        assert_eq!(
            accepted
                .lock()
                .unwrap()
                .iter()
                .map(|cue| cue.key.0.clone())
                .collect::<Vec<_>>(),
            ["cue-0", "cue-1"]
        );
        assert!(
            provider
                .calls
                .lock()
                .unwrap()
                .iter()
                .all(|call| call.provider == ProviderId::BrowserChatGpt)
        );
    }
}
