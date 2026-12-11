//! Real registry/orchestrator recovery; only browser and HTTP boundaries are simulated.
use cutsub_translation::{
    TranslationError, TranslationErrorKind as Kind, TranslationService,
    browser::{BrowserReply, BrowserTask, BrowserTransport},
    model::*,
    orchestrator::{EventKind, RunPolicy},
    provider::ProviderRegistry,
    transport::*,
};
use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

struct Browser {
    replies: Mutex<Vec<Result<String, Kind>>>,
    calls: Mutex<Vec<usize>>,
}
impl BrowserTransport for Browser {
    fn request(&self, task: BrowserTask, _: &AtomicBool) -> Result<BrowserReply, TranslationError> {
        self.calls.lock().unwrap().push(task.expected_cues);
        let reply = {
            let mut replies = self.replies.lock().unwrap();
            if replies.is_empty() {
                Err(Kind::Unavailable)
            } else {
                replies.remove(0)
            }
        };
        reply
            .map(|text| BrowserReply {
                text,
                completed: true,
                temporary_chat: true,
            })
            .map_err(|kind| TranslationError::new(kind, "Browser closed or reply invalid"))
    }
}
#[derive(Default)]
struct Http {
    queries: Mutex<Vec<String>>,
}
impl SecretStore for Http {
    fn get(&self, _: &str) -> Result<Option<Secret>, TranslationError> {
        Ok(None)
    }
}
impl HttpTransport for Http {
    fn send(
        &self,
        request: HttpRequest,
        cancel: &AtomicBool,
    ) -> Result<HttpResponse, TranslationError> {
        assert!(
            !cancel.load(Ordering::Acquire),
            "browser failure must not cancel fallback"
        );
        let url = url::Url::parse(&request.url).unwrap();
        assert_eq!(url.host_str(), Some("translate.googleapis.com"));
        let q = url
            .query_pairs()
            .find(|(key, _)| key == "q")
            .unwrap()
            .1
            .into_owned();
        self.queries.lock().unwrap().push(q.clone());
        let translated = q
            .replace("Hello", "Xin chào dự phòng")
            .replace("Goodbye", "Tạm biệt")
            .replace("See you", "Hẹn gặp lại dự phòng");
        Ok(HttpResponse {
            status: 200,
            body: serde_json::json!([[[translated, q, null, null]], null, "en"])
                .to_string()
                .into_bytes(),
        })
    }
}
fn input(workers: usize, fallback: bool) -> TranslationRequest {
    let mut request = TranslationRequest::new(
        "recovery",
        ["Hello", "Goodbye", "See you"]
            .into_iter()
            .enumerate()
            .map(|(i, source)| InputCue {
                key: CueKey(format!("cue-{i}")),
                source: source.into(),
                draft: None,
                speaker: None,
            })
            .collect(),
        "en",
        "vi",
        ProviderProfile::new("browser", ProviderId::BrowserChatGpt),
    );
    request.online_allowed = true;
    request.context.approved_rules = Some(String::new());
    request.limits.workers = workers;
    if fallback {
        request.fallback_policy =
            FallbackPolicy::Allowed(vec![ProviderId::GoogleWeb, ProviderId::BingWeb]);
    }
    request
}
fn policy() -> RunPolicy {
    RunPolicy {
        max_attempts: 1,
        retry_delay: Duration::ZERO,
        split_invalid: false,
    }
}
#[test]
fn closed_browser_and_invalid_output_reach_real_google_adapter() {
    for kind in [Kind::Unavailable, Kind::InvalidOutput, Kind::Timeout] {
        let browser = Browser {
            replies: Mutex::new(vec![Err(kind)]),
            calls: Mutex::new(vec![]),
        };
        let http = Http::default();
        let registry = ProviderRegistry::new(&http, &http).with_browser(&browser);
        let output = TranslationService::new(&registry)
            .with_policy(policy())
            .run(input(1, true), &AtomicBool::new(false), &|_| {})
            .unwrap();
        assert_eq!(output.cues.len(), 3);
        assert!(
            output
                .cues
                .iter()
                .all(|cue| cue.provider == Some(ProviderId::GoogleWeb) && cue.fallback)
        );
        assert!(!http.queries.lock().unwrap().is_empty());
    }
}
#[test]
fn missing_numbered_browser_rows_fall_back_without_discarding_valid_rows() {
    for workers in [1, 3] {
        let browser = Browser {
            replies: Mutex::new(vec![
                Ok("1. Xin chào\n3. Hẹn gặp lại".into()),
                Err(Kind::Unavailable),
            ]),
            calls: Mutex::new(vec![]),
        };
        let http = Http::default();
        let registry = ProviderRegistry::new(&http, &http).with_browser(&browser);
        let output = TranslationService::new(&registry)
            .with_policy(policy())
            .run(input(workers, true), &AtomicBool::new(false), &|_| {})
            .unwrap();
        assert_eq!(
            output
                .cues
                .iter()
                .map(|cue| cue.text.as_str())
                .collect::<Vec<_>>(),
            ["Xin chào", "Tạm biệt", "Hẹn gặp lại"]
        );
        assert_eq!(
            output
                .cues
                .iter()
                .map(|cue| cue.provider)
                .collect::<Vec<_>>(),
            [
                Some(ProviderId::BrowserChatGpt),
                Some(ProviderId::GoogleWeb),
                Some(ProviderId::BrowserChatGpt)
            ]
        );
        assert_eq!(
            *http.queries.lock().unwrap(),
            vec!["Goodbye"],
            "only the missing row may leave for Google"
        );
        assert_eq!(
            browser.calls.lock().unwrap().len(),
            1,
            "never resend an already accepted reply"
        );
    }
}
#[test]
fn missing_numbered_reply_retains_valid_rows_when_fallback_is_disabled() {
    let browser = Browser {
        replies: Mutex::new(vec![Ok("1. Xin chào\n3. Hẹn gặp lại".into())]),
        calls: Mutex::new(vec![]),
    };
    let http = Http::default();
    let registry = ProviderRegistry::new(&http, &http).with_browser(&browser);
    let accepted = Mutex::new(Vec::new());
    let result = TranslationService::new(&registry)
        .with_policy(policy())
        .run(input(1, false), &AtomicBool::new(false), &|event| {
            if let EventKind::BatchAccepted { cues, .. } = event.kind {
                accepted.lock().unwrap().extend(cues);
            }
        });
    assert!(result.is_err());
    let accepted = accepted.lock().unwrap();
    assert_eq!(
        accepted
            .iter()
            .map(|cue| cue.key.0.as_str())
            .collect::<Vec<_>>(),
        ["cue-0", "cue-2"]
    );
    assert_eq!(
        accepted
            .iter()
            .map(|cue| cue.text.as_str())
            .collect::<Vec<_>>(),
        ["Xin chào", "Hẹn gặp lại"]
    );
    assert!(http.queries.lock().unwrap().is_empty());
}

