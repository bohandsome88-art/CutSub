//! Provider wire contracts; all replies are simulated, no public HTTP.

use cutsub_translation::model::*;
use cutsub_translation::provider::{Provider, ProviderBatch, ProviderRegistry, RemoteFormat};
use cutsub_translation::transport::{
    HttpRequest, HttpResponse, HttpTransport, Secret, SecretStore,
};
use cutsub_translation::{TranslationError, TranslationErrorKind as Kind};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
struct Mock {
    replies: Mutex<VecDeque<Result<HttpResponse, TranslationError>>>,
    calls: Mutex<Vec<HttpRequest>>,
}
impl Mock {
    fn new(replies: Vec<(u16, Value)>) -> Self {
        Self::raw(
            replies
                .into_iter()
                .map(|(status, body)| (status, body.to_string()))
                .collect(),
        )
    }
    fn raw(replies: Vec<(u16, String)>) -> Self {
        Self {
            replies: Mutex::new(
                replies
                    .into_iter()
                    .map(|(status, body)| {
                        Ok(HttpResponse {
                            status,
                            body: body.into_bytes(),
                        })
                    })
                    .collect(),
            ),
            ..Self::default()
        }
    }
}
impl HttpTransport for Mock {
    fn send(&self, request: HttpRequest, _: &AtomicBool) -> Result<HttpResponse, TranslationError> {
        self.calls.lock().unwrap().push(request);
        self.replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected HTTP request")
    }
}
struct Keys;
impl SecretStore for Keys {
    fn get(&self, reference: &str) -> Result<Option<Secret>, TranslationError> {
        Ok((reference == "session:test").then(|| Secret::new("fake-private-key")))
    }
}
fn request(provider: ProviderId) -> TranslationRequest {
    let mut profile = ProviderProfile::new("profile-1", provider);
    if matches!(
        provider,
        ProviderId::OpenAi | ProviderId::GoogleAiStudio | ProviderId::Ollama
    ) {
        profile.model = Some("fixture-model".into());
    }
    if matches!(
        provider,
        ProviderId::OpenAi | ProviderId::GoogleAiStudio | ProviderId::Remote
    ) {
        profile.secret_ref = Some("session:test".into());
    }
    if provider == ProviderId::Remote {
        profile.base_url = Some("https://remote.example".into());
        profile.allow_legacy_remote_routing = true;
    }
    let mut request = TranslationRequest::new(
        "job-1",
        vec![
            InputCue {
                key: CueKey::from("a"),
                source: "Hello".into(),
                draft: None,
                speaker: None,
            },
            InputCue {
                key: CueKey::from("b"),
                source: "World".into(),
                draft: None,
                speaker: None,
            },
        ],
        "auto",
        "vi",
        profile,
    );
    request.online_allowed = true;
    if provider == ProviderId::Remote {
        // This fixture explicitly permits delegated, unreviewed server work.
        request.context.review_before_translation = false;
    }
    request
}
fn run(
    mock: &Mock,
    request: &TranslationRequest,
) -> Result<cutsub_translation::parser::ParsedReply, TranslationError> {
    ProviderRegistry::new(mock, &Keys).run_batch(
        &ProviderBatch {
            request,
            cues: &request.cues,
        },
        &AtomicBool::new(false),
    )
}
fn completion(text: &str) -> Value {
    json!({"choices":[{"finish_reason":"stop","message":{"content":text}}]})
}

#[test]
fn compatible_uses_profile_model_url_and_bearer_without_guessing_reasoning_options() {
    let mock = Mock::new(vec![(200, completion("2. Thế giới\n1. Xin chào"))]);
    let mut input = request(ProviderId::OpenAi);
    input.profile.base_url = Some("https://compatible.example/custom/v1".into());
    input.profile.model = Some("deepseek-reasoning-custom".into());
    let output = run(&mock, &input).unwrap();
    assert_eq!(output.cues[0].text, "Xin chào");
    assert_eq!(output.cues[1].key, CueKey::from("b"));
    let calls = mock.calls.lock().unwrap();
    assert_eq!(
        calls[0].url,
        "https://compatible.example/custom/v1/chat/completions"
    );
    assert_eq!(
        calls[0].headers.get("Authorization").unwrap(),
        "Bearer fake-private-key"
    );
    let body: Value = serde_json::from_slice(&calls[0].body).unwrap();
    assert_eq!(body["model"], "deepseek-reasoning-custom");
    for field in ["reasoning_effort", "temperature", "extra_body"] {
        assert!(body.get(field).is_none());
    }
    assert!(!format!("{:?}", calls[0]).contains("fake-private-key"));
    assert!(!format!("{:?}", Secret::new("fake-private-key")).contains("fake-private-key"));
}

