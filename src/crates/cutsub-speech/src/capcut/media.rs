use super::check_cancel;
use cutsub_core::Halt;
use cutsub_media::{AudioDecoder, AudioOptions, SampleFormat};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

pub fn samples(
    path: &Path,
    start: f64,
    duration: Option<f64>,
    stream: Option<u32>,
    cancel: &AtomicBool,
) -> Result<Vec<f32>, Halt> {
    check_cancel(cancel)?;
    let mut decoder = AudioDecoder::open(
        path,
        &AudioOptions {
            start: Some(start),
            duration,
            rate: 16000,
            channels: 1,
            format: SampleFormat::F32,
            stream: stream.map(|i| i as usize),
            ..AudioOptions::default()
        },
    )
    .map_err(|e| e.to_string())?;
    let mut samples = Vec::new();
    while let Some(block) = decoder.next_f32().map_err(|e| e.to_string())? {
        check_cancel(cancel)?;
        samples.extend_from_slice(&block);
    }
    if samples.is_empty() {
        return Err("CapCut: no audio in the selected source window".into());
    }
    Ok(samples)
}
pub fn mp3(
    path: &Path,
    start: f64,
    duration: f64,
    stream: Option<u32>,
    out: &Path,
    cancel: &AtomicBool,
) -> Result<(), Halt> {
    let samples = samples(path, start, Some(duration), stream, cancel)?;
    let result =
        cutsub_media::speech_audio::write_mp3(&samples, out, &|| cancel.load(Ordering::Relaxed));
    check_cancel(cancel)?;
    result.map_err(|e| e.to_string().into())
}
pub fn wav(input: &Path, output: &Path, cancel: &AtomicBool) -> Result<f64, Halt> {
    let samples = samples(input, 0.0, None, None, cancel)?;
    check_cancel(cancel)?;
    std::fs::write(output, crate::tts::wav_bytes(&samples, 16000))
        .map_err(|_| "Cannot write CapCut WAV")?;
    Ok(samples.len() as f64 / 16000.0)
}
