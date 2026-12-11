//! Full provider workflows with synthetic server replies and linked media conversion.
use cutsub_speech::capcut::{Client, HttpRequest, HttpResponse, Settings, Transport, TtsRequest};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, atomic::AtomicBool};

struct Script {
    replies: Mutex<VecDeque<HttpResponse>>,
    calls: Mutex<Vec<HttpRequest>>,
}
impl Script {
    fn new(values: Vec<Value>) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(
                values
                    .into_iter()
                    .map(|v| HttpResponse {
                        status: 200,
                        body: serde_json::to_vec(&v).unwrap(),
                    })
                    .collect(),
            ),
            calls: Mutex::new(Vec::new()),
        })
    }
}
impl Transport for Script {
    fn send(&self, request: HttpRequest, _: Arc<AtomicBool>) -> Result<HttpResponse, String> {
        self.calls.lock().unwrap().push(request);
        self.replies
            .lock()
            .unwrap()
            .pop_front()
            .ok_or("Unexpected network request".into())
    }
}
fn wav() -> Vec<u8> {
    let samples = 16000u32;
    let data = samples * 2;
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&16000u32.to_le_bytes());
    out.extend_from_slice(&32000u32.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    for i in 0..samples {
        let sample = ((i as f64 * 0.09).sin() * 8000.0) as i16;
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}
fn task_created() -> Value {
    json!({"ret":0,"data":{"bind_id":"binding","tasks":[{"id":"job","token":"synthetic-token"}]}})
}
fn tts_request(project: String) -> TtsRequest {
    TtsRequest {
        texts: vec!["Xin & <chào>".into()],
        voice_id: "capcut:BV421_vivn_streaming".into(),
        speed: 1.0,
        project,
    }
}

#[test]
fn tts_preserves_bind_id_and_writes_real_mono_wav() {
    let root = tempfile::tempdir().unwrap();
    let project = cutsub_host::projects::create(
        root.path().to_str().unwrap(),
        "speech",
        640,
        480,
        30,
        1,
        [0, 0, 0, 255],
    )
    .unwrap();
    let script = Script::new(vec![
        task_created(),
        json!({"data":{"tasks":[{"id":"job","status":"done","payload":{"audio_subtitles":[{"speech_url":"https://audio.example.test/result"}]}}]}}),
    ]);
    script.replies.lock().unwrap().push_back(HttpResponse {
        status: 200,
        body: wav(),
    });
    let client = Client::with_transport(
        &Settings::default(),
        false,
        script.clone(),
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();
    let result = client
        .synthesize(&tts_request(project.path), &mut |_| {})
        .unwrap();
    assert_eq!(result.len(), 1);
    assert!((result[0].duration - 1.0).abs() < 0.01);
    let bytes = std::fs::read(&result[0].path).unwrap();
    assert_eq!(u16::from_le_bytes([bytes[22], bytes[23]]), 1);
    assert_eq!(u32::from_le_bytes(bytes[24..28].try_into().unwrap()), 16000);
    let calls = script.calls.lock().unwrap();
    let query: Value = serde_json::from_slice(&calls[1].body).unwrap();
    assert_eq!(query["tasks"][0]["bind_id"], "binding");
    assert_eq!(query["tasks"][0]["id"], "job");
    let created: Value = serde_json::from_slice(&calls[0].body).unwrap();
    let payload: Value =
        serde_json::from_str(created["tasks"][0]["payload"].as_str().unwrap()).unwrap();
    assert!(
        payload["ssml"]
            .as_str()
            .unwrap()
            .contains("Xin &amp; &lt;chào&gt;")
    );
}
#[test]
fn partial_tts_and_wrong_tasks_never_download_or_succeed() {
    for task in [
        json!({"id":"job","status":"done","payload":{"audio_subtitles":[]}}),
        json!({"id":"other","status":"done","payload":{"audio_subtitles":[{"speech_url":"https://audio.example.test"}]}}),
        json!({"id":"job","status":"failed"}),
    ] {
        let root = tempfile::tempdir().unwrap();
        let project = cutsub_host::projects::create(
            root.path().to_str().unwrap(),
            "speech",
            640,
            480,
            30,
            1,
            [0, 0, 0, 255],
        )
        .unwrap();
        let script = Script::new(vec![task_created(), json!({"data":{"tasks":[task]}})]);
        let client = Client::with_transport(
            &Settings::default(),
            false,
            script.clone(),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        assert!(
            client
                .synthesize(&tts_request(project.path), &mut |_| {})
                .is_err()
        );
        assert_eq!(script.calls.lock().unwrap().len(), 2);
    }
}
#[test]
fn cancelled_tts_never_submits() {
    let script = Script::new(vec![]);
    let flag = Arc::new(AtomicBool::new(true));
    let client = Client::with_transport(&Settings::default(), false, script.clone(), flag).unwrap();
    assert!(matches!(
        client.synthesize(&tts_request("unused".into()), &mut |_| {}),
        Err(cutsub_core::Halt::Cancelled)
    ));
    assert!(script.calls.lock().unwrap().is_empty());
}

#[test]
fn common_stt_uploads_commits_and_keeps_source_relative_words() {
    let root = tempfile::tempdir().unwrap();
    let input = root.path().join("source.wav");
    std::fs::write(&input, wav()).unwrap();
    let script = Script::new(vec![
        json!({"data":{"access_key_id":"synthetic","secret_access_key":"synthetic","session_token":"synthetic","domain":"vod.example.test","space_name":"speech"}}),
        json!({"Result":{"InnerUploadAddress":{"UploadNodes":[{"StoreInfos":[{"StoreUri":"uri","Auth":"synthetic","UploadID":"upload"}],"UploadHost":"upload.example.test","SessionKey":"session"}]}}}),
        json!({}),
        json!({}),
        json!({"Result":{"Results":[{"Vid":"vid","VideoMeta":{"Md5":"checksum"}}]}}),
        task_created(),
        json!({"data":{"tasks":[{"id":"job","status":"completed","payload":{"utterances":[{"start_time":100,"end_time":900,"text":"xin chào","words":[{"start_time":100,"end_time":900,"text":"chào"}]}]}}]}}),
    ]);
    let client = Client::with_transport(
        &Settings::default(),
        false,
        script.clone(),
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();
    let result = client
        .transcribe(
            &Settings::default(),
            &cutsub_speech::transcribe::TranscribeRequest {
                path: input.to_string_lossy().into_owned(),
                audio_stream: None,
                source_start: 0.0,
                window: 1.0,
                model_id: String::new(),
                language: Some("vi".into()),
            },
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(result.segments[0].start, 0.1);
    assert_eq!(result.segments[0].words[0].end, 0.9);
    let calls = script.calls.lock().unwrap();
    assert!(calls[4].url.contains("CommitUploadInner"));
    let create: Value = serde_json::from_slice(&calls[5].body).unwrap();
    let payload: Value =
        serde_json::from_str(create["tasks"][0]["payload"].as_str().unwrap()).unwrap();
    assert_eq!(payload["cap_json"]["language"], "vi-VN");
    assert_eq!(payload["cap_json"]["audio"], "vid");
    assert_eq!(payload["cap_json"]["md5"], "checksum");
    assert_eq!(payload["cap_json"]["use_translation"], false);
}

#[test]
fn direct_stt_rejects_another_tasks_transcript() {
    let root = tempfile::tempdir().unwrap();
    let input = root.path().join("source.wav");
    std::fs::write(&input, wav()).unwrap();
    let script = Script::new(vec![
        json!({"data":{"access_key_id":"synthetic","secret_access_key":"synthetic","session_token":"synthetic"}}),
        json!({"Result":{"InnerUploadAddress":{"UploadNodes":[{"StoreInfos":[{"StoreUri":"uri","Auth":"synthetic","UploadID":"upload"}],"UploadHost":"upload.example.test","SessionKey":"session"}]}}}),
        json!({}),
        json!({}),
        json!({"data":{"id":"submitted"}}),
        json!({"data":{"id":"other","status":"done","utterances":[{"start_time":100,"end_time":900,"text":"wrong task"}]}}),
    ]);
    let client = Client::with_transport(
        &Settings::default(),
        true,
        script.clone(),
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();
    let result = client.transcribe(
        &Settings::default(),
        &cutsub_speech::transcribe::TranscribeRequest {
            path: input.to_string_lossy().into_owned(),
            audio_stream: None,
            source_start: 0.0,
            window: 1.0,
            model_id: String::new(),
            language: Some("zh".into()),
        },
        &mut |_| {},
    );
    assert!(
        result.is_err(),
        "another cloud task's words must never become captions"
    );
}

#[test]
fn tts_rejects_a_mismatched_binding_before_downloading_audio() {
    let root = tempfile::tempdir().unwrap();
    let project = cutsub_host::projects::create(
        root.path().to_str().unwrap(),
        "speech",
        640,
        480,
        30,
        1,
        [0, 0, 0, 255],
    )
    .unwrap();
    let script = Script::new(vec![
        task_created(),
        json!({"data":{"tasks":[{"id":"job","bind_id":"other-binding","status":"done","payload":{"audio_subtitles":[{"speech_url":"https://audio.example.test/result"}]}}]}}),
    ]);
    script.replies.lock().unwrap().push_back(HttpResponse {
        status: 200,
        body: wav(),
    });
    let client = Client::with_transport(
        &Settings::default(),
        false,
        script.clone(),
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();
    assert!(
        client
            .synthesize(&tts_request(project.path), &mut |_| {})
            .is_err()
    );
    assert_eq!(script.calls.lock().unwrap().len(), 2);
}

#[test]
fn a_missing_server_binding_is_queried_as_empty() {
    let root = tempfile::tempdir().unwrap();
    let project = cutsub_host::projects::create(
        root.path().to_str().unwrap(),
        "speech",
        640,
        480,
        30,
        1,
        [0, 0, 0, 255],
    )
    .unwrap();
    let script = Script::new(vec![
        json!({"data":{"tasks":[{"id":"job","token":"synthetic"}]}}),
        json!({"data":{"tasks":[{"id":"job","bind_id":"assigned-by-server","status":"done","payload":{"audio_subtitles":[{"speech_url":"https://audio.example.test/result"}]}}]}}),
    ]);
    script.replies.lock().unwrap().push_back(HttpResponse {
        status: 200,
        body: wav(),
    });
    let client = Client::with_transport(
        &Settings::default(),
        false,
        script.clone(),
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();
    client
        .synthesize(&tts_request(project.path), &mut |_| {})
        .unwrap();
    let calls = script.calls.lock().unwrap();
    let query: Value = serde_json::from_slice(&calls[1].body).unwrap();
    assert_eq!(query["tasks"][0]["bind_id"], "");
}

#[test]
fn a_late_server_binding_must_remain_stable_on_subsequent_polls() {
    let root = tempfile::tempdir().unwrap();
    let project = cutsub_host::projects::create(
        root.path().to_str().unwrap(),
        "speech",
        640,
        480,
        30,
        1,
        [0, 0, 0, 255],
    )
    .unwrap();
    let script = Script::new(vec![
        json!({"data":{"tasks":[{"id":"job","token":"synthetic"}]}}),
        json!({"data":{"tasks":[{"id":"job","bind_id":"first-binding","status":"processing"}]}}),
        json!({"data":{"tasks":[{"id":"job","bind_id":"different-binding","status":"done","payload":{"audio_subtitles":[{"speech_url":"https://audio.example.test/result"}]}}]}}),
    ]);
    let client = Client::with_transport(
        &Settings::default(),
        false,
        script.clone(),
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();
    assert!(
        client
            .synthesize(&tts_request(project.path), &mut |_| {})
            .is_err()
    );
    assert_eq!(
        script.calls.lock().unwrap().len(),
        3,
        "accept the first late binding, then reject a changed one without downloading"
    );
}