#[test]
fn unauthorized_is_not_invalid_output_and_server_bodies_never_leak() {
    for (status, kind) in [
        (401, Kind::Authentication),
        (403, Kind::Authentication),
        (429, Kind::Quota),
        (503, Kind::Network),
    ] {
        let mock = Mock::raw(vec![(
            status,
            "fake-private-key Hello secret subtitle".into(),
        )]);
        let error = run(&mock, &request(ProviderId::OpenAi)).unwrap_err();
        assert_eq!(error.kind, kind);
        assert_eq!(error.provider, Some(ProviderId::OpenAi));
        assert!(!format!("{error:?} {error}").contains("fake-private-key"));
        assert!(!error.message.contains("subtitle"));
    }
}

#[test]
fn transport_timeout_and_error_text_are_classified_without_echoing() {
    let mock = Mock::default();
    mock.replies
        .lock()
        .unwrap()
        .push_back(Err(TranslationError::new(
            Kind::Timeout,
            "fake-private-key Hello",
        )));
    let error = run(&mock, &request(ProviderId::OpenAi)).unwrap_err();
    assert_eq!(error.kind, Kind::Timeout);
    assert!(!format!("{error:?}").contains("fake-private-key"));
}

#[test]
fn truncated_ai_output_is_never_accepted() {
    let mut response = completion("1. Xin chào\n2. Thế giới");
    response["choices"][0]["finish_reason"] = json!("length");
    let mock = Mock::new(vec![(200, response)]);
    assert_eq!(
        run(&mock, &request(ProviderId::OpenAi)).unwrap_err().kind,
        Kind::InvalidOutput
    );
}

#[test]
fn completion_options_follow_explicit_profile_capabilities_and_survive_round_trip() {
    let mut input = request(ProviderId::OpenAi);
    input.profile.completion.max_tokens_field = TokenLimitField::MaxCompletionTokens;
    input.profile.completion.reasoning_effort = Some(ReasoningEffort::Low);
    let input: TranslationRequest =
        serde_json::from_str(&serde_json::to_string(&input).unwrap()).unwrap();
    let mock = Mock::new(vec![(200, completion("1. A\n2. B"))]);
    run(&mock, &input).unwrap();
    let calls = mock.calls.lock().unwrap();
    let body: Value = serde_json::from_slice(&calls[0].body).unwrap();
    assert_eq!(body["max_completion_tokens"], 1800);
    assert_eq!(body["reasoning_effort"], "low");
    assert!(body.get("max_tokens").is_none());
    assert!(body.get("temperature").is_none());
}

#[test]
fn local_ollama_rejects_cloud_backed_models_without_sending_cues() {
    let mock = Mock::new(vec![(
        200,
        json!({"models":[{"name":"fixture-model","remote_host":"https://ollama.com","remote_model":"cloud-model"}]}),
    )]);
    let mut input = request(ProviderId::Ollama);
    input.online_allowed = false;
    assert_eq!(run(&mock, &input).unwrap_err().kind, Kind::Configuration);
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
}

#[test]
fn incompatible_empty_missing_and_unexpected_cue_replies_are_not_accepted() {
    for text in ["1. A", "1. A\n3. C", "1. A\n2."] {
        let mock = Mock::new(vec![(200, completion(text))]);
        assert_eq!(
            run(&mock, &request(ProviderId::OpenAi)).unwrap_err().kind,
            Kind::InvalidOutput
        );
    }
}

