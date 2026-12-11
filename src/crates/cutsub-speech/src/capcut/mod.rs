// Adapted from CapCap's Apache-2.0 speech integration; see assets/capcut/NOTICE.
//! Independent CapCut cloud speech. No Python, CapCap process or local models.
mod api;
mod media;
/// Request signatures and SSML escaping used by the service protocols.
pub mod signing;
mod stt;
mod temp;
/// Deterministic chunk/timestamp helpers, also used by regression fixtures.
pub mod stt_contract {
    pub use super::stt::{chunk_plan, deadline, merge_utterances};
}
/// Discovery and routing for the installed Windows transport.
pub mod pc;
mod tts;
/// Supervised cloud jobs, without automatic replay.
pub mod worker;

pub use api::{Client, HttpRequest, HttpResponse, INVALID_TTS_TEXT_ERROR, Transport};
use cutsub_core::Halt;
use cutsub_host::SingleFlight;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
pub use stt::{Transcript, Utterance, Word, normalize_language};
pub use tts::TtsRequest;

/// A narration needs at least one Unicode letter or number, not punctuation alone.
pub fn has_speakable_text(text: &str) -> bool {
    text.chars().any(char::is_alphanumeric)
}

/// Caption placement consumes source-relative time; source trim is already extracted.
pub fn caption_time(timeline_start: f64, relative: f64, speed: f64) -> Result<f64, String> {
    if !timeline_start.is_finite() || !relative.is_finite() || !speed.is_finite() || speed <= 0.0 {
        return Err("CapCut captions require a constant positive clip speed".into());
    }
    Ok(timeline_start + relative / speed)
}
/// Provider list entries appended after installed local models.
pub fn provider_labels() -> Vec<String> {
    let mut names = vec!["CapCut Web".into()];
    if cfg!(target_os = "windows") {
        names.push("CapCut PC".into());
    }
    names
}
/// Supported cloud locales; deliberately separate from Whisper's language inventory.
pub const LANGUAGES: &[(&str, &str)] = &[
    ("vi", "Tiếng Việt"),
    ("en", "English"),
    ("zh", "中文"),
    ("ja", "日本語"),
    ("ko", "한국어"),
    ("th", "ไทย"),
    ("ru", "Русский"),
    ("fr", "Français"),
    ("de", "Deutsch"),
];
/// Allocate a session identity to distinguish earlier UI callbacks.
pub fn job_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// How control requests reach CapCut. Both use the cloud.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    /// HTTP without a CapCut installation.
    #[default]
    Web,
    /// Installed Cronet library inside a CutSub worker.
    Pc,
}

/// Remembered settings; cloned once when a job starts.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// Control-request transport; both choices use the cloud.
    pub backend: Backend,
    /// Explicit installation path; absent means auto-discovery.
    pub pc_path: Option<PathBuf>,
    /// Nominal chunk length in seconds, from 30 to 600.
    pub chunk_seconds: f64,
    /// Seconds repeated between adjacent chunks.
    pub overlap_seconds: f64,
    /// Concurrent chunks, from one to five.
    pub workers: usize,
    /// Subtitle lines per TTS task, from one to sixty.
    pub tts_batch_size: usize,
    /// Concurrent TTS batches, independent of STT workers, from one to sixty.
    pub tts_workers: usize,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            backend: Backend::Web,
            pc_path: None,
            chunk_seconds: 600.0,
            overlap_seconds: 2.0,
            workers: 5,
            tts_batch_size: 30,
            tts_workers: 30,
        }
    }
}
impl Settings {
    /// Refuse impossible chunk plans before touching the network.
    pub fn validate(&self) -> Result<(), String> {
        if !self.chunk_seconds.is_finite()
            || !(30.0..=600.0).contains(&self.chunk_seconds)
            || !self.overlap_seconds.is_finite()
            || !(0.0..self.chunk_seconds).contains(&self.overlap_seconds)
            || !(1..=5).contains(&self.workers)
        {
            return Err("Invalid CapCut chunk, overlap or worker settings".into());
        }
        if !(1..=60).contains(&self.tts_batch_size) || !(1..=60).contains(&self.tts_workers) {
            return Err("CapCut TTS batch size and workers must be between 1 and 60".into());
        }
        Ok(())
    }
}

