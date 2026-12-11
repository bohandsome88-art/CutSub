//! Cancelling work while it waits in the editor's background queue must prevent submission.
use cutsub_core::Halt;
use cutsub_speech::capcut::{Service, Settings, TtsRequest};

fn request() -> TtsRequest {
    TtsRequest {
        texts: vec!["Synthetic queued narration".into()],
        voice_id: "capcut:BV421_vivn_streaming".into(),
        speed: 1.0,
        project: "unused".into(),
    }
}

#[test]
fn cancelling_queued_speech_prevents_worker_launch() {
    let service = Service::default();
    let queued = service
        .prepare_synthesize(&Settings::default(), &request())
        .unwrap();
    service.cancel_tts();
    assert!(matches!(queued.run(|_| {}), Err(Halt::Cancelled)));
    assert!(
        service
            .prepare_synthesize(&Settings::default(), &request())
            .is_ok()
    );
}

#[test]
fn cancelling_queued_transcription_prevents_worker_launch() {
    let service = Service::default();
    let request = cutsub_speech::transcribe::TranscribeRequest {
        path: "unused".into(),
        audio_stream: None,
        source_start: 0.0,
        window: 1.0,
        model_id: String::new(),
        language: Some("vi".into()),
    };
    let queued = service
        .prepare_transcribe(&Settings::default(), &request)
        .unwrap();
    service.cancel_stt();
    assert!(matches!(queued.run(|_| {}), Err(Halt::Cancelled)));
}

#[test]
fn queued_jobs_hold_independent_slots_and_release_on_drop() {
    let service = Service::default();
    let first = service
        .prepare_synthesize(&Settings::default(), &request())
        .unwrap();
    assert!(
        service
            .prepare_synthesize(&Settings::default(), &request())
            .is_err()
    );
    let stt = cutsub_speech::transcribe::TranscribeRequest {
        path: "unused".into(),
        audio_stream: None,
        source_start: 0.0,
        window: 1.0,
        model_id: String::new(),
        language: Some("vi".into()),
    };
    let second = service
        .prepare_transcribe(&Settings::default(), &stt)
        .unwrap();
    service.cancel_stt();
    assert!(matches!(second.run(|_| {}), Err(Halt::Cancelled)));
    drop(first);
    assert!(
        service
            .prepare_synthesize(&Settings::default(), &request())
            .is_ok()
    );
}