#[test]
fn missing_credentials_and_credential_urls_fail_before_http() {
    for base in [
        "https://user:fake-private-key@api.example/v1",
        "https://api.example/v1?key=fake-private-key",
    ] {
        let mock = Mock::default();
        let mut input = request(ProviderId::OpenAi);
        input.profile.base_url = Some(base.into());
        let error = run(&mock, &input).unwrap_err();
        assert!(!format!("{error:?}").contains("fake-private-key"));
        assert!(mock.calls.lock().unwrap().is_empty());
    }
    let mock = Mock::default();
    let mut input = request(ProviderId::OpenAi);
    input.profile.secret_ref = None;
    assert_eq!(run(&mock, &input).unwrap_err().kind, Kind::Configuration);
    assert!(mock.calls.lock().unwrap().is_empty());
}

#[test]
fn local_only_never_calls_cloud() {
    for id in [
        ProviderId::GoogleWeb,
        ProviderId::BingWeb,
        ProviderId::OpenAi,
        ProviderId::GoogleAiStudio,
        ProviderId::Remote,
        ProviderId::BrowserChatGpt,
    ] {
        let mock = Mock::default();
        let mut input = request(id);
        input.online_allowed = false;
        assert!(run(&mock, &input).is_err());
        assert!(mock.calls.lock().unwrap().is_empty());
    }
}

#[test]
fn local_ollama_checks_installed_model_and_preserves_auto() {
    let mock = Mock::new(vec![
        (200, json!({"models":[{"name":"fixture-model"}]})),
        (
            200,
            json!({"done":true,"done_reason":"stop","message":{"content":"1. A\n2. B"}}),
        ),
    ]);
    let mut input = request(ProviderId::Ollama);
    input.online_allowed = false;
    input.profile.base_url = Some("http://127.0.0.1:11434/v1".into());
    run(&mock, &input).unwrap();
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls[0].url, "http://127.0.0.1:11434/api/tags");
    assert_eq!(calls[1].url, "http://127.0.0.1:11434/api/chat");
    let body: Value = serde_json::from_slice(&calls[1].body).unwrap();
    assert!(
        body["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("Source language: auto")
    );
    assert_eq!(body["stream"], false);
}

#[test]
fn local_ollama_refuses_remote_endpoints_and_missing_models() {
    for url in [
        "https://ollama.example/v1",
        "http://127.0.0.1.attacker.example:11434",
        "http://user:password@localhost:11434",
        "http://localhost:11434?api_key=secret",
    ] {
        let mock = Mock::default();
        let mut input = request(ProviderId::Ollama);
        input.online_allowed = false;
        input.profile.base_url = Some(url.into());
        assert!(run(&mock, &input).is_err());
        assert!(mock.calls.lock().unwrap().is_empty());
    }
    let mock = Mock::new(vec![(200, json!({"models":[]}))]);
    let mut input = request(ProviderId::Ollama);
    input.online_allowed = false;
    assert_eq!(run(&mock, &input).unwrap_err().kind, Kind::Configuration);
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
}

#[test]
fn google_broken_delimiter_retries_individual_cues_and_auto_stays_auto() {
    let mock = Mock::new(vec![
        (200, json!([[["merged"]]])),
        (200, json!([[["Xin chào"]]])),
        (200, json!([[["Thế giới"]]])),
    ]);
    let output = run(&mock, &request(ProviderId::GoogleWeb)).unwrap();
    assert_eq!(output.cues[1].text, "Thế giới");
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 3);
    assert!(calls.iter().all(|call| call.url.contains("sl=auto")));
}

#[test]
fn google_invalid_json_falls_back_to_mobile_and_decodes_entities() {
    let mut replies = vec![(200, "not JSON".to_owned()); 4];
    replies.push((
        200,
        "<html><div class='result-container'><span>Xin &amp; chào &#x1F600;</span></div></html>"
            .into(),
    ));
    let mock = Mock::raw(replies);
    let mut input = request(ProviderId::GoogleWeb);
    input.cues.truncate(1);
    assert_eq!(run(&mock, &input).unwrap().cues[0].text, "Xin & chào 😀");
    assert!(
        mock.calls
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .url
            .starts_with("https://translate.google.com/m?")
    );
}