/// A stable cloud identity, never a row number in the picker.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Voice {
    /// Stable persisted ID prefixed with `capcut:`.
    pub id: String,
    /// Service voice type paired with its resource.
    pub voice_type: String,
    /// Numeric service resource ID.
    pub resource_id: String,
    /// Human-readable catalog label.
    pub name: String,
    /// Catalog language code.
    pub language: String,
}
/// The catalog travels inside the executable; cwd and other apps are irrelevant.
pub fn voices() -> Result<&'static Vec<Voice>, String> {
    static CATALOG: OnceLock<Result<Vec<Voice>, String>> = OnceLock::new();
    CATALOG
        .get_or_init(|| {
            let raw: Vec<serde_json::Value> =
                serde_json::from_str(include_str!("../../../../../assets/capcut/Voice.json"))
                    .map_err(|_| "Invalid embedded CapCut voice catalog".to_owned())?;
            let mut result = Vec::new();
            let mut seen = std::collections::HashMap::new();
            for row in raw {
                let kind = row["voice_type"].as_str().unwrap_or("");
                let name = row["display_name"].as_str().unwrap_or("");
                if kind.is_empty()
                    || name.is_empty()
                    || kind.to_lowercase().contains("neural")
                    || row["catalog_kind"] == "digital_human_voice"
                {
                    continue;
                }
                let resource = row["resource_id"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| row["resource_id"].to_string());
                if resource.is_empty() || !resource.bytes().all(|b| b.is_ascii_digit()) {
                    return Err("CapCut catalog contains an invalid resource ID".into());
                }
                if let Some(previous) = seen.insert(kind.to_owned(), resource.clone()) {
                    if previous != resource {
                        return Err("CapCut catalog contains an ambiguous voice".into());
                    }
                    continue; // The source catalog also includes translated aliases for identical service IDs.
                }
                result.push(Voice {
                    id: format!("capcut:{kind}"),
                    voice_type: kind.into(),
                    resource_id: resource,
                    name: name.into(),
                    language: row["lan"].as_str().unwrap_or("vi").into(),
                });
            }
            Ok(result)
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// Progress is factual: completed items, not elapsed polling time.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Progress {
    /// Current preparation, network or conversion stage.
    pub stage: String,
    /// Items actually completed, without estimated polling progress.
    pub completed: usize,
    /// Items expected in this stage.
    pub total: usize,
}
impl Progress {
    pub(crate) fn new(stage: &str, completed: usize, total: usize) -> Self {
        Self {
            stage: stage.into(),
            completed,
            total,
        }
    }
}
/// A playable audio artifact after conversion.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Audio {
    /// Finalized mono 16 kHz WAV in the project.
    pub path: String,
    /// Seconds measured from decoded samples.
    pub duration: f64,
}

pub(crate) fn check_cancel(cancel: &AtomicBool) -> Result<(), Halt> {
    if cancel.load(Ordering::Relaxed) {
        Err(Halt::Cancelled)
    } else {
        Ok(())
    }
}
pub(crate) fn wait(cancel: &AtomicBool, seconds: f64) -> Result<(), Halt> {
    let until = std::time::Instant::now() + std::time::Duration::from_secs_f64(seconds.max(0.0));
    while std::time::Instant::now() < until {
        check_cancel(cancel)?;
        std::thread::sleep(
            std::time::Duration::from_millis(50)
                .min(until.saturating_duration_since(std::time::Instant::now())),
        );
    }
    check_cancel(cancel)
}

/// Separate slots for STT and TTS; cancelling one never affects the other.
#[derive(Default)]
pub struct Service {
    stt: Arc<SingleFlight>,
    tts: Arc<SingleFlight>,
}
/// A transcription slot claimed before the editor queues any background work.
pub struct TranscribeJob {
    job: cutsub_host::Job,
    settings: Settings,
    request: crate::transcribe::TranscribeRequest,
}
impl TranscribeJob {
    /// Run the captured request, unless it was cancelled while waiting in the queue.
    pub fn run(self, mut progress: impl FnMut(Progress)) -> Result<Transcript, Halt> {
        check_cancel(self.job.cancel_flag())?;
        worker::transcribe(
            &self.settings,
            &self.request,
            self.job.cancel_handle(),
            &mut progress,
        )
    }
}
/// A narration slot claimed before the editor queues any background work.
pub struct SynthesizeJob {
    job: cutsub_host::Job,
    settings: Settings,
    request: TtsRequest,
}
impl SynthesizeJob {
    /// Run the captured request, unless it was cancelled while waiting in the queue.
    pub fn run(self, mut progress: impl FnMut(Progress)) -> Result<Vec<Audio>, Halt> {
        check_cancel(self.job.cancel_flag())?;
        worker::synthesize(
            &self.settings,
            &self.request,
            self.job.cancel_handle(),
            &mut progress,
        )
    }
}
impl Service {
    /// Cancel recognition, including queued work, leaving narration alone.
    pub fn cancel_stt(&self) {
        self.stt.cancel();
    }
    /// Cancel narration, including queued work, leaving recognition alone.
    pub fn cancel_tts(&self) {
        self.tts.cancel();
    }
    /// Reserve transcription on the caller's thread, so Cancel includes queued jobs.
    pub fn prepare_transcribe(
        &self,
        settings: &Settings,
        request: &crate::transcribe::TranscribeRequest,
    ) -> Result<TranscribeJob, Halt> {
        settings.validate()?;
        normalize_language(request.language.as_deref())?;
        Ok(TranscribeJob {
            job: self.stt.begin("CapCut transcription")?,
            settings: settings.clone(),
            request: request.clone(),
        })
    }
    /// Reserve narration on the caller's thread, retaining a snapshot of its settings.
    pub fn prepare_synthesize(
        &self,
        settings: &Settings,
        request: &TtsRequest,
    ) -> Result<SynthesizeJob, Halt> {
        settings.validate()?;
        request.validate()?;
        Ok(SynthesizeJob {
            job: self.tts.begin("CapCut speech generation")?,
            settings: settings.clone(),
            request: request.clone(),
        })
    }
    /// Transcribe immediately, using the same reservation as queued UI work.
    pub fn transcribe(
        &self,
        settings: &Settings,
        request: &crate::transcribe::TranscribeRequest,
        progress: impl FnMut(Progress),
    ) -> Result<Transcript, Halt> {
        self.prepare_transcribe(settings, request)?.run(progress)
    }
    /// Synthesize immediately, using the same reservation as queued UI work.
    pub fn synthesize(
        &self,
        settings: &Settings,
        request: &TtsRequest,
        progress: impl FnMut(Progress),
    ) -> Result<Vec<Audio>, Halt> {
        self.prepare_synthesize(settings, request)?.run(progress)
    }
}
