//! Standalone browser translation regression checks.
use cutsub_translation::{
    TranslationError,
    browser::{BrowserReply, BrowserTask, BrowserTransport},
    model::*,
    provider::{Provider, ProviderBatch, ProviderRegistry},
    transport::*,
};
use std::{
    collections::VecDeque,
    sync::{Mutex, atomic::AtomicBool},
};
struct NoHttp;
impl HttpTransport for NoHttp {
    fn send(&self, _: HttpRequest, _: &AtomicBool) -> Result<HttpResponse, TranslationError> {
        panic!("browser provider must not use an HTTP AI API")
    }
}
impl SecretStore for NoHttp {
    fn get(&self, _: &str) -> Result<Option<Secret>, TranslationError> {
        Ok(None)
    }
}
struct Browser {
    calls: Mutex<Vec<BrowserTask>>,
    replies: Mutex<VecDeque<BrowserReply>>,
}
impl BrowserTransport for Browser {
    fn request(&self, t: BrowserTask, _: &AtomicBool) -> Result<BrowserReply, TranslationError> {
        self.calls.lock().unwrap().push(t);
        Ok(self.replies.lock().unwrap().pop_front().unwrap())
    }
}
fn input(p: ProviderId) -> TranslationRequest {
    let mut r = TranslationRequest::new(
        "browser-job",
        vec![
            InputCue {
                key: CueKey::from("stable-b"),
                source: "Hello".into(),
                draft: None,
                speaker: None,
            },
            InputCue {
                key: CueKey::from("stable-a"),
                source: "Bye".into(),
                draft: None,
                speaker: None,
            },
        ],
        "en",
        "vi",
        ProviderProfile::new("web", p),
    );
    r.online_allowed = true;
    r.context.auto_analyze = false;
    r.context.approved_rules = Some("Keep names".into());
    r
}
fn browser(texts: &[&str]) -> Browser {
    Browser {
        calls: Mutex::new(vec![]),
        replies: Mutex::new(
            texts
                .iter()
                .map(|t| BrowserReply {
                    text: (*t).into(),
                    completed: true,
                    temporary_chat: true,
                })
                .collect(),
        ),
    }
}
#[test]
fn both_platforms_use_browser_and_preserve_stable_keys() {
    for p in [ProviderId::BrowserGemini, ProviderId::BrowserChatGpt] {
        let b = browser(&["2. Tạm biệt\n1. Xin chào"]);
        let registry = ProviderRegistry::new(&NoHttp, &NoHttp).with_browser(&b);
        let r = input(p);
        let out = registry
            .run_batch(
                &ProviderBatch {
                    request: &r,
                    cues: &r.cues,
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(out.cues[0].key, r.cues[0].key);
        assert_eq!(out.cues[0].text, "Xin chào");
        assert_eq!(b.calls.lock().unwrap()[0].provider, p);
        assert!(b.calls.lock().unwrap()[0].prompt.contains("Keep names"));
    }
}

#[test]
fn browser_analysis_continues_or_pauses_according_to_the_review_choice() {
    use cutsub_translation::{TranslationService, orchestrator::EventKind};
    for provider in [ProviderId::BrowserGemini, ProviderId::BrowserChatGpt] {
        for review in [false, true] {
            let b = browser(&[
                "Address the older sister as chị.",
                "1. Xin chào\n2. Tạm biệt",
            ]);
            let registry = ProviderRegistry::new(&NoHttp, &NoHttp).with_browser(&b);
            let mut request = input(provider);
            request.context = ContextOptions {
                auto_analyze: true,
                review_before_translation: review,
                approved_rules: None,
            };
            request.prompt.custom_system_prompt = "Editable character instructions.".into();
            let events = Mutex::new(Vec::new());
            let result = TranslationService::new(&registry).run(
                request,
                &AtomicBool::new(false),
                &|event| {
                    events.lock().unwrap().push(event.kind);
                },
            );
            let calls = b.calls.lock().unwrap();
            assert_eq!(calls.len(), if review { 1 } else { 2 });
            assert_eq!(calls[0].expected_cues, 0);
            assert_eq!(
                events
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|event| matches!(event, EventKind::ReviewRequired(_))),
                review
            );
            if review {
                assert!(result.is_err());
            } else {
                assert_eq!(result.unwrap().cues.len(), 2);
                assert!(calls[1].prompt.contains("Editable character instructions."));
                assert!(calls[1].prompt.contains("Address the older sister as chị."));
            }
        }
    }
}
#[test]
fn malformed_browser_replies_stop_after_two_attempts_before_split() {
    let b = browser(&["wrong", "still wrong", "1. A\n2. B"]);
    let r = input(ProviderId::BrowserChatGpt);
    let registry = ProviderRegistry::new(&NoHttp, &NoHttp).with_browser(&b);
    let error = registry
        .run_batch(
            &ProviderBatch {
                request: &r,
                cues: &r.cues,
            },
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert_eq!(
        error.kind,
        cutsub_translation::TranslationErrorKind::InvalidOutput
    );
    let calls = b.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert!(!calls[0].fresh_chat && calls[1].fresh_chat);
    assert_eq!(calls[0].conversation, calls[1].conversation);
}
#[test]
fn unverified_temporary_mode_is_not_success() {
    let b = browser(&["1. A\n2. B"]);
    b.replies.lock().unwrap()[0].temporary_chat = false;
    let r = input(ProviderId::BrowserGemini);
    let e = ProviderRegistry::new(&NoHttp, &NoHttp)
        .with_browser(&b)
        .run_batch(
            &ProviderBatch {
                request: &r,
                cues: &r.cues,
            },
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert_ne!(
        e.kind,
        cutsub_translation::TranslationErrorKind::InvalidOutput
    );
    assert_eq!(b.calls.lock().unwrap().len(), 1);
}
#[test]
fn no_bridge_reports_unavailable_and_cancel_never_submits() {
    let b = browser(&[]);
    let r = input(ProviderId::BrowserGemini);
    assert!(
        ProviderRegistry::new(&NoHttp, &NoHttp)
            .run_batch(
                &ProviderBatch {
                    request: &r,
                    cues: &r.cues
                },
                &AtomicBool::new(false)
            )
            .is_err()
    );
    assert!(
        ProviderRegistry::new(&NoHttp, &NoHttp)
            .with_browser(&b)
            .run_batch(
                &ProviderBatch {
                    request: &r,
                    cues: &r.cues
                },
                &AtomicBool::new(true)
            )
            .is_err()
    );
    assert!(b.calls.lock().unwrap().is_empty());
}

#[test]
fn browser_context_analysis_carries_previous_rules_and_feedback() {
    let b = browser(&["Updated rules"]);
    let mut r = input(ProviderId::BrowserGemini);
    r.context.auto_analyze = true;
    let mut request = cutsub_translation::context::ContextRequest::new(r);
    request.previous_rules = "Prior names".into();
    request.feedback = "Use chị".into();
    let registry = ProviderRegistry::new(&NoHttp, &NoHttp).with_browser(&b);
    assert_eq!(
        registry.analyze(&request, &AtomicBool::new(false)).unwrap(),
        "Updated rules"
    );
    let c = b.calls.lock().unwrap();
    assert_eq!(c[0].expected_cues, 0);
    assert!(c[0].prompt.contains("Prior names") && c[0].prompt.contains("Use chị"));
}
#[test]
fn incomplete_browser_output_is_never_published() {
    let b = browser(&["1. A\n2. B"]);
    b.replies.lock().unwrap()[0].completed = false;
    let r = input(ProviderId::BrowserChatGpt);
    assert!(
        ProviderRegistry::new(&NoHttp, &NoHttp)
            .with_browser(&b)
            .run_batch(
                &ProviderBatch {
                    request: &r,
                    cues: &r.cues
                },
                &AtomicBool::new(false)
            )
            .is_err()
    );
    assert_eq!(b.calls.lock().unwrap().len(), 1);
}

#[test]
fn malformed_browser_reply_retries_the_same_payload_in_a_fresh_chat() {
    let b = browser(&["wrong", "1. A\n2. B"]);
    let r = input(ProviderId::BrowserChatGpt);
    let registry = ProviderRegistry::new(&NoHttp, &NoHttp).with_browser(&b);
    registry
        .run_batch(
            &ProviderBatch {
                request: &r,
                cues: &r.cues,
            },
            &AtomicBool::new(false),
        )
        .unwrap();
    let calls = b.calls.lock().unwrap();
    assert_eq!(
        calls[0].prompt, calls[1].prompt,
        "format retries must retain CapCap's exact source and instructions"
    );
    assert!(
        !calls[0].fresh_chat,
        "a sequential batch continues its session"
    );
    assert!(
        calls[1].fresh_chat,
        "a malformed reply retries in a fresh chat"
    );
}

#[test]
fn browser_accepts_exact_plain_line_output_like_capcap() {
    let b = browser(&[
        "Xin chào\nTạm biệt",
        "Xin chào\nTạm biệt",
        "Xin chào\nTạm biệt",
    ]);
    let r = input(ProviderId::BrowserGemini);
    let registry = ProviderRegistry::new(&NoHttp, &NoHttp).with_browser(&b);
    let out = registry
        .run_batch(
            &ProviderBatch {
                request: &r,
                cues: &r.cues,
            },
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(out.cues[0].text, "Xin chào");
    assert_eq!(out.cues[1].text, "Tạm biệt");
    assert_eq!(b.calls.lock().unwrap().len(), 1);
}

struct SessionBrowser {
    calls: Mutex<Vec<BrowserTask>>,
    closed: Mutex<Vec<(String, usize)>>,
    first_workers: Option<std::sync::Barrier>,
}
impl SessionBrowser {
    fn new(parallel: bool) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            closed: Mutex::new(Vec::new()),
            first_workers: parallel.then(|| std::sync::Barrier::new(2)),
        }
    }
}
impl BrowserTransport for SessionBrowser {
    fn finish_job(&self, job_id: &str) {
        self.closed
            .lock()
            .unwrap()
            .push((format!("job:{job_id}"), self.calls.lock().unwrap().len()));
    }
    fn request(&self, task: BrowserTask, _: &AtomicBool) -> Result<BrowserReply, TranslationError> {
        let expected = task.expected_cues;
        let index = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(task);
            calls.len()
        };
        if index <= 2
            && let Some(barrier) = &self.first_workers
        {
            barrier.wait();
        }
        Ok(BrowserReply {
            text: if expected == 0 {
                "Approved character rules".into()
            } else {
                (1..=expected)
                    .map(|n| format!("{n}. Accepted {n}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            },
            completed: true,
            temporary_chat: true,
        })
    }
    fn close_session(&self, conversation: &str) {
        self.closed
            .lock()
            .unwrap()
            .push((conversation.into(), self.calls.lock().unwrap().len()));
    }
}

#[test]
fn one_browser_worker_reuses_one_conversation_across_all_batches() {
    use cutsub_translation::TranslationService;
    let b = SessionBrowser::new(false);
    let mut r = input(ProviderId::BrowserGemini);
    r.limits.max_segments = 1;
    let registry = ProviderRegistry::new(&NoHttp, &NoHttp).with_browser(&b);
    let out = TranslationService::new(&registry)
        .run(r, &AtomicBool::new(false), &|_| {})
        .unwrap();
    assert_eq!(out.cues.len(), 2);
    let calls = b.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        calls[0].conversation, calls[1].conversation,
        "single-tab mode must not allocate a session per batch"
    );
    assert!(calls.iter().all(|call| !call.fresh_chat));
    assert_eq!(
        *b.closed.lock().unwrap(),
        vec![("job:browser-job".into(), 2)],
        "cleanup belongs at job end"
    );
}

#[test]
fn context_and_translation_continue_the_same_single_tab_conversation() {
    let b = SessionBrowser::new(false);
    let registry = ProviderRegistry::new(&NoHttp, &NoHttp).with_browser(&b);
    let r = input(ProviderId::BrowserChatGpt);
    registry
        .analyze(
            &cutsub_translation::context::ContextRequest::new(r.clone()),
            &AtomicBool::new(false),
        )
        .unwrap();
    registry
        .run_batch(
            &ProviderBatch {
                request: &r,
                cues: &r.cues,
            },
            &AtomicBool::new(false),
        )
        .unwrap();
    let calls = b.calls.lock().unwrap();
    assert_eq!(
        calls[0].conversation, calls[1].conversation,
        "context review must not discard the single-tab conversation"
    );
    assert!(
        b.closed.lock().unwrap().is_empty(),
        "individual operations must not close the job session"
    );
}

#[test]
fn parallel_browser_workers_reuse_two_sessions_and_freshen_each_batch() {
    use cutsub_translation::TranslationService;
    let b = SessionBrowser::new(true);
    let mut r = input(ProviderId::BrowserChatGpt);
    r.cues = (0..8)
        .map(|n| InputCue {
            key: CueKey(format!("cue-{n}")),
            source: format!("Source {n}"),
            draft: None,
            speaker: None,
        })
        .collect();
    r.limits.max_segments = 1;
    r.limits.workers = 2;
    let registry = ProviderRegistry::new(&NoHttp, &NoHttp).with_browser(&b);
    let out = TranslationService::new(&registry)
        .run(r, &AtomicBool::new(false), &|_| {})
        .unwrap();
    assert_eq!(out.cues.len(), 8);
    let calls = b.calls.lock().unwrap();
    assert_eq!(calls.len(), 8);
    let conversations = calls
        .iter()
        .map(|c| &c.conversation)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        conversations.len(),
        2,
        "parallel mode must pool by worker, not open a window per batch"
    );
    assert!(calls.iter().all(|call| call.fresh_chat));
    assert_eq!(
        *b.closed.lock().unwrap(),
        vec![("job:browser-job".into(), 8)]
    );
}

#[test]
fn browser_review_preserves_the_context_session_until_translation_finishes() {
    use cutsub_translation::TranslationService;
    let b = SessionBrowser::new(false);
    let registry = ProviderRegistry::new(&NoHttp, &NoHttp).with_browser(&b);
    let mut r = input(ProviderId::BrowserChatGpt);
    r.context = ContextOptions {
        auto_analyze: true,
        review_before_translation: true,
        approved_rules: None,
    };
    assert!(
        TranslationService::new(&registry)
            .run(r.clone(), &AtomicBool::new(false), &|_| {})
            .is_err()
    );
    assert!(
        b.closed.lock().unwrap().is_empty(),
        "review is a pause, not the terminal browser session"
    );
    r.context.approved_rules = Some("Approved character rules".into());
    TranslationService::new(&registry)
        .run(r, &AtomicBool::new(false), &|_| {})
        .unwrap();
    let calls = b.calls.lock().unwrap();
    assert_eq!(calls[0].conversation, calls[1].conversation);
    assert_eq!(
        *b.closed.lock().unwrap(),
        vec![("job:browser-job".into(), 2)]
    );
}

struct FailedOptionalAnalysis {
    finished: AtomicBool,
    calls: Mutex<Vec<BrowserTask>>,
}
impl BrowserTransport for FailedOptionalAnalysis {
    fn request(&self, task: BrowserTask, _: &AtomicBool) -> Result<BrowserReply, TranslationError> {
        let analysis = task.expected_cues == 0;
        self.calls.lock().unwrap().push(task);
        if analysis || self.finished.load(std::sync::atomic::Ordering::Acquire) {
            return Err(TranslationError::new(
                cutsub_translation::TranslationErrorKind::Unavailable,
                "Analysis unavailable or session already closed",
            ));
        }
        Ok(BrowserReply {
            text: "1. Xin chào\n2. Tạm biệt".into(),
            completed: true,
            temporary_chat: true,
        })
    }
    fn finish_job(&self, _: &str) {
        self.finished
            .store(true, std::sync::atomic::Ordering::Release);
    }
}

#[test]
fn failed_optional_browser_analysis_keeps_its_session_available_for_translation() {
    use cutsub_translation::TranslationService;
    let b = FailedOptionalAnalysis {
        finished: AtomicBool::new(false),
        calls: Mutex::new(Vec::new()),
    };
    let registry = ProviderRegistry::new(&NoHttp, &NoHttp).with_browser(&b);
    let mut r = input(ProviderId::BrowserGemini);
    r.context = ContextOptions {
        auto_analyze: true,
        review_before_translation: false,
        approved_rules: None,
    };
    let out = TranslationService::new(&registry)
        .run(r, &AtomicBool::new(false), &|_| {})
        .unwrap();
    assert_eq!(out.cues.len(), 2);
    assert_eq!(b.calls.lock().unwrap().len(), 2);
    assert!(
        b.finished.load(std::sync::atomic::Ordering::Acquire),
        "only the terminal translation should close the job"
    );
}

#[test]
fn failed_standalone_browser_reanalysis_still_releases_its_session() {
    use cutsub_translation::TranslationService;
    let b = FailedOptionalAnalysis {
        finished: AtomicBool::new(false),
        calls: Mutex::new(Vec::new()),
    };
    let registry = ProviderRegistry::new(&NoHttp, &NoHttp).with_browser(&b);
    let mut r = input(ProviderId::BrowserGemini);
    r.context.auto_analyze = true;
    assert!(
        TranslationService::new(&registry)
            .analyze(
                cutsub_translation::context::ContextRequest::new(r),
                &AtomicBool::new(false)
            )
            .is_err()
    );
    assert!(b.finished.load(std::sync::atomic::Ordering::Acquire));
}

#[test]
fn split_browser_children_start_fresh_and_submit_only_once_each() {
    use cutsub_translation::TranslationService;
    let b = browser(&["wrong", "wrong", "1. A", "1. B"]);
    let registry = ProviderRegistry::new(&NoHttp, &NoHttp).with_browser(&b);
    let out = TranslationService::new(&registry)
        .run(
            input(ProviderId::BrowserChatGpt),
            &AtomicBool::new(false),
            &|_| {},
        )
        .unwrap();
    assert_eq!(
        out.cues
            .iter()
            .map(|cue| cue.text.as_str())
            .collect::<Vec<_>>(),
        ["A", "B"]
    );
    let calls = b.calls.lock().unwrap();
    assert_eq!(
        calls.len(),
        4,
        "CapCap submits two parent attempts plus one attempt per split child"
    );
    assert_eq!(
        calls.iter().map(|call| call.fresh_chat).collect::<Vec<_>>(),
        [false, true, true, true]
    );
    assert!(
        calls
            .iter()
            .all(|call| call.conversation == calls[0].conversation)
    );
    assert!(calls.iter().all(|call| call.prompt.contains("Keep names")));
}

#[test]
fn failed_browser_split_child_is_not_retried_or_published() {
    use cutsub_translation::{TranslationService, orchestrator::EventKind};
    let b = browser(&[
        "wrong",
        "wrong",
        "2. invalid",
        "1. must not retry",
        "1. must not start sibling",
    ]);
    let registry = ProviderRegistry::new(&NoHttp, &NoHttp).with_browser(&b);
    let accepted = Mutex::new(Vec::new());
    assert!(
        TranslationService::new(&registry)
            .run(
                input(ProviderId::BrowserChatGpt),
                &AtomicBool::new(false),
                &|event| {
                    if let EventKind::BatchAccepted { cues, .. } = event.kind {
                        accepted.lock().unwrap().extend(cues);
                    }
                }
            )
            .is_err()
    );
    assert!(
        accepted.lock().unwrap().is_empty(),
        "split results are accepted only when every child succeeds"
    );
    let calls = b.calls.lock().unwrap();
    assert_eq!(
        calls.len(),
        3,
        "a failed recovery child stops immediately after its one attempt"
    );
    assert_eq!(
        calls.iter().map(|call| call.fresh_chat).collect::<Vec<_>>(),
        [false, true, true]
    );
}
