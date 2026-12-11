//! Synthetic end-to-end smoke through the same worker registry as the editor.
use cutsub_speech::capcut::{
    Backend, Settings, TtsRequest,
    worker::{Cloud, Order, Output},
};
use std::{path::Path, sync::atomic::AtomicBool};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if let Some(index) = args.iter().position(|s| s == "--worker") {
        std::process::exit(cutsub_worker::serve(
            &[cutsub_worker::entry::<Cloud>()],
            args.get(index + 1).map(String::as_str).unwrap_or(""),
        ));
    }
    let backend = if args.get(1).is_some_and(|s| s == "pc") {
        Backend::Pc
    } else {
        Backend::Web
    };
    let language = args.get(2).map(String::as_str).unwrap_or("vi");
    let root = tempfile::tempdir()?;
    let project = cutsub_host::projects::create(
        root.path().to_str().ok_or("project path")?,
        "CapCut probe",
        640,
        480,
        30,
        1,
        [0, 0, 0, 255],
    )?;
    let settings = Settings {
        backend,
        ..Settings::default()
    };
    let voice = cutsub_speech::capcut::voices()?
        .iter()
        .find(|v| v.language == language)
        .ok_or("No voice for smoke language")?
        .id
        .clone();
    let text = match language {
        "en" => "Hello. This is an independent speech test for CutSub.",
        "zh" => "你好。这是语音识别测试。",
        _ => "Xin chào. Đây là kiểm tra giọng nói của CutSub.",
    };
    // An optional third argument exercises the packaged editor's real worker
    // registry instead of this development executable's equivalent registry.
    let program = args
        .get(3)
        .map(std::path::PathBuf::from)
        .map(Ok)
        .unwrap_or_else(std::env::current_exe)?;
    let cancel = AtomicBool::new(false);
    let mut policy = cutsub_worker::Policy::once();
    policy.stop_grace = std::time::Duration::from_secs(2);
    let run = |order: &Order| {
        cutsub_worker::run::<Cloud>(&program, order, &policy, &cancel, |event| {
            if let cutsub_worker::Event::Progress(p) = event {
                eprintln!("{} {}/{}", p.stage, p.completed, p.total)
            }
        })
        .ok_or("worker not started")?
        .map_err(|e| Box::<dyn std::error::Error>::from(e.to_string()))
    };
    let Output::Tts(audio) = run(&Order::Tts {
        settings: settings.clone(),
        request: TtsRequest {
            texts: vec![text.into()],
            voice_id: voice,
            speed: 1.0,
            project: project.path.clone(),
        },
    })?
    else {
        return Err("wrong worker result".into());
    };
    let first = audio.first().ok_or("no audio")?;
    assert!(Path::new(&first.path).is_file());
    assert!(first.duration > 0.0);
    let Output::Stt(transcript) = run(&Order::Stt {
        settings,
        request: cutsub_speech::transcribe::TranscribeRequest {
            path: first.path.clone(),
            audio_stream: None,
            source_start: 0.0,
            window: first.duration,
            model_id: String::new(),
            language: Some(language.into()),
        },
    })?
    else {
        return Err("wrong worker result".into());
    };
    assert!(!transcript.segments.is_empty());
    println!(
        "PASS backend={backend:?} language={language} duration={:.3} segments={} words={}",
        first.duration,
        transcript.segments.len(),
        transcript
            .segments
            .iter()
            .map(|s| s.words.len())
            .sum::<usize>()
    );
    Ok(())
}
