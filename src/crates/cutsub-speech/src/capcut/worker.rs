//! Cloud jobs share the editor's existing supervised worker protocol. Never replay.
use super::{Audio, Client, Progress, Settings, Transcript, TtsRequest};
use cutsub_core::Halt;
use cutsub_worker::{Context, Event, Job, Policy};
use serde::{Deserialize, Serialize};
use std::{
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

#[derive(Clone, Serialize, Deserialize)]
/// An immutable request sent to one dedicated worker process.
pub enum Order {
    /// Recognize the selected source window.
    Stt {
        /// Connection and chunk settings captured at submission.
        settings: Settings,
        /// Source stream, trim window and language.
        request: crate::transcribe::TranscribeRequest,
    },
    /// Generate project narration.
    Tts {
        /// Connection settings captured at submission.
        settings: Settings,
        /// Text, stable voice identity and destination project.
        request: TtsRequest,
    },
}
#[derive(Clone, Serialize, Deserialize)]
/// A complete result, never a partially successful cloud job.
pub enum Output {
    /// Sentences and word timestamps in source-relative seconds.
    Stt(Transcript),
    /// Ordered, playable WAV artifacts.
    Tts(Vec<Audio>),
}
/// Worker registration shared by the editor and development smoke probe.
pub struct Cloud;
impl Job for Cloud {
    const NAME: &'static str = "capcut-speech";
    type Request = Order;
    type Progress = Progress;
    type Output = Output;
    fn quiet(_: Option<&Progress>) -> Duration {
        Duration::from_secs(660)
    }
    fn run(order: Order, context: &Context<Progress>) -> Result<Output, Halt> {
        match order {
            Order::Stt { settings, request } => {
                let language = super::normalize_language(request.language.as_deref())?;
                let client = Client::new(
                    &settings,
                    language == "auto" || language.starts_with("zh"),
                    context.cancel_handle(),
                )?;
                client
                    .transcribe(&settings, &request, &mut |p| context.progress(&p))
                    .map(Output::Stt)
            }
            Order::Tts { settings, request } => {
                Client::new(&settings, false, context.cancel_handle())?
                    .synthesize(&request, &mut |p| context.progress(&p))
                    .map(Output::Tts)
            }
        }
    }
}
fn run(
    order: Order,
    cancel: Arc<AtomicBool>,
    progress: &mut dyn FnMut(Progress),
) -> Result<Output, Halt> {
    let program = std::env::current_exe().map_err(|_| "Cannot locate CutSub worker executable")?;
    let mut policy = Policy::once();
    policy.stop_grace = Duration::from_secs(2);
    cutsub_worker::run::<Cloud>(&program, &order, &policy, &cancel, |event| {
        if let Event::Progress(p) = event {
            progress(p);
        }
    })
    .ok_or("Cannot start CapCut speech worker")?
}
/// Start one supervised recognition worker, without replay after crash.
pub fn transcribe(
    settings: &Settings,
    request: &crate::transcribe::TranscribeRequest,
    cancel: Arc<AtomicBool>,
    progress: &mut dyn FnMut(Progress),
) -> Result<Transcript, Halt> {
    match run(
        Order::Stt {
            settings: settings.clone(),
            request: request.clone(),
        },
        cancel,
        progress,
    )? {
        Output::Stt(value) => Ok(value),
        _ => Err("Unexpected CapCut worker response".into()),
    }
}
/// Start one supervised narration worker, without replay after crash.
pub fn synthesize(
    settings: &Settings,
    request: &TtsRequest,
    cancel: Arc<AtomicBool>,
    progress: &mut dyn FnMut(Progress),
) -> Result<Vec<Audio>, Halt> {
    match run(
        Order::Tts {
            settings: settings.clone(),
            request: request.clone(),
        },
        cancel,
        progress,
    )? {
        Output::Tts(value) => Ok(value),
        _ => Err("Unexpected CapCut worker response".into()),
    }
}