#[test]
fn google_blocked_json_clients_recover_through_mobile_without_changing_provider() {
    for blocked in [403, 429] {
        let mut replies = vec![(blocked, "blocked fake-private-key".to_owned()); 4];
        replies.push((200, "<div class='result-container'>Recovered</div>".into()));
        let mock = Mock::raw(replies);
        let mut input = request(ProviderId::GoogleWeb);
        input.cues.truncate(1);
        assert_eq!(run(&mock, &input).unwrap().cues[0].text, "Recovered");
        let calls = mock.calls.lock().unwrap();
        assert_eq!(calls.len(), 5);
        assert!(calls.iter().all(|call| {
            let url = url::Url::parse(&call.url).unwrap();
            matches!(
                url.host_str(),
                Some("translate.googleapis.com" | "translate.google.com")
            )
        }));
    }
    let mock = Mock::raw(vec![(429, "private server response".into()); 5]);
    let mut input = request(ProviderId::GoogleWeb);
    input.cues.truncate(1);
    let error = run(&mock, &input).unwrap_err();
    assert_eq!(error.kind, Kind::Quota);
    assert!(!format!("{error:?}").contains("private server response"));
    assert_eq!(mock.calls.lock().unwrap().len(), 5);
}

#[test]
fn google_mobile_nested_containers_preserve_all_translated_words() {
    let mut replies = vec![(200, "not JSON".to_owned()); 4];
    replies.push((
        200,
        "<div class='result-container'><div>first</div> second &amp; third</div><div>outside</div>"
            .into(),
    ));
    let mock = Mock::raw(replies);
    let mut input = request(ProviderId::GoogleWeb);
    input.cues.truncate(1);
    assert_eq!(
        run(&mock, &input).unwrap().cues[0].text,
        "first second & third"
    );
}

fn bing_page(token: &str) -> String {
    format!(
        r#"IG:"ABC123" data-iid="translator.5028" params_AbusePreventionHelper = [123,"{token}",300000];"#
    )
}
#[test]
fn explicit_bing_ignores_global_provider_and_refreshes_expired_token() {
    let mock = Mock::raw(vec![
        (200, bing_page("old")),
        (403, "expired fake-private-key".into()),
        (200, bing_page("new")),
        (
            200,
            json!([{"translations":[{"text":"甲\n===@@@===\n乙"}]}]).to_string(),
        ),
    ]);
    let mut input = request(ProviderId::BingWeb);
    input.target_language = "zh-tw".into();
    let out = run(&mock, &input).unwrap();
    assert_eq!(out.cues[1].text, "乙");
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 4);
    assert!(calls.iter().all(|call| call.url.contains("bing.com")));
    let form = String::from_utf8(calls[3].body.clone()).unwrap();
    assert!(
        form.contains("fromLang=auto-detect")
            && form.contains("to=zh-Hant")
            && form.contains("token=new")
    );
}

#[test]
fn remote_validates_count_and_synthetic_identity_and_sends_token() {
    let mock = Mock::new(vec![(
        200,
        json!({"ok":true,"segments":[{"start":0,"end":1,"text":"A"},{"start":1,"end":2,"text":"B"}]}),
    )]);
    run(&mock, &request(ProviderId::Remote)).unwrap();
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls[0].headers["X-CapCap-Token"], "fake-private-key");
    assert_eq!(calls[0].url, "https://remote.example/v1/translate-segments");
    for rows in [
        json!([{"start":0,"end":1,"text":"A"}]),
        json!([{"start":1,"end":2,"text":"A"},{"start":0,"end":1,"text":"B"}]),
    ] {
        let mock = Mock::new(vec![(200, json!({"ok":true,"segments":rows}))]);
        assert_eq!(
            run(&mock, &request(ProviderId::Remote)).unwrap_err().kind,
            Kind::InvalidOutput
        );
    }
}

