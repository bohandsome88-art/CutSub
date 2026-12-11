use cutsub_core::Halt;
use cutsub_speech::capcut::stt_contract::{chunk_plan, deadline, merge_utterances};
use cutsub_speech::capcut::{Client, HttpRequest, HttpResponse, Settings, Transcript, Transport};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
#[test]
fn bounded_chunks_and_offsets() {
    let plan = chunk_plan(1201.0, 600.0, 2.0);
    assert_eq!(plan, vec![(0.0, 600.0), (598.0, 600.0), (1196.0, 5.0)]);
    assert_eq!(deadline(300.0), 450.0);
    let result=merge_utterances(vec![(2.0,vec![json!({"start_time":1000,"end_time":2000,"text":"Tiếng Việt","words":[{"start_time":1000,"end_time":2000,"text":"Việt"}]})])],10.0).unwrap();
    assert_eq!(result.segments[0].start, 3.0);
    assert_eq!(result.segments[0].words[0].start, 3.0);
    assert_eq!(result.segments[0].end, 4.0);
}

#[test]
fn overlap_replaces_fragments_and_removes_repeated_boundary_words() {
    let result = merge_utterances(
        vec![
            (
                0.0,
                vec![json!({"start_time":0,"end_time":2000,"text":"xin chào các bạn"})],
            ),
            (
                0.0,
                vec![json!({"start_time":1500,"end_time":3000,"text":"các bạn hôm nay"})],
            ),
        ],
        4.0,
    )
    .unwrap();
    assert_eq!(result.segments[0].text, "xin chào");
    assert_eq!(result.segments[1].text, "các bạn hôm nay");
    assert!(result.segments[0].end <= result.segments[1].start);
    let result=merge_utterances(vec![(0.0,vec![json!({"start_time":0,"end_time":2000,"text":"xin chào bạn","words":[{"text":"cũ","start_time":0,"end_time":500}]})]),(0.0,vec![json!({"start_time":100,"end_time":2200,"text":"xin chào các bạn","words":[{"text":"mới","start_time":100,"end_time":500}]})])],3.0).unwrap();
    assert_eq!(result.segments.len(), 1);
    assert_eq!(result.segments[0].text, "xin chào các bạn");
    assert_eq!(result.segments[0].words[0].text, "mới");
}

#[test]
fn repeated_words_between_utterances_in_same_chunk_are_preserved() {
    let result = merge_utterances(
        vec![(
            0.0,
            vec![
                json!({"start_time":0,"end_time":2000,"text":"That sounds good"}),
                json!({"start_time":2100,"end_time":3000,"text":"Good morning"}),
            ],
        )],
        4.0,
    )
    .unwrap();

    assert_eq!(result.segments.len(), 2);
    assert_eq!(result.segments[0].text, "That sounds good");
    assert_eq!(result.segments[1].text, "Good morning");
}

#[test]
fn overlapping_utterances_in_same_chunk_keep_their_text() {
    for (first, second) in [
        ("good morning", "good morning"),
        ("good morning", "good morning everyone"),
        ("good morning everyone", "good morning everybody"),
        ("That sounds good", "Good morning"),
    ] {
        let result = merge_utterances(
            vec![(
                0.0,
                vec![
                    json!({"start_time":0,"end_time":2000,"text":first}),
                    json!({"start_time":1500,"end_time":3000,"text":second}),
                ],
            )],
            4.0,
        )
        .unwrap();
        assert_eq!(result.segments.len(), 2, "{first} / {second}");
        assert_eq!(result.segments[0].text, first);
        assert_eq!(result.segments[1].text, second);
    }
}

#[test]
fn nonoverlapping_utterances_from_different_chunks_keep_repeated_words() {
    let result = merge_utterances(
        vec![
            (
                0.0,
                vec![json!({"start_time":0,"end_time":2000,"text":"That sounds good"})],
            ),
            (
                2.1,
                vec![json!({"start_time":0,"end_time":900,"text":"Good morning"})],
            ),
        ],
        4.0,
    )
    .unwrap();
    assert_eq!(result.segments[0].text, "That sounds good");
    assert_eq!(result.segments[1].text, "Good morning");
}

#[test]
fn same_chunk_provenance_survives_cross_chunk_replacement() {
    let result = merge_utterances(
        vec![
            (
                0.0,
                vec![
                    json!({"start_time":0,"end_time":2000,"text":"good morning"}),
                    json!({"start_time":1500,"end_time":3000,"text":"good morning everybody"}),
                ],
            ),
            (
                0.1,
                vec![json!({"start_time":0,"end_time":2100,"text":"good morning everyone"})],
            ),
        ],
        4.0,
    )
    .unwrap();
    assert_eq!(result.segments.len(), 2);
    assert_eq!(result.segments[0].text, "good morning everyone");
    assert_eq!(result.segments[1].text, "good morning everybody");
}

#[test]
fn boundary_trim_counts_unicode_letters_instead_of_raw_text_positions() {
    let result=merge_utterances(vec![
        (0.0,vec![json!({"start_time":0,"end_time":2000,"text":"Xin chào, các bạn!","words":[{"text":"Xin","start_time":0,"end_time":400},{"text":"chào","start_time":400,"end_time":1000},{"text":"các bạn","start_time":1500,"end_time":2000}]})]),
        (1.5,vec![json!({"start_time":0,"end_time":1500,"text":"các bạn hôm nay"})]),
    ],4.0).unwrap();
    assert_eq!(result.segments[0].text, "Xin chào");
    assert_eq!(
        result.segments[0]
            .words
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>(),
        vec!["Xin", "chào"]
    );
    assert_eq!(result.segments[0].end, 1.5);
    assert_eq!(result.segments[1].start, 1.5);
}