#[test]
fn closed_browser_preserves_earlier_batch_and_google_receives_only_pending_rows() {
    let browser = Browser {
        replies: Mutex::new(vec![Ok("1. Xin chào".into()), Err(Kind::Unavailable)]),
        calls: Mutex::new(vec![]),
    };
    let http = Http::default();
    let registry = ProviderRegistry::new(&http, &http).with_browser(&browser);
    let mut request = input(1, true);
    request.limits.max_segments = 1;
    let events = Mutex::new(Vec::new());
    let output = TranslationService::new(&registry)
        .with_policy(policy())
        .run(request, &AtomicBool::new(false), &|event| {
            events.lock().unwrap().push(event.kind)
        })
        .unwrap();
    assert_eq!(output.cues[0].text, "Xin chào");
    assert_eq!(output.cues[0].provider, Some(ProviderId::BrowserChatGpt));
    assert_eq!(*http.queries.lock().unwrap(), ["Goodbye", "See you"]);
    assert!(events.lock().unwrap().iter().any(|event| matches!(
        event,
        EventKind::ProviderChanged {
            to: ProviderId::GoogleWeb,
            ..
        }
    )));
}
#[test]
fn duplicate_foreign_and_unnumbered_incomplete_rows_are_not_salvaged() {
    for text in ["1. One\n1. Conflicting", "1. One\n9. Foreign", "One\nThree"] {
        let browser = Browser {
            replies: Mutex::new(vec![Ok(text.into()), Err(Kind::Unavailable)]),
            calls: Mutex::new(vec![]),
        };
        let http = Http::default();
        let registry = ProviderRegistry::new(&http, &http).with_browser(&browser);
        let output = TranslationService::new(&registry)
            .with_policy(policy())
            .run(input(1, true), &AtomicBool::new(false), &|_| {})
            .unwrap();
        assert!(
            output
                .cues
                .iter()
                .all(|cue| cue.provider == Some(ProviderId::GoogleWeb)),
            "unsafe numbering was accepted: {text}"
        );
    }
}
struct ChainHttp {
    google: Mutex<Vec<String>>,
    bing: Mutex<Vec<String>>,
}
impl SecretStore for ChainHttp {
    fn get(&self, _: &str) -> Result<Option<Secret>, TranslationError> {
        Ok(None)
    }
}
impl HttpTransport for ChainHttp {
    fn send(&self, request: HttpRequest, _: &AtomicBool) -> Result<HttpResponse, TranslationError> {
        let url = url::Url::parse(&request.url).unwrap();
        if url.host_str() == Some("translate.googleapis.com") {
            self.google.lock().unwrap().push(
                url.query_pairs()
                    .find(|(key, _)| key == "q")
                    .unwrap()
                    .1
                    .into_owned(),
            );
            return Ok(HttpResponse {
                status: 503,
                body: vec![],
            });
        }
        assert_eq!(url.host_str(), Some("www.bing.com"));
        if request.method == "GET" {
            return Ok(HttpResponse{status:200,body:br#"IG:"ABC123" data-iid="translator.5028" params_AbusePreventionHelper = [123,"fixture-token",300000];"#.to_vec()});
        }
        let text = url::form_urlencoded::parse(&request.body)
            .find(|(key, _)| key == "text")
            .unwrap()
            .1
            .into_owned();
        self.bing.lock().unwrap().push(text.clone());
        let translated = text
            .replace("Hello", "Xin chào từ Bing")
            .replace("Goodbye", "Tạm biệt từ Bing")
            .replace("See you", "Hẹn gặp lại từ Bing");
        Ok(HttpResponse {
            status: 200,
            body: serde_json::json!([{"translations":[{"text":translated}]}])
                .to_string()
                .into_bytes(),
        })
    }
}
#[test]
fn browser_missing_rows_reach_bing_when_google_fails() {
    let browser = Browser {
        replies: Mutex::new(vec![Ok("1. Xin chào\n3. Hẹn gặp lại".into())]),
        calls: Mutex::new(vec![]),
    };
    let http = ChainHttp {
        google: Mutex::new(vec![]),
        bing: Mutex::new(vec![]),
    };
    let registry = ProviderRegistry::new(&http, &http).with_browser(&browser);
    let output = TranslationService::new(&registry)
        .with_policy(policy())
        .run(input(1, true), &AtomicBool::new(false), &|_| {})
        .unwrap();
    assert_eq!(output.cues[0].provider, Some(ProviderId::BrowserChatGpt));
    assert_eq!(output.cues[1].provider, Some(ProviderId::BingWeb));
    assert_eq!(output.cues[1].text, "Tạm biệt từ Bing");
    assert_eq!(output.cues[2].provider, Some(ProviderId::BrowserChatGpt));
    assert_eq!(*http.google.lock().unwrap(), ["Goodbye"]);
    assert_eq!(*http.bing.lock().unwrap(), ["Goodbye"]);
}
#[test]
fn a_valid_split_half_survives_browser_closure_in_the_other_half() {
    let browser = Browser {
        replies: Mutex::new(vec![
            Ok("invalid".into()),
            Ok("invalid again".into()),
            Ok("1. Xin chào".into()),
            Err(Kind::Unavailable),
        ]),
        calls: Mutex::new(vec![]),
    };
    let http = Http::default();
    let registry = ProviderRegistry::new(&http, &http).with_browser(&browser);
    let mut recovery = policy();
    recovery.split_invalid = true;
    let output = TranslationService::new(&registry)
        .with_policy(recovery)
        .run(input(1, true), &AtomicBool::new(false), &|_| {})
        .unwrap();
    assert_eq!(output.cues[0].text, "Xin chào");
    assert_eq!(output.cues[0].provider, Some(ProviderId::BrowserChatGpt));
    assert!(
        http.queries
            .lock()
            .unwrap()
            .iter()
            .all(|query| !query.contains("Hello")),
        "a validated split half must never be retranslated"
    );
}

#[test]
fn browser_analysis_failure_with_review_enabled_uses_allowed_google_without_retrying_browser() {
    for workers in [1, 3] {
        for kind in [Kind::Unavailable, Kind::Timeout, Kind::InvalidOutput] {
            let browser = Browser {
                replies: Mutex::new(vec![Err(kind)]),
                calls: Mutex::new(vec![]),
            };
            let http = Http::default();
            let registry = ProviderRegistry::new(&http, &http).with_browser(&browser);
            let mut request = input(workers, true);
            request.context.approved_rules = None;
            request.context.auto_analyze = true;
            request.context.review_before_translation = true;
            let events = Mutex::new(vec![]);
            let output = TranslationService::new(&registry)
                .with_policy(policy())
                .run(request, &AtomicBool::new(false), &|event| {
                    events.lock().unwrap().push(event)
                })
                .unwrap();
            assert_eq!(output.cues.len(), 3);
            assert!(
                output
                    .cues
                    .iter()
                    .all(|cue| cue.provider == Some(ProviderId::GoogleWeb) && cue.fallback)
            );
            assert_eq!(
                *browser.calls.lock().unwrap(),
                [0],
                "failed analysis must not start another browser request"
            );
            let events = events.lock().unwrap();
            assert!(events.iter().any(|event| matches!(&event.kind, EventKind::Warning(message) if message.contains("analysis") && message.contains("fallback"))));
            assert!(events.iter().any(|event| matches!(
                event.kind,
                EventKind::ProviderChanged {
                    from: ProviderId::BrowserChatGpt,
                    to: ProviderId::GoogleWeb
                }
            )));
            assert!(
                !events
                    .iter()
                    .any(|event| matches!(event.kind, EventKind::ReviewRequired(_)))
            );
        }
    }
}

#[test]
fn browser_analysis_failure_reaches_bing_if_google_is_unavailable() {
    let browser = Browser {
        replies: Mutex::new(vec![Err(Kind::Unavailable)]),
        calls: Mutex::new(vec![]),
    };
    let http = ChainHttp {
        google: Mutex::new(vec![]),
        bing: Mutex::new(vec![]),
    };
    let registry = ProviderRegistry::new(&http, &http).with_browser(&browser);
    let mut request = input(1, true);
    request.context.approved_rules = None;
    request.context.auto_analyze = true;
    request.context.review_before_translation = true;
    let output = TranslationService::new(&registry)
        .with_policy(policy())
        .run(request, &AtomicBool::new(false), &|_| {})
        .unwrap();
    assert_eq!(output.cues.len(), 3);
    assert!(
        output
            .cues
            .iter()
            .all(|cue| cue.provider == Some(ProviderId::BingWeb) && cue.fallback)
    );
    assert_eq!(*browser.calls.lock().unwrap(), [0]);
    assert!(!http.google.lock().unwrap().is_empty());
    assert_eq!(
        *http.bing.lock().unwrap(),
        ["Hello\n===@@@===\nGoodbye\n===@@@===\nSee you"]
    );
}

#[test]
fn browser_analysis_failure_without_fallback_permission_never_calls_web_providers() {
    let browser = Browser {
        replies: Mutex::new(vec![Err(Kind::Unavailable)]),
        calls: Mutex::new(vec![]),
    };
    let http = Http::default();
    let registry = ProviderRegistry::new(&http, &http).with_browser(&browser);
    let mut request = input(1, false);
    request.context.approved_rules = None;
    request.context.auto_analyze = true;
    request.context.review_before_translation = true;
    let error = TranslationService::new(&registry)
        .with_policy(policy())
        .run(request, &AtomicBool::new(false), &|_| {})
        .unwrap_err();
    assert_eq!(error.kind, Kind::Unavailable);
    assert!(http.queries.lock().unwrap().is_empty());
}

#[test]
fn cancelled_stale_and_configuration_analysis_errors_never_start_fallback() {
    for review in [true, false] {
        for kind in [Kind::Cancelled, Kind::StaleSource, Kind::Configuration] {
            let browser = Browser {
                replies: Mutex::new(vec![Err(kind)]),
                calls: Mutex::new(vec![]),
            };
            let http = Http::default();
            let registry = ProviderRegistry::new(&http, &http).with_browser(&browser);
            let mut request = input(1, true);
            request.context.approved_rules = None;
            request.context.auto_analyze = true;
            request.context.review_before_translation = review;
            let error = TranslationService::new(&registry)
                .with_policy(policy())
                .run(request, &AtomicBool::new(false), &|_| {})
                .unwrap_err();
            assert_eq!(error.kind, kind);
            assert!(http.queries.lock().unwrap().is_empty());
        }
    }
}

#[test]
fn browser_analysis_recovery_also_covers_gemini_and_optional_review() {
    for provider in [ProviderId::BrowserChatGpt, ProviderId::BrowserGemini] {
        for review in [true, false] {
            let browser = Browser {
                replies: Mutex::new(vec![Err(Kind::Unavailable)]),
                calls: Mutex::new(vec![]),
            };
            let http = Http::default();
            let registry = ProviderRegistry::new(&http, &http).with_browser(&browser);
            let mut request = input(1, true);
            request.profile.provider = provider;
            request.context.approved_rules = None;
            request.context.auto_analyze = true;
            request.context.review_before_translation = review;
            let output = TranslationService::new(&registry)
                .with_policy(policy())
                .run(request, &AtomicBool::new(false), &|_| {})
                .unwrap();
            assert_eq!(output.cues.len(), 3);
            assert!(
                output
                    .cues
                    .iter()
                    .all(|cue| cue.provider == Some(ProviderId::GoogleWeb))
            );
            assert_eq!(*browser.calls.lock().unwrap(), [0]);
        }
    }
}

#[test]
fn rewrite_analysis_failure_does_not_use_basic_translation_recovery() {
    let browser = Browser {
        replies: Mutex::new(vec![Err(Kind::Unavailable)]),
        calls: Mutex::new(vec![]),
    };
    let http = Http::default();
    let registry = ProviderRegistry::new(&http, &http).with_browser(&browser);
    let mut request = input(1, true);
    request.mode = TranslationMode::Rewrite;
    for cue in &mut request.cues {
        cue.draft = Some("Existing draft".into());
    }
    request.context.approved_rules = None;
    request.context.auto_analyze = true;
    request.context.review_before_translation = true;
    let error = TranslationService::new(&registry)
        .with_policy(policy())
        .run(request, &AtomicBool::new(false), &|_| {})
        .unwrap_err();
    assert_eq!(error.kind, Kind::Unavailable);
    assert!(http.queries.lock().unwrap().is_empty());
}