fn remote_reply(format: RemoteFormat) -> Value {
    match format {
        RemoteFormat::Segments => {
            json!({"ok":true,"segments":[{"start":0,"end":1,"text":"A"},{"start":1,"end":2,"text":"B"}]})
        }
        RemoteFormat::Srt => {
            json!({"ok":true,"srt_text":"1\n00:00:00,000 --> 00:00:01,000\nA\n\n2\n00:00:01,000 --> 00:00:02,000\nB\n"})
        }
    }
}

#[test]
fn remote_old_profiles_require_explicit_permission_for_server_routing() {
    let mut input = request(ProviderId::Remote);
    let mut old_profile = serde_json::to_value(&input.profile).unwrap();
    old_profile
        .as_object_mut()
        .unwrap()
        .remove("allow_legacy_remote_routing");
    input.profile = serde_json::from_value(old_profile).unwrap();
    let mock = Mock::new(vec![(200, remote_reply(RemoteFormat::Segments))]);
    assert_eq!(run(&mock, &input).unwrap_err().kind, Kind::Configuration);
    assert!(mock.calls.lock().unwrap().is_empty());
}

#[test]
fn remote_rejects_instruction_choices_ignored_by_the_legacy_handler() {
    for (format, mode) in [
        (RemoteFormat::Srt, TranslationMode::Translate),
        (RemoteFormat::Srt, TranslationMode::Rewrite),
        (RemoteFormat::Segments, TranslationMode::Rewrite),
    ] {
        for choice in ["prompt", "preset", "rules"] {
            let mut input = request(ProviderId::Remote);
            input.mode = mode;
            for cue in &mut input.cues {
                cue.draft = Some("draft".into());
            }
            match choice {
                "prompt" => input.prompt.custom_system_prompt = "CUSTOM".into(),
                "preset" => input.prompt.preset_id = "zh_urban".into(),
                _ => input.context.approved_rules = Some("RULES".into()),
            }
            let mock = Mock::new(vec![(200, remote_reply(format))]);
            let result = ProviderRegistry::new(&mock, &Keys).run_remote(
                &ProviderBatch {
                    request: &input,
                    cues: &input.cues,
                },
                format,
                &AtomicBool::new(false),
            );
            assert_eq!(result.unwrap_err().kind, Kind::Unavailable);
            assert!(mock.calls.lock().unwrap().is_empty());
        }
    }
}

#[test]
fn remote_explicit_no_context_uses_skip_sentinel_and_retains_supported_prompt() {
    let mut input = request(ProviderId::Remote);
    input.context.approved_rules = Some(String::new());
    input.prompt.custom_system_prompt = "CUSTOM".into();
    input.prompt.preset_id = "zh_urban".into();
    let mock = Mock::new(vec![(200, remote_reply(RemoteFormat::Segments))]);
    run(&mock, &input).unwrap();
    let calls = mock.calls.lock().unwrap();
    let body: Value = serde_json::from_slice(&calls[0].body).unwrap();
    assert_eq!(body["context_guidance"], "__SKIP__");
    assert_eq!(body["custom_system_prompt"], "CUSTOM");
    assert_eq!(body["translation_preset_id"], "zh_urban");
}

#[test]
fn remote_discloses_delegation_and_reports_only_sanitized_upstream_labels() {
    let mut reply = remote_reply(RemoteFormat::Segments);
    reply["segments"][0]["provider"] = json!("google-web");
    reply["segments"][1]["provider"] = json!("fake-private-key");
    reply["translation_status"] = json!([
        ["openai", "private subtitle"],
        ["google", "fake-private-key"]
    ]);
    let mock = Mock::new(vec![(200, reply)]);
    let output = run(&mock, &request(ProviderId::Remote)).unwrap();
    let warnings = output.warnings.join("\n");
    assert!(warnings.contains("server") && warnings.contains("fallback"));
    assert!(warnings.contains("Google") && warnings.contains("OpenAI"));
    assert!(!warnings.contains("fake-private-key") && !warnings.contains("private subtitle"));
}

