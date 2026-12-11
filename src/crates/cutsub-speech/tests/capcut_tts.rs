use cutsub_speech::capcut::{Client, TtsRequest};
use serde_json::json;
#[test]
fn punctuation_only_text_is_refused_before_starting_a_cloud_task() {
    for text in ["…", "—!?", "\n . , \t"] {
        let request = TtsRequest {
            texts: vec![text.into()],
            voice_id: "capcut:BV421_vivn_streaming".into(),
            speed: 1.0,
            project: "unused".into(),
        };
        assert!(
            request.validate().is_err(),
            "punctuation is not speakable text"
        );
    }
    for text in ["12345", "Xin chào.", "你好。"] {
        assert!(
            TtsRequest {
                texts: vec![text.into()],
                voice_id: "capcut:BV421_vivn_streaming".into(),
                speed: 1.0,
                project: "unused".into(),
            }
            .validate()
            .is_ok(),
            "language compatibility belongs to the chosen service voice"
        );
    }
}

#[test]
fn invalid_text_failure_explains_voice_language_without_echoing_server_content() {
    for code in [json!(40402002), json!("40402002")] {
        let error = Client::payload(&json!({
            "status":"failed", "err_code":code,
            "err_msg":"TTSInvalidText secret token=private", "payload":{}
        }))
        .unwrap_err()
        .to_string();
        assert!(error.contains("40402002"));
        assert!(error.contains("voice") && error.contains("language"));
        assert!(!error.contains("private") && !error.contains("token="));
    }
}

#[test]
fn terminal_failure_keeps_a_numeric_service_code_but_no_remote_message() {
    let error = Client::payload(&json!({
        "status":"failed", "error_code":500123,
        "err_msg":"secret token=private", "payload":{}
    }))
    .unwrap_err()
    .to_string();
    assert!(error.contains("500123"));
    assert!(!error.contains("private") && !error.contains("token="));
}

#[test]
fn tts_rejects_invalid_input_before_network() {
    for speed in [0.0, 0.49, 2.01, f32::NAN] {
        assert!(
            TtsRequest {
                texts: vec!["xin chào".into()],
                voice_id: "capcut:BV421_vivn_streaming".into(),
                speed,
                project: "unused".into()
            }
            .validate()
            .is_err()
        );
    }
    let mut request = TtsRequest {
        texts: vec!["xin & <chào>".into()],
        voice_id: "capcut:BV421_vivn_streaming".into(),
        speed: 1.0,
        project: "unused".into(),
    };
    assert!(request.validate().is_ok());
    request.voice_id = "unknown".into();
    assert!(request.validate().is_err());
    assert!(Client::payload(&json!({"payload":"invalid"})).is_err());
}