struct SttScript {
    replies: Mutex<VecDeque<HttpResponse>>,
    calls: Mutex<Vec<String>>,
    cancel_on_error: bool,
}

impl Transport for SttScript {
    fn send(&self, request: HttpRequest, cancel: Arc<AtomicBool>) -> Result<HttpResponse, String> {
        self.calls.lock().unwrap().push(request.url);
        let response = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .ok_or("Unexpected STT request")?;
        if self.cancel_on_error && response.status != 200 {
            cancel.store(true, Ordering::Relaxed);
        }
        Ok(response)
    }
}

fn response(value: Value) -> HttpResponse {
    HttpResponse {
        status: 200,
        body: serde_json::to_vec(&value).unwrap(),
    }
}

fn http_error(status: u16) -> HttpResponse {
    HttpResponse {
        status,
        body: vec![],
    }
}

fn created() -> HttpResponse {
    response(json!({"data":{"tasks":[{"id":"job","token":"synthetic-token","bind_id":"binding"}]}}))
}

fn recognized() -> HttpResponse {
    response(
        json!({"data":{"tasks":[{"id":"job","status":"completed","payload":{"utterances":[{"start_time":100,"end_time":900,"text":"xin chào"}]}}]}}),
    )
}

fn run_stt(
    recognition: Vec<HttpResponse>,
    cancel_on_error: bool,
) -> (Result<Transcript, Halt>, Vec<String>) {
    let root = tempfile::tempdir().unwrap();
    let input = root.path().join("source.wav");
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&32036u32.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&16000u32.to_le_bytes());
    wav.extend_from_slice(&32000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&32000u32.to_le_bytes());
    wav.resize(32044, 0);
    std::fs::write(&input, wav).unwrap();
    let mut replies = vec![
        response(
            json!({"data":{"access_key_id":"synthetic","secret_access_key":"synthetic","session_token":"synthetic","domain":"vod.example.test","space_name":"speech"}}),
        ),
        response(
            json!({"Result":{"InnerUploadAddress":{"UploadNodes":[{"StoreInfos":[{"StoreUri":"uri","Auth":"synthetic","UploadID":"upload"}],"UploadHost":"upload.example.test","SessionKey":"session"}]}}}),
        ),
        response(json!({})),
        response(json!({})),
        response(json!({"Result":{"Results":[{"Vid":"vid","VideoMeta":{"Md5":"checksum"}}]}})),
    ];
    replies.extend(recognition);
    let script = Arc::new(SttScript {
        replies: Mutex::new(replies.into()),
        calls: Mutex::new(Vec::new()),
        cancel_on_error,
    });
    let settings = Settings::default();
    let client = Client::with_transport(
        &settings,
        false,
        script.clone(),
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();
    let result = client.transcribe(
        &settings,
        &cutsub_speech::transcribe::TranscribeRequest {
            path: input.to_string_lossy().into_owned(),
            audio_stream: None,
            source_start: 0.0,
            window: 1.0,
            model_id: String::new(),
            language: Some("vi".into()),
        },
        &mut |_| {},
    );
    let calls = script.calls.lock().unwrap().clone();
    (result, calls)
}

#[test]
fn wrapped_transient_http_errors_retry_once() {
    for status in [408, 429, 500, 501, 503, 599] {
        for during_query in [false, true] {
            let mut replies = Vec::new();
            if during_query {
                replies.push(created());
            }
            replies.extend([http_error(status), created(), recognized()]);
            let (result, calls) = run_stt(replies, false);
            let transcript = result
                .unwrap_or_else(|error| panic!("HTTP {status}, query={during_query}: {error}"));
            assert_eq!(transcript.segments[0].text, "xin chào");
            assert_eq!(
                calls
                    .iter()
                    .filter(|url| url.contains("/common_task/new?"))
                    .count(),
                2
            );
            assert_eq!(
                calls
                    .iter()
                    .filter(|url| url.contains("/common_task/query?"))
                    .count(),
                if during_query { 2 } else { 1 }
            );
        }
    }
}

#[test]
fn wrapped_transient_http_error_stops_after_second_failure() {
    let (result, calls) = run_stt(vec![http_error(503), http_error(503)], false);
    assert!(
        matches!(result, Err(Halt::Failed(message)) if message == "CapCut create: CapCut HTTP 503")
    );
    assert_eq!(calls.len(), 7);
}

#[test]
fn terminal_stt_failures_are_not_retried() {
    for status in [400, 401, 403, 404] {
        let (result, calls) = run_stt(vec![http_error(status)], false);
        assert!(
            matches!(result, Err(Halt::Failed(message)) if message == format!("CapCut create: CapCut HTTP {status}"))
        );
        assert_eq!(calls.len(), 6);
    }
    let (result, calls) = run_stt(
        vec![
            created(),
            response(json!({"data":{"tasks":[{"id":"job","status":"expired"}]}})),
        ],
        false,
    );
    assert!(matches!(result, Err(Halt::Failed(message)) if message.contains("task failed")));
    assert_eq!(calls.len(), 7);
}

#[test]
fn cancelled_stt_request_is_not_retried() {
    let (result, calls) = run_stt(vec![http_error(503)], true);
    assert!(matches!(result, Err(Halt::Cancelled)));
    assert_eq!(calls.len(), 6);
}