#[test]
fn remote_does_not_bypass_requested_context_review_or_explicit_skip_on_srt() {
    for (format, skip) in [(RemoteFormat::Segments, false), (RemoteFormat::Srt, true)] {
        let mut input = request(ProviderId::Remote);
        input.context.review_before_translation = true;
        if skip {
            input.context.approved_rules = Some(String::new());
        }
        let mock = Mock::new(vec![(200, remote_reply(format))]);
        let result = ProviderRegistry::new(&mock, &Keys).run_remote(
            &ProviderBatch {
                request: &input,
                cues: &input.cues,
            },
            format,
            &AtomicBool::new(false),
        );
        assert!(result.is_err());
        assert!(mock.calls.lock().unwrap().is_empty());
    }
}

#[test]
fn remote_rewrite_non_vi_is_unavailable_before_http() {
    let mock = Mock::default();
    let mut input = request(ProviderId::Remote);
    input.mode = TranslationMode::Rewrite;
    input.target_language = "ja".into();
    for cue in &mut input.cues {
        cue.draft = Some("draft".into());
    }
    assert_eq!(run(&mock, &input).unwrap_err().kind, Kind::Unavailable);
    assert!(mock.calls.lock().unwrap().is_empty());
}

#[test]
fn remote_srt_and_rewrite_endpoints_preserve_local_keys() {
    for format in [RemoteFormat::Segments, RemoteFormat::Srt] {
        for mode in [TranslationMode::Translate, TranslationMode::Rewrite] {
            let response = match format {
                RemoteFormat::Segments => {
                    json!({"ok":true,"segments":[{"start":0,"end":1,"text":"A"},{"start":1,"end":2,"text":"B"}]})
                }
                RemoteFormat::Srt => {
                    json!({"ok":true,"srt_text":"1\n00:00:00,000 --> 00:00:01,000\nA\n\n2\n00:00:01,000 --> 00:00:02,000\nB\n"})
                }
            };
            let mock = Mock::new(vec![(200, response)]);
            let mut input = request(ProviderId::Remote);
            input.mode = mode;
            for cue in &mut input.cues {
                cue.draft = Some("draft".into());
            }
            let registry = ProviderRegistry::new(&mock, &Keys);
            let output = registry
                .run_remote(
                    &ProviderBatch {
                        request: &input,
                        cues: &input.cues,
                    },
                    format,
                    &AtomicBool::new(false),
                )
                .unwrap();
            assert_eq!(output.cues[1].key, CueKey::from("b"));
            let operation = if mode == TranslationMode::Rewrite {
                "rewrite"
            } else {
                "translate"
            };
            let suffix = if format == RemoteFormat::Srt {
                "srt"
            } else {
                "segments"
            };
            assert!(
                mock.calls.lock().unwrap()[0]
                    .url
                    .ends_with(&format!("/v1/{operation}-{suffix}"))
            );
        }
    }
}

#[test]
fn cancelled_jobs_never_contact_a_provider_and_late_results_are_discarded() {
    let mock = Mock::default();
    let input = request(ProviderId::OpenAi);
    let registry = ProviderRegistry::new(&mock, &Keys);
    let cancel = AtomicBool::new(true);
    let error = registry
        .run_batch(
            &ProviderBatch {
                request: &input,
                cues: &input.cues,
            },
            &cancel,
        )
        .unwrap_err();
    assert_eq!(error.kind, Kind::Cancelled);
    assert!(mock.calls.lock().unwrap().is_empty());
    struct Late;
    impl HttpTransport for Late {
        fn send(
            &self,
            _: HttpRequest,
            cancel: &AtomicBool,
        ) -> Result<HttpResponse, TranslationError> {
            cancel.store(true, Ordering::Release);
            Ok(HttpResponse {
                status: 200,
                body: completion("1. A\n2. B").to_string().into_bytes(),
            })
        }
    }
    let cancel = AtomicBool::new(false);
    assert_eq!(
        ProviderRegistry::new(&Late, &Keys)
            .run_batch(
                &ProviderBatch {
                    request: &input,
                    cues: &input.cues
                },
                &cancel
            )
            .unwrap_err()
            .kind,
        Kind::Cancelled
    );
}

