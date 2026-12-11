//! Opt-in synthetic cloud smoke tests; never run with the ordinary offline suite.
use cutsub_speech::capcut::{Client, Settings, TtsRequest};
use std::sync::{Arc, atomic::AtomicBool};

#[test]
#[ignore = "calls CapCut cloud with synthetic text"]
fn web_tts_then_vietnamese_stt() {
    let root = tempfile::tempdir().unwrap();
    let project = cutsub_host::projects::create(
        root.path().to_str().unwrap(),
        "CapCut smoke",
        1280,
        720,
        30,
        1,
        [0, 0, 0, 255],
    )
    .unwrap();
    let settings = Settings::default();
    let cancel = Arc::new(AtomicBool::new(false));
    let client = Client::new(&settings, false, Arc::clone(&cancel)).unwrap();
    let request = TtsRequest {
        texts: vec!["Xin chào. Đây là kiểm tra giọng nói của CutSub.".into()],
        voice_id: "capcut:BV421_vivn_streaming".into(),
        speed: 1.0,
        project: project.path.clone(),
    };
    let output = client
        .synthesize(&request, &mut |p| {
            eprintln!("TTS {} {}/{}", p.stage, p.completed, p.total)
        })
        .unwrap();
    assert_eq!(output.len(), 1);
    assert!(output[0].duration > 0.1);
    let file = std::fs::read(&output[0].path).unwrap();
    assert_eq!(&file[..4], b"RIFF");
    let transcript = client
        .transcribe(
            &settings,
            &cutsub_speech::transcribe::TranscribeRequest {
                path: output[0].path.clone(),
                audio_stream: None,
                source_start: 0.0,
                window: output[0].duration,
                model_id: String::new(),
                language: Some("vi".into()),
            },
            &mut |p| eprintln!("STT {} {}/{}", p.stage, p.completed, p.total),
        )
        .unwrap();
    assert!(!transcript.segments.is_empty());
    assert!(
        transcript
            .segments
            .iter()
            .all(|s| s.start >= 0.0 && s.end <= output[0].duration + 0.01)
    );
    eprintln!(
        "Web smoke: {} seconds, {} segments, {} words",
        output[0].duration,
        transcript.segments.len(),
        transcript
            .segments
            .iter()
            .map(|s| s.words.len())
            .sum::<usize>()
    );
}

fn assert_playable_audio(output: &[cutsub_speech::capcut::Audio], expected: usize) {
    assert_eq!(output.len(), expected);
    for item in output {
        assert!(item.duration > 0.1);
        assert_eq!(&std::fs::read(&item.path).unwrap()[..4], b"RIFF");
    }
}

#[test]
#[ignore = "repeated CapCut Web requests with synthetic, language-matched subtitles"]
fn repeated_web_tts_with_selected_subtitles() {
    let root = tempfile::tempdir().unwrap();
    let project = cutsub_host::projects::create(
        root.path().to_str().unwrap(),
        "TTS stability",
        640,
        360,
        30,
        1,
        [0, 0, 0, 255],
    )
    .unwrap();
    for run in 0..6 {
        let client = Client::new(
            &Settings {
                tts_batch_size: 1 + run % 2,
                tts_workers: 2,
                ..Settings::default()
            },
            false,
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let chinese = run % 3 == 2;
        let texts = if chinese {
            vec!["你好，欢迎使用语音合成。".into()]
        } else if run % 3 == 0 {
            vec!["Xin chào. Đây là kiểm tra giọng nói của CutSub.".into()]
        } else {
            vec![
                "Xin chào bạn.".into(),
                "Đây là câu thứ hai.".into(),
                "Hẹn gặp lại.".into(),
            ]
        };
        let request = TtsRequest {
            texts,
            voice_id: if chinese {
                "capcut:zh_female_xiaonan_lv_clone2"
            } else {
                "capcut:BV421_vivn_streaming"
            }
            .into(),
            speed: 1.0,
            project: project.path.clone(),
        };
        let output = client.synthesize(&request, &mut |_| {}).unwrap();
        assert_playable_audio(&output, request.texts.len());
        eprintln!(
            "Web TTS run {}: {} playable audio files, matching language: PASS",
            run + 1,
            output.len()
        );
    }
}

#[test]
#[ignore = "calls CapCut Web with a deliberately mismatched synthetic voice/text language"]
fn web_tts_invalid_text_reports_the_service_rejection() {
    let root = tempfile::tempdir().unwrap();
    let project = cutsub_host::projects::create(
        root.path().to_str().unwrap(),
        "TTS error",
        640,
        360,
        30,
        1,
        [0, 0, 0, 255],
    )
    .unwrap();
    let client = Client::new(
        &Settings::default(),
        false,
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();
    let request = TtsRequest {
        texts: vec!["你好，欢迎使用语音合成。".into()],
        voice_id: "capcut:BV421_vivn_streaming".into(),
        speed: 1.0,
        project: project.path,
    };
    let error = client
        .synthesize(&request, &mut |_| {})
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("40402002"),
        "the actual service code must survive the worker boundary: {error}"
    );
    assert!(error.contains("voice") && error.contains("language"));
}

#[test]
#[ignore = "loads the installed CapCut DLL and calls cloud TTS with synthetic subtitles"]
fn pc_tts_with_language_matched_subtitles() {
    let root = tempfile::tempdir().unwrap();
    let project = cutsub_host::projects::create(
        root.path().to_str().unwrap(),
        "PC TTS stability",
        640,
        360,
        30,
        1,
        [0, 0, 0, 255],
    )
    .unwrap();
    let settings = Settings {
        tts_batch_size: 1,
        tts_workers: 2,
        backend: cutsub_speech::capcut::Backend::Pc,
        pc_path: std::env::var_os("CUTSUB_CAPCUT_PC_PATH").map(std::path::PathBuf::from),
        ..Settings::default()
    };
    let program = std::env::var_os("CUTSUB_CAPCUT_TEST_WORKER")
        .expect("Set CUTSUB_CAPCUT_TEST_WORKER to the CutSub executable or capcut_probe example");
    let request = TtsRequest {
        texts: vec![
            "Xin chào bạn.".into(),
            "Đây là câu thứ hai.".into(),
            "Hẹn gặp lại.".into(),
        ],
        voice_id: "capcut:BV421_vivn_streaming".into(),
        speed: 1.0,
        project: project.path,
    };
    use cutsub_speech::capcut::worker::{Cloud, Order, Output};
    let result = cutsub_worker::run::<Cloud>(
        std::path::Path::new(&program),
        &Order::Tts { settings, request },
        &cutsub_worker::Policy::once(),
        &AtomicBool::new(false),
        |_| {},
    )
    .expect("CapCut worker must start")
    .unwrap();
    let Output::Tts(audio) = result else {
        panic!("unexpected worker output");
    };
    assert_playable_audio(&audio, 3);
    eprintln!("PC TTS: three playable, ordered audio files in two concurrent workers: PASS");
}
