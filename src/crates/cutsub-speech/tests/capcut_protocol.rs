use cutsub_speech::capcut::{
    Client, HttpRequest, HttpResponse, Settings, Transport, TtsRequest, signing,
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, atomic::AtomicBool};

struct Replies(Mutex<Vec<Value>>);
impl Transport for Replies {
    fn send(&self, request: HttpRequest, _cancel: Arc<AtomicBool>) -> Result<HttpResponse, String> {
        assert!(!request.url.contains("CapCap"));
        Ok(HttpResponse {
            status: 200,
            body: serde_json::to_vec(&self.0.lock().unwrap().remove(0)).unwrap(),
        })
    }
}
#[test]
fn api_errors_and_task_identity_are_checked() {
    let transport = Arc::new(Replies(Mutex::new(vec![
        json!({"ret":401,"errmsg":"secret token=private"}),
        json!({"ret":0,"data":[]}),
    ])));
    let client = Client::with_transport(
        &Settings::default(),
        false,
        transport,
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();
    let error = client
        .post("/test", &json!({}), true)
        .unwrap_err()
        .to_string();
    assert!(!error.contains("private"));
    assert!(client.post("/test", &json!({}), true).is_err());
    assert!(
        Client::task(
            &json!({"data":{"tasks":[{"id":"other","status":"done"}]}}),
            "wanted"
        )
        .is_err()
    );
    assert!(Client::payload(&json!({"status":"failed"})).is_err());
}

#[test]
fn api_rejections_preserve_only_numeric_service_codes() {
    for ret in [json!(401), json!("401"), json!("000401")] {
        let transport = Arc::new(Replies(Mutex::new(vec![json!({
            "ret": ret,
            "errmsg": "secret token=private",
            "data": {"token": "private"}
        })])));
        let client = Client::with_transport(
            &Settings::default(),
            false,
            transport,
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let error = client
            .post("/test", &json!({}), true)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("code 401"),
            "numeric rejection code was lost: {error}"
        );
        assert!(!error.contains("000401"));
        assert!(!error.contains("private") && !error.contains("token="));
    }
    for ret in [
        json!("401 secret token=private"),
        json!({"token": "private"}),
        json!(401.5),
    ] {
        let transport = Arc::new(Replies(Mutex::new(vec![json!({
            "ret": ret,
            "errmsg": "secret token=private"
        })])));
        let client = Client::with_transport(
            &Settings::default(),
            false,
            transport,
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let error = client
            .post("/test", &json!({}), true)
            .unwrap_err()
            .to_string();
        assert!(error.contains("rejected"));
        assert!(!error.contains("401"));
        assert!(!error.contains("private") && !error.contains("token="));
    }
}

#[test]
fn tts_rejections_identify_create_or_query_without_leaking_task_data() {
    let root = tempfile::tempdir().unwrap();
    let project = cutsub_host::projects::create(
        root.path().to_str().unwrap(),
        "speech diagnostics",
        640,
        480,
        30,
        1,
        [0, 0, 0, 255],
    )
    .unwrap();
    for (stage, replies) in [
        (
            "create",
            vec![json!({"ret":401,"errmsg":"secret token=private"})],
        ),
        (
            "query",
            vec![
                json!({"ret":0,"data":{"tasks":[{"id":"private-job","token":"private-token"}]}}),
                json!({"ret":"429","errmsg":"secret token=private"}),
            ],
        ),
    ] {
        let client = Client::with_transport(
            &Settings::default(),
            false,
            Arc::new(Replies(Mutex::new(replies))),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let error = client
            .synthesize(
                &TtsRequest {
                    texts: vec!["Xin chào".into()],
                    voice_id: "capcut:vi_female_huong".into(),
                    speed: 1.0,
                    project: project.path.clone(),
                },
                &mut |_| {},
            )
            .unwrap_err()
            .to_string();
        assert!(error.contains(stage), "TTS request stage was lost: {error}");
        assert!(!error.contains("private") && !error.contains("token="));
        assert!(!error.contains("https://"));
        assert_eq!(
            std::fs::read_dir(std::path::Path::new(&project.path).join("audio"))
                .unwrap()
                .count(),
            0,
        );
    }
}
#[test]
fn captured_python_signatures_match_rust() {
    let reference: Value =
        serde_json::from_str(include_str!("fixtures/capcut/signing.json")).unwrap();
    assert_eq!(
        signing::md5_hex(reference["compact"].as_str().unwrap().as_bytes()),
        reference["stub"]
    );
    assert_eq!(
        signing::canonical_query(reference["vod_url"].as_str().unwrap()).unwrap(),
        reference["canonical"]
    );
    assert_eq!(
        signing::vod_authorization(
            "POST",
            reference["vod_url"].as_str().unwrap(),
            reference["compact"].as_str().unwrap().as_bytes(),
            "test-access",
            "test-secret",
            "test-token",
            "20261130T000000Z"
        )
        .unwrap(),
        reference["vod_authorization"]
    );
}

#[test]
fn empty_primary_status_does_not_hide_a_processing_or_completed_alias() {
    assert_eq!(
        Client::status(&json!({"status":"  ","task_status":"processing"})),
        "processing"
    );
    assert_eq!(
        Client::status(&json!({"status":"","task_status":"COMPLETED"})),
        "completed"
    );
}