#[test]
fn native_context_analysis_sends_sample_previous_rules_and_feedback_without_drafts() {
    use cutsub_translation::{TranslationService, context::ContextRequest};
    for id in [ProviderId::OpenAi, ProviderId::GoogleAiStudio] {
        let mock = Mock::new(vec![(
            200,
            completion("<think>private reasoning</think>\n```text\nUse formal address.\n```"),
        )]);
        let mut r = request(id);
        r.cues = (0..301)
            .map(|i| InputCue {
                key: CueKey(format!("private-key-{i}")),
                source: format!("Source {i}"),
                draft: Some("private draft".into()),
                speaker: Some("SPEAKER_01".into()),
            })
            .collect();
        let mut input = ContextRequest::new(r);
        input.previous_rules = "OLD RULES".into();
        input.feedback = "Use formal speech".into();
        let registry = ProviderRegistry::new(&mock, &Keys);
        let output = TranslationService::new(&registry)
            .analyze(input, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(output.rules, "Use formal address.");
        assert_eq!((output.sampled_cues, output.total_cues), (200, 301));
        let calls = mock.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        let body: Value = serde_json::from_slice(&calls[0].body).unwrap();
        let source = body["messages"][1]["content"].as_str().unwrap();
        let system = body["messages"][0]["content"].as_str().unwrap();
        assert_eq!(body["model"], "fixture-model");
        assert_eq!(source.lines().count(), 200);
        assert!(source.starts_with("1. [SPEAKER_01]: Source 0\n"));
        assert!(source.ends_with("200. [SPEAKER_01]: Source 199"));
        assert!(system.contains(
            "PREVIOUS DRAFT OF CHARACTER PROFILES (TO BE REVISED):\n\"\"\"\nOLD RULES\n\"\"\""
        ));
        assert!(system.contains("CRITICAL USER CORRECTIONS & GUIDANCE (HIGHEST PRIORITY):"));
        assert!(system.contains("\"Use formal speech\""));
        let wire = String::from_utf8(calls[0].body.clone()).unwrap();
        assert!(!wire.contains("private draft") && !wire.contains("private-key-"));
    }
}

#[test]
fn native_context_rejects_incomplete_empty_and_unfinished_reasoning() {
    use cutsub_translation::context::{self, ContextRequest};
    let mut truncated = completion("Rules");
    truncated["choices"][0]["finish_reason"] = json!("length");
    for response in [
        truncated,
        completion("<think>unfinished"),
        completion("<think>only reasoning</think>"),
        completion("   "),
    ] {
        let mock = Mock::new(vec![(200, response)]);
        let registry = ProviderRegistry::new(&mock, &Keys);
        let error = context::analyze(
            &registry,
            ContextRequest::new(request(ProviderId::OpenAi)),
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert_eq!(error.kind, Kind::InvalidOutput);
    }
}

#[test]
fn native_context_local_ollama_preserves_inventory_and_cloud_guards() {
    use cutsub_translation::context::{self, ContextRequest};
    for cloud in [false, true] {
        let mut model = json!({"name":"fixture-model"});
        if cloud {
            model["remote_model"] = json!("cloud-model");
        }
        let mock = Mock::new(vec![
            (200, json!({"models":[model]})),
            (
                200,
                json!({"done":true,"done_reason":"stop","message":{"content":"Use polite speech."}}),
            ),
        ]);
        let mut r = request(ProviderId::Ollama);
        r.online_allowed = false;
        let registry = ProviderRegistry::new(&mock, &Keys);
        let result = context::analyze(&registry, ContextRequest::new(r), &AtomicBool::new(false));
        let calls = mock.calls.lock().unwrap();
        assert!(calls[0].url.ends_with("/api/tags"));
        if cloud {
            assert_eq!(result.unwrap_err().kind, Kind::Configuration);
            assert_eq!(calls.len(), 1);
        } else {
            assert_eq!(result.unwrap().rules, "Use polite speech.");
            assert_eq!(calls.len(), 2);
            assert!(calls[1].url.ends_with("/api/chat"));
        }
    }
}

#[test]
fn native_context_errors_are_sanitized_and_unsupported_providers_never_send() {
    use cutsub_translation::context::{self, ContextRequest};
    let mock = Mock::raw(vec![(401, "fake-private-key private subtitle".into())]);
    let registry = ProviderRegistry::new(&mock, &Keys);
    let error = context::analyze(
        &registry,
        ContextRequest::new(request(ProviderId::OpenAi)),
        &AtomicBool::new(false),
    )
    .unwrap_err();
    assert_eq!(error.kind, Kind::Authentication);
    assert!(!format!("{error:?}").contains("fake-private-key"));
    for id in [
        ProviderId::GoogleWeb,
        ProviderId::BingWeb,
        ProviderId::Remote,
        ProviderId::BrowserChatGpt,
    ] {
        let mock = Mock::default();
        let registry = ProviderRegistry::new(&mock, &Keys);
        let error = context::analyze(
            &registry,
            ContextRequest::new(request(id)),
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert_eq!(error.kind, Kind::Unavailable);
        assert!(mock.calls.lock().unwrap().is_empty());
    }
    let mock = Mock::default();
    let registry = ProviderRegistry::new(&mock, &Keys);
    let mut r = request(ProviderId::OpenAi);
    r.online_allowed = false;
    assert_eq!(
        context::analyze(&registry, ContextRequest::new(r), &AtomicBool::new(false))
            .unwrap_err()
            .kind,
        Kind::Configuration
    );
    assert!(mock.calls.lock().unwrap().is_empty());
}

#[test]
fn native_context_honors_configured_output_limit() {
    use cutsub_translation::context::{self, ContextRequest};
    let mock = Mock::new(vec![(200, completion("Polite speech."))]);
    let mut r = request(ProviderId::OpenAi);
    r.limits.max_output_tokens = 8;
    let registry = ProviderRegistry::new(&mock, &Keys);
    context::analyze(&registry, ContextRequest::new(r), &AtomicBool::new(false)).unwrap();
    let calls = mock.calls.lock().unwrap();
    let body: Value = serde_json::from_slice(&calls[0].body).unwrap();
    assert_eq!(body["max_tokens"], 8);
}

#[test]
fn native_context_refuses_over_budget_previous_rules_and_feedback_before_http() {
    use cutsub_translation::context::{self, ContextRequest};
    for prior in [false, true] {
        let mock = Mock::new(vec![(200, completion("Rules"))]);
        let registry = ProviderRegistry::new(&mock, &Keys);
        let mut r = request(ProviderId::OpenAi);
        r.limits.context_tokens = 500;
        let mut input = ContextRequest::new(r);
        if prior {
            input.previous_rules = "漢".repeat(600);
        } else {
            input.feedback = "漢".repeat(600);
        }
        let error = context::analyze(&registry, input, &AtomicBool::new(false)).unwrap_err();
        assert_eq!(error.kind, Kind::Configuration);
        assert!(mock.calls.lock().unwrap().is_empty());
    }
}

#[test]
fn remote_sequential_rewrite_does_not_inject_unsupported_ledger_context() {
    use cutsub_translation::TranslationService;
    let mock = Mock::new(vec![
        (
            200,
            json!({"ok":true,"segments":[{"start":0,"end":1,"text":"Revised A"}]}),
        ),
        (
            200,
            json!({"ok":true,"segments":[{"start":0,"end":1,"text":"Revised B"}]}),
        ),
    ]);
    let registry = ProviderRegistry::new(&mock, &Keys);
    let mut r = request(ProviderId::Remote);
    r.mode = TranslationMode::Rewrite;
    r.context.auto_analyze = false;
    r.context.approved_rules = Some(String::new());
    r.limits.max_segments = 1;
    for cue in &mut r.cues {
        cue.draft = Some("Original draft".into());
    }
    let output = TranslationService::new(&registry)
        .run(r, &AtomicBool::new(false), &|_| {})
        .unwrap();
    assert_eq!(
        output
            .cues
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>(),
        ["Revised A", "Revised B"]
    );
    assert!(output.cues.iter().all(|c| c.rewritten && !c.retained_draft));
    assert_eq!(mock.calls.lock().unwrap().len(), 2);
}
