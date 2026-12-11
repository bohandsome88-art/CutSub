// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The speech sheet: a title's words, or any words, read aloud.
//!
//! It opens on the selected title's words when a title is selected, else
//! on a blank script to be read at the playhead. The voice is the one
//! chosen last time. The synthesiser runs on a worker and reports as
//! [`SpeechMsg::Progress`], ending as [`SpeechMsg::Finished`] with the
//! written file, which lands in the bin and on the timeline.
//!
//! The model comes first and decides the rest: which voices are offered,
//! and which dials. Chatterbox, on the desktop, reads in a recording at its
//! own pace and knows the expression tags; it can read in a sample voice
//! instead of its stock one: a recording from the bin, chosen by its
//! waveform, from a point in it of the sheet's choosing. The phone's own
//! voice, on Android, reads at a speed of your choosing. The sheet shows
//! each model its own controls rather than the few every model shares.

use std::path::PathBuf;
use std::sync::Arc;

use cutsub_core::Halt;
use cutsub_doc::commands::{Command, ItemPatch};
use cutsub_doc::model::{ItemId, Media, MediaId, MediaOrigin};
use cutsub_host::media::{self, MediaSummary};
use cutsub_host::voices::{self, Heard, SavedVoice};

use crate::doc_view::{self, Kind};
use cutsub_speech::JobStage;
use cutsub_speech::tts::{
    CHATTERBOX_CLONE, Family, Reference, VoiceInfo, family_of, is_clone, voice_family,
};
use slint::SharedString;

use crate::host::{on_ui_in_project, on_ui_in_project_publishing, spawn_long_in_project};
use crate::i18n::{t, tf};
use crate::panes::Msg;
use crate::panes::captions::CHARS_PER_SECOND;
use crate::panes::pace::{Pace, Stage, Timings};
use crate::panes::settings::installed;
use crate::studio::Studio;
use crate::ui::{NewVoiceData, PaneKind, SpeechSheetData};

mod sample_selection;

/// The default Chatterbox voice: Elizabeth, the first recording CutSub
/// carries.
const DEFAULT_CHATTERBOX_VOICE: i32 = 2000;
/// The phone's voice: whichever its engine is set to.
const DEFAULT_SYSTEM_VOICE: i32 = 3000;
/// The speeds a voice can be asked for, as the rate multiplier the sheet's
/// slider runs over; 1 is the voice's own.
const SPEEDS: (f32, f32) = (0.5, 2.0);

/// A style a voice can be read in: a few of the audio effects CutSub ships,
/// laid on the speech clip once it lands, where they stay as ordinary
/// effects to change or take off. Original looks of the effects alone -
/// no one's voice, no character's name. The Audio page's card carries
/// its row; `name` names it in the interface's language, through a
/// literal `t` so scripts/locales.py finds the key.
pub struct VoiceStyle {
    pub name: fn() -> String,
    pub effects: &'static [&'static str],
}

/// The Audio page's Voices › Styles shelf, in its order.
pub const STYLES: [VoiceStyle; 6] = [
    VoiceStyle {
        name: || t("voices.styleChipmunk"),
        effects: &["cutsub.chipmunk"],
    },
    VoiceStyle {
        name: || t("voices.styleRobot"),
        effects: &["cutsub.robot"],
    },
    VoiceStyle {
        name: || t("voices.styleTelephone"),
        effects: &["cutsub.telephone"],
    },
    VoiceStyle {
        name: || t("voices.styleMegaphone"),
        effects: &["cutsub.megaphone"],
    },
    VoiceStyle {
        name: || t("voices.styleRadio"),
        effects: &["cutsub.radio"],
    },
    VoiceStyle {
        name: || t("voices.styleGiant"),
        effects: &["cutsub.deep", "cutsub.hall"],
    },
];

/// What the Audio page's Voices shelf opens the sheet on.
#[derive(Clone, Debug)]
pub enum VoiceChoice {
    /// A voice a model names, by its id.
    Builtin(i32),
    /// A saved clone, by its id.
    Saved(String),
    /// A style, by its row of [`STYLES`].
    Style(usize),
}

/// A subtitle/title that is part of a CapCut narration batch.
#[derive(Clone, Debug, PartialEq)]
pub struct SpeechTarget {
    pub id: String,
    pub text: String,
    pub start: f64,
}

impl SpeechTarget {
    pub fn new(id: impl Into<String>, text: impl Into<String>, start: f64) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
            start,
        }
    }

    /// Whether the title still has the text and timeline position submitted.
    pub fn matches(&self, text: &str, start: f64) -> bool {
        self.text == text && self.start == start
    }
}

/// Keep only readable targets and send them in timeline order.
pub fn ordered_speech_targets(mut targets: Vec<SpeechTarget>) -> Vec<SpeechTarget> {
    targets.retain(|target| cutsub_speech::capcut::has_speakable_text(&target.text));
    targets.sort_by(|a, b| a.start.total_cmp(&b.start).then_with(|| a.id.cmp(&b.id)));
    targets
}

/// How long a recording runs, in seconds; nothing when its file did not say.
fn length_of(media: &Media) -> f64 {
    media.length.map_or(0.0, doc_view::len_secs)
}

/// Seconds a model takes to read one second of speech, before a read with
/// it has been timed: about what each took on a recent CPU.
fn reading_pace(family: Family) -> f32 {
    match family {
        Family::System => 0.1,
        Family::Chatterbox => 1.6,
    }
}

/// Everything that can happen to the speech sheet.
#[derive(Clone, Debug)]
pub enum SpeechMsg {
    /// The tray's Speak tool, or the menu.
    Open,
    /// The Text inspector was shown; its source is the current subtitle selection.
    InspectorOpened,
    /// The Audio page's Voices shelf: the sheet with that voice or style.
    OpenWith(VoiceChoice),
    /// The name a sample is to be saved under, typed.
    SaveNameEdited(String),
    /// A picture for the voice being saved, from the system's picker.
    PicturePicked(PathBuf),
    /// Keep the sample being read in as a voice of the user's own.
    SaveVoice,
    /// The save's worker is done.
    VoiceSaved(Box<Result<SavedVoice, String>>),
    /// A saved voice deleted, by its id.
    ForgetVoice(String),
    /// A recording picked by the Voices shelf's Import voice: the New
    /// voice sheet on it.
    ImportVoice(PathBuf),
    /// The listen's worker is done: what it heard in that recording.
    VoiceHeard(PathBuf, Box<Result<Heard, String>>),
    /// The New voice sheet's name, its description, and the seconds into
    /// the recording its sample starts at.
    NewVoiceNameEdited(String),
    NewVoiceDescriptionEdited(String),
    NewVoiceStartChanged(f32),
    /// A picture for the new voice, from the system's picker.
    NewVoicePicturePicked(PathBuf),
    /// Keep the new voice.
    NewVoiceSave,
    /// That save's worker is done.
    NewVoiceSaved(Box<Result<SavedVoice, String>>),
    /// The New voice sheet put away without a save.
    NewVoiceClose,
    /// The style taken off: the speech lands plain.
    ClearStyle,
    Close,
    TextEdited(String),
    VoiceChanged(i32),
    ModelChanged(i32),
    /// The rate, `0.5..=2`.
    SpeedChanged(f32),
    /// Seconds into the sample the voice is taken from.
    ReferenceStartChanged(f32),
    /// Read in a sample from the bin rather than a named voice.
    UseSampleChanged(bool),
    /// Which sample: a row of [`SpeechPane::samples`].
    SampleChanged(i32),
    /// Read the script.
    Begin,
    Cancel,
    /// The synthesiser's worker reporting where it is, `0..=1`.
    Progress(u64, JobStage),
    CapcutProgress(u64, cutsub_speech::capcut::Progress),
    CapcutFinished(u64, Box<Result<Vec<MediaSummary>, Halt>>),
    CapcutFilter(String),
    /// The synthesiser's worker is done: the file it wrote, probed, or
    /// why not.
    Finished(u64, Box<Result<MediaSummary, Halt>>),
}

/// The Voices shelf's New voice sheet: a recording from the system's
/// files, to be kept as a voice under a name, with a picture and a line
/// about it when given them (#518). It opens on the file's name and, once
/// the recording has been listened to, on the stretch of it most given to
/// speech; see `voices::listen`.
#[derive(Default)]
pub struct NewVoice {
    pub open: bool,
    /// The recording picked.
    source: PathBuf,
    name: String,
    description: String,
    picture: Option<PathBuf>,
    /// The recording's length, once it has been listened to; zero before.
    duration: f64,
    /// Seconds into the recording the kept sample starts at, and where
    /// listening to it put the start.
    start: f64,
    found: f64,
    /// The recording being listened to: the start is not known yet.
    listening: bool,
    /// A save running.
    saving: bool,
}

/// The speech sheet's state.
#[derive(Default)]
pub struct SpeechPane {
    /// Show selected titles' narration inside the Text inspector.
    inspector: bool,
    /// Full selection used to initialize this script, including batch members.
    pub selection: Vec<String>,
    targets: Vec<SpeechTarget>,
    pub open: bool,
    /// The title the words came from, and where the sound lands. None
    /// reads a script of its own at the playhead.
    pub clip: Option<String>,
    pub text: String,
    /// Row in the chosen model's voices; see [`SpeechPane::offered`].
    pub voice: usize,
    /// Row in the installed voice model list.
    pub model: usize,
    /// The family of the chosen model, which is which voices are offered
    /// and which of the dials below are read.
    pub family: Family,
    /// The rate, `0.5..=2`; the phone's voice.
    pub speed: f32,
    /// Reading in a sample from the bin rather than a named voice;
    /// Chatterbox, which reads in a recording.
    pub use_sample: bool,
    /// Row of [`SpeechPane::samples`]: which recording.
    pub sample: usize,
    /// Seconds into the sample the voice is taken from: the first ten
    /// seconds from there are what the model listens to, and the start of
    /// a recording is not always where the speaking is.
    pub reference_start: f64,
    pub running: bool,
    pub cloud: bool,
    cloud_job: u64,
    cloud_stage: String,
    cloud_scope: Option<crate::panes::capcut::Snapshot>,
    cloud_targets: Option<Vec<SpeechTarget>>,
    cloud_voice_id: Option<String>,
    pub cloud_filter: String,
    /// How far the running read looks.
    pub pace: Pace,
    /// The model and the length of the running read: what its timing is
    /// kept by.
    reading: Option<(String, f32)>,
    /// How long each model took this session, for the next read's bar.
    timings: Timings,
    pub message: String,
    /// Where the running read will land on the timeline, in seconds.
    landing: f64,
    /// Who can speak, from the voice model on disk.
    pub speakers: Vec<VoiceInfo>,
    /// The voices the user saved, newest first: rows of the voice list
    /// for a model that reads in a recording. See `cutsub_host::voices`.
    pub saved: Vec<SavedVoice>,
    /// The saved voice being read in, by its row of `saved`, in place of
    /// a named one.
    pub saved_voice: Option<usize>,
    /// The style the speech lands in: a row of [`STYLES`].
    pub style: Option<usize>,
    /// What the sample is to be saved as, and with which picture.
    pub save_name: String,
    pub save_picture: Option<PathBuf>,
    /// A save running.
    pub saving: bool,
    /// The Voices shelf's New voice sheet, which keeps a voice of its own
    /// beside this sheet's.
    pub new_voice: NewVoice,
    /// Each saved voice's picture, read once, by its id: the rows are
    /// published on every frame of playback.
    pictures: std::cell::RefCell<std::collections::HashMap<String, slint::Image>>,
}

/// On a desk with room in its dock, Text to speech is a pane of it, as
/// Keyframes is; on a phone or in the compact dock it is a sheet. The pane
/// being in the dock and the tool being open are one fact there, kept so
/// from whichever side moved: the tool opened or closed (the tray's Speak,
/// the menu, the Voices shelf, the sheet's ×), or the dock changed by hand
/// (the switcher put the pane in, took it out, or swapped it away).
impl Studio {
    /// After the tool was opened or closed, or the window crossed
    /// `COMPACT_WIDTH`: an open tool gets its pane where there is room for
    /// one, and a closed one gives its pane back. A dock of one seat keeps
    /// it, as a window with no seats has nowhere to put anything back.
    pub(crate) fn speech_to_dock(&mut self) {
        let docked = self.dock.contains(PaneKind::Speech);
        let in_inspector = self.speech.inspector
            && self.dock.contains(PaneKind::Inspector)
            && !self.compact
            && !self.meters.phone;
        if self.speech.open && !docked && !in_inspector && !self.compact && !self.meters.phone {
            crate::add_pane(self, PaneKind::Speech);
        } else if (!self.speech.open || in_inspector)
            && docked
            && matches!(self.dock, crate::dock::Dock::Split { .. })
            && let Some(path) = self.dock.path_of(PaneKind::Speech)
        {
            self.dock.remove_leaf(&path);
        }
        self.speech_docked = self.dock.contains(PaneKind::Speech);
        if self.speech_docked != docked {
            self.remember_layout_soon();
        }
    }

    /// After the dock changed by hand: a pane put in opens the tool on what
    /// is selected, the way the menu does, and one taken out puts the tool
    /// away. A read under way goes on either way, and shows again with the
    /// pane.
    pub(crate) fn speech_from_dock(&mut self) {
        let docked = self.dock.contains(PaneKind::Speech);
        if docked && !self.speech.open {
            self.handle(Msg::Speech(SpeechMsg::Open));
        } else if !docked && self.speech_docked && self.speech.open {
            self.speech.open = false;
        }
        self.speech_docked = self.dock.contains(PaneKind::Speech);
    }
}

impl SpeechPane {
    fn refresh_inspector_targets(&mut self, targets: Vec<SpeechTarget>) -> bool {
        if !self.inspector {
            return true;
        }
        self.set_targets(targets);
        self.clip = (self.targets.len() == 1).then(|| self.targets[0].id.clone());
        !self.targets.is_empty()
    }

    fn set_targets(&mut self, targets: Vec<SpeechTarget>) {
        self.targets = ordered_speech_targets(targets);
        self.text = self
            .targets
            .iter()
            .map(|target| target.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
    }

    fn edit_text(&mut self, text: String) {
        self.text = text;
        self.targets.clear();
    }
    fn accept_completion(&mut self, id: u64) -> bool {
        if !self.running || id == 0 || self.cloud_job != id {
            return false;
        }
        self.cloud_job = 0;
        true
    }
    fn cloud_voices(&self) -> Vec<&'static cutsub_speech::capcut::Voice> {
        let query = self.cloud_filter.trim().to_lowercase();
        cutsub_speech::capcut::voices()
            .map(|voices| {
                voices
                    .iter()
                    .filter(|v| {
                        query.is_empty()
                            || v.name.to_lowercase().contains(&query)
                            || v.language.to_lowercase().contains(&query)
                            || v.id.to_lowercase().contains(&query)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
    fn run_capcut(&mut self, studio: &mut Studio) {
        if self.running {
            return;
        }
        let Some(project) = studio.session.as_ref().map(|s| s.path().to_owned()) else {
            return;
        };
        let Some(voice_id) = self.cloud_voice_id.clone() else {
            self.message = t("capcut.chooseVoice");
            return;
        };
        let targets = if !self.targets.is_empty() {
            if !self.targets.iter().all(|target| {
                studio.clip(&target.id).is_some_and(|clip| {
                    doc_view::title(clip).is_some_and(|title| {
                        target.matches(&title.content, doc_view::start_s(clip))
                    })
                })
            }) {
                self.message = t("capcut.clipChanged");
                return;
            }
            self.targets.clone()
        } else {
            self.clip
                .as_ref()
                .and_then(|id| studio.clip(id).map(|clip| (id, clip)))
                .map(|(id, clip)| {
                    SpeechTarget::new(id.clone(), self.text.clone(), doc_view::start_s(clip))
                })
                .into_iter()
                .collect()
        };
        let texts = if !targets.is_empty() {
            targets
                .iter()
                .map(|target| target.text.trim().to_owned())
                .collect()
        } else {
            vec![self.text.trim().to_owned()]
        };
        if texts.iter().any(String::is_empty) {
            self.message = t("speech.nothingToReadYet");
            return;
        }
        let request = cutsub_speech::capcut::TtsRequest {
            texts,
            voice_id,
            speed: self.speed,
            project,
        };
        if let Err(error) = request.validate() {
            self.message = error;
            return;
        }
        log::info!(
            "CapCut TTS: backend={:?}, voice={}, subtitles={}, characters={}, speed={}, batch_size={}, workers={}",
            studio.prefs.capcut.backend,
            request.voice_id,
            request.texts.len(),
            request
                .texts
                .iter()
                .map(|text| text.chars().count())
                .sum::<usize>(),
            request.speed,
            studio.prefs.capcut.tts_batch_size,
            studio.prefs.capcut.tts_workers
        );
        let ids: Vec<&str> = targets.iter().map(|target| target.id.as_str()).collect();
        let Some(scope) = (if ids.is_empty() {
            crate::panes::capcut::Snapshot::capture(studio.committed(), None)
        } else {
            crate::panes::capcut::Snapshot::capture_many(studio.committed(), &ids)
        }) else {
            self.message = t("capcut.clipChanged");
            return;
        };
        let job = match studio
            .host
            .capcut
            .prepare_synthesize(&studio.prefs.capcut, &request)
        {
            Ok(job) => job,
            Err(error) => {
                self.message = error.to_string();
                return;
            }
        };
        self.cloud_scope = Some(scope);
        self.cloud_targets = (!targets.is_empty()).then_some(targets);
        let id = cutsub_speech::capcut::job_id();
        self.cloud_job = id;
        self.cloud_stage = t("capcut.submitting");
        self.landing = self
            .clip
            .as_ref()
            .and_then(|id| studio.clip(id))
            .map(doc_view::start_s)
            .unwrap_or(f64::from(studio.playhead));
        self.running = true;
        self.message.clear();
        self.pace = Pace::default();
        let epoch = crate::host::project_epoch();
        spawn_long_in_project(
            move || {
                let progress = Arc::new(crate::panes::capcut::ProgressInbox::default());
                let output = job.run(move |p| {
                    if progress.offer(p) {
                        let progress = Arc::clone(&progress);
                        on_ui_in_project_publishing(
                            epoch,
                            move |studio, _, _| {
                                if let Some(p) = progress.take() {
                                    studio.handle(Msg::Speech(SpeechMsg::CapcutProgress(id, p)));
                                }
                            },
                            Studio::publish_speech_progress,
                        );
                    }
                })?;
                if output.len() != request.texts.len() {
                    return Err(Halt::from("CapCut returned incomplete audio"));
                }
                let summaries = output
                    .into_iter()
                    .map(|audio| media::probe(&audio.path))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok::<_, Halt>(summaries)
            },
            move |studio, _, _, result| {
                studio.handle(Msg::Speech(SpeechMsg::CapcutFinished(id, Box::new(result))))
            },
        );
    }

    fn finish_capcut(
        &mut self,
        id: u64,
        result: Box<Result<Vec<MediaSummary>, Halt>>,
        studio: &mut Studio,
    ) {
        if !self.accept_completion(id) {
            return;
        }
        self.running = false;
        let targets = self.cloud_targets.take();
        match *result {
            Ok(summaries) => {
                let starts: Vec<f64> = targets
                    .as_ref()
                    .map(|targets| targets.iter().map(|target| target.start).collect())
                    .unwrap_or_else(|| vec![self.landing]);
                if summaries.len() != starts.len() {
                    self.message = "CapCut returned incomplete audio".into();
                    return;
                }
                let added = summaries.len();
                studio.flush_commit();
                let Some(document) = studio.session.as_ref().map(|session| session.document())
                else {
                    return;
                };
                let command = match narration_batch(
                    &document,
                    summaries
                        .into_iter()
                        .zip(starts)
                        .map(|(summary, start)| (summary.to_new_media(), start))
                        .collect(),
                    self.style.and_then(|row| STYLES.get(row)),
                ) {
                    Ok(command) => command,
                    Err(error) => {
                        self.message = error;
                        return;
                    }
                };
                if studio.apply(command).is_none() {
                    self.message = "CapCut audio could not be placed on the timeline".into();
                    return;
                }
                self.open = false;
                if added > 0 {
                    studio.notify(&t("speech.voiceAddedTimeline"), false);
                }
            }
            // Asked for: the sheet is already on its way down.
            Err(Halt::Cancelled) => self.open = false,
            // Closed while it ran: the panel is not there to say
            // it, so the notice does, and the panel too next time.
            Err(Halt::Failed(error)) => {
                let error = if error == cutsub_speech::capcut::INVALID_TTS_TEXT_ERROR {
                    t("capcut.invalidTtsText")
                } else {
                    error
                };
                if !self.open {
                    studio.notify(&error, true);
                }
                self.message = error;
            }
        }
    }
    /// Applies one message. The studio is the rest of the window; while
    /// this runs the studio's copy of the pane is a blank it must not read.
    pub fn update(&mut self, msg: SpeechMsg, studio: &mut Studio) {
        match msg {
            SpeechMsg::InspectorOpened => {
                if self.running {
                    self.inspector = true;
                    self.open = true;
                    return;
                }
                if !self.open || self.selection != studio.selection {
                    self.update(SpeechMsg::Open, studio);
                }
                self.inspector = true;
                self.selection = studio.selection.clone();
                self.refresh_inspector_targets(selected_speech_targets(studio));
            }
            // A reading in progress is shown as it is when the panel is
            // asked for again: closing it never stopped the reading.
            SpeechMsg::Open if self.running => self.open = true,
            SpeechMsg::Open => {
                let inspector = !studio.compact
                    && !studio.meters.phone
                    && studio.dock.contains(PaneKind::Inspector)
                    && studio
                        .edit_targets()
                        .iter()
                        .any(|id| studio.clip(id).and_then(doc_view::title).is_some());
                let title = studio.sole_selection().and_then(|id| {
                    let clip = studio.clip(&id)?;
                    let words = doc_view::title(clip)?.content.clone();
                    Some((id, words))
                });
                let installed = installed(&studio.settings.voices);
                let model = installed.iter().position(|model| model.active).unwrap_or(0);
                let family = installed
                    .get(model)
                    .map(|model| family_of(&model.id))
                    .unwrap_or_default();
                *self = SpeechPane {
                    inspector,
                    selection: studio.selection.clone(),
                    open: true,
                    clip: title.as_ref().map(|(id, _)| id.clone()),
                    text: title.map(|(_, words)| words).unwrap_or_default(),
                    voice: 0,
                    model: if studio.prefs.capcut_tts {
                        installed.len()
                            + usize::from(
                                studio.prefs.capcut.backend == cutsub_speech::capcut::Backend::Pc,
                            )
                    } else {
                        model
                    },
                    cloud: studio.prefs.capcut_tts,
                    cloud_voice_id: studio.prefs.capcut_voice_id.clone(),
                    family,
                    speed: 1.0,
                    use_sample: false,
                    sample: 0,
                    reference_start: 0.0,
                    speakers: std::mem::take(&mut self.speakers),
                    timings: std::mem::take(&mut self.timings),
                    saved: std::mem::take(&mut self.saved),
                    new_voice: std::mem::take(&mut self.new_voice),
                    pictures: std::mem::take(&mut self.pictures),
                    ..SpeechPane::default()
                };
                self.set_targets(selected_speech_targets(studio));
                // The voice chosen last time, if the model reads with it;
                // and the selected clip's recording as the sample to start
                // from, since that is the voice most likely wanted.
                let wanted = studio.prefs.tts_voice;
                self.voice = self.voice_row(wanted);
                self.sample = self.default_sample(studio);
                if inspector {
                    studio.inspector_jump = (studio.inspector_jump.0 + 1, "Text", "Speech");
                }
            }
            SpeechMsg::OpenWith(choice) => {
                if !self.running {
                    self.update(SpeechMsg::Open, studio);
                    self.choose(choice, studio);
                } else {
                    self.open = true;
                }
            }
            SpeechMsg::SaveNameEdited(name) => self.save_name = name,
            SpeechMsg::PicturePicked(path) => self.save_picture = Some(path),
            SpeechMsg::SaveVoice => self.save_voice(studio),
            SpeechMsg::VoiceSaved(result) => {
                self.saving = false;
                match *result {
                    Ok(voice) => {
                        self.reload_saved(studio);
                        // Read in it from here on: it is the voice that
                        // was being read in, now under its name.
                        self.saved_voice = self.saved.iter().position(|held| held.id == voice.id);
                        if self.saved_voice.is_some() {
                            self.use_sample = false;
                        }
                        self.save_name.clear();
                        self.save_picture = None;
                        studio.notify(&tf("voices.saved", &[&voice.name]), false);
                    }
                    Err(error) => self.message = error,
                }
            }
            SpeechMsg::ForgetVoice(id) => {
                let Some(voice) = self.saved.iter().find(|voice| voice.id == id).cloned() else {
                    return;
                };
                match voices::remove(&voice) {
                    Ok(()) => {
                        self.saved_voice = None;
                        self.reload_saved(studio);
                        studio.notify(&tf("voices.removed", &[&voice.name]), false);
                    }
                    Err(error) => studio.notify(&error, true),
                }
            }
            SpeechMsg::ImportVoice(source) => self.import_voice(source),
            SpeechMsg::VoiceHeard(source, heard) => {
                // An answer about a recording the sheet has since let go
                // of is not the sheet's.
                let sheet = &mut self.new_voice;
                if !sheet.open || sheet.source != source {
                    return;
                }
                sheet.listening = false;
                match *heard {
                    Ok(heard) => {
                        sheet.duration = heard.duration;
                        sheet.start = heard.start;
                        sheet.found = heard.start;
                    }
                    // Nothing to keep a voice from: the sheet goes, and
                    // the notice says why.
                    Err(error) => {
                        self.new_voice = NewVoice::default();
                        studio.notify(&error, true);
                    }
                }
            }
            SpeechMsg::NewVoiceNameEdited(name) => self.new_voice.name = name,
            SpeechMsg::NewVoiceDescriptionEdited(text) => self.new_voice.description = text,
            SpeechMsg::NewVoiceStartChanged(seconds) => {
                let sheet = &mut self.new_voice;
                // Held short of the end, as the speech sheet's start is,
                // so there is always a second of sound left to keep.
                sheet.start = if seconds.is_finite() {
                    f64::from(seconds).clamp(0.0, (sheet.duration - 1.0).max(0.0))
                } else {
                    sheet.found
                }
            }
            SpeechMsg::NewVoicePicturePicked(path) => self.new_voice.picture = Some(path),
            SpeechMsg::NewVoiceSave => self.save_new_voice(studio),
            SpeechMsg::NewVoiceSaved(result) => {
                self.new_voice.saving = false;
                match *result {
                    Ok(voice) => {
                        self.new_voice = NewVoice::default();
                        // The new voice lands at the head of the list, so
                        // the one this sheet reads in is found again by
                        // its id rather than kept by its row.
                        let chosen = self
                            .saved_voice
                            .and_then(|row| self.saved.get(row))
                            .map(|held| held.id.clone());
                        self.reload_saved(studio);
                        self.saved_voice =
                            chosen.and_then(|id| self.saved.iter().position(|held| held.id == id));
                        studio.notify(&tf("voices.saved", &[&voice.name]), false);
                    }
                    Err(error) => studio.notify(&error, true),
                }
            }
            SpeechMsg::NewVoiceClose => {
                if !self.new_voice.saving {
                    self.new_voice = NewVoice::default();
                }
            }
            SpeechMsg::ClearStyle => self.style = None,
            SpeechMsg::Close => self.open = false,
            SpeechMsg::TextEdited(text) => self.edit_text(text),
            // The row past the named voices is "Clone from a sample…":
            // the sample switch, turned on from where a voice is chosen.
            // Past them, the saved voices, for a model that reads in one.
            SpeechMsg::CapcutFilter(query) => self.cloud_filter = query,
            SpeechMsg::VoiceChanged(index) if self.cloud => {
                if let Some(voice) = self.cloud_voices().get(index.max(0) as usize) {
                    self.cloud_voice_id = Some(voice.id.clone());
                    studio.prefs.capcut_voice_id = self.cloud_voice_id.clone();
                    studio.prefs.save(&studio.host.dirs);
                }
            }
            SpeechMsg::VoiceChanged(index) => {
                let index = index.max(0) as usize;
                let named = self.offered().len();
                let saved = self.saved_offered();
                if index < named {
                    self.voice = index;
                    self.saved_voice = None;
                } else if index < named + saved {
                    self.saved_voice = Some(index - named);
                } else if self.sample_voice().is_some() {
                    self.use_sample = true;
                }
            }
            SpeechMsg::ModelChanged(index) => {
                self.model = index.max(0) as usize;
                let local_count = installed(&studio.settings.voices).len();
                self.cloud = self.model >= local_count;
                studio.prefs.capcut_tts = self.cloud;
                self.saved_voice = None;
                self.use_sample = false;
                if self.cloud {
                    studio.prefs.capcut.backend = if self.model == local_count {
                        cutsub_speech::capcut::Backend::Web
                    } else {
                        cutsub_speech::capcut::Backend::Pc
                    };
                }
                studio.prefs.save(&studio.host.dirs);
                // Another model may read with other voices: the list is
                // rebuilt, and the row points at a voice on it.
                let chosen = self.offered().get(self.voice).map(|voice| voice.id);
                self.family = installed(&studio.settings.voices)
                    .get(self.model)
                    .map(|model| family_of(&model.id))
                    .unwrap_or_default();
                self.voice = self.voice_row(chosen);
                if self.sample_voice().is_none() {
                    self.saved_voice = None;
                }
            }
            SpeechMsg::SpeedChanged(speed) => {
                self.speed = if speed.is_finite() {
                    speed.clamp(SPEEDS.0, SPEEDS.1)
                } else {
                    1.0
                }
            }
            SpeechMsg::ReferenceStartChanged(seconds) => {
                self.reference_start = if seconds.is_finite() {
                    f64::from(seconds.max(0.0))
                } else {
                    0.0
                }
            }
            SpeechMsg::UseSampleChanged(on) => self.use_sample = on,
            SpeechMsg::SampleChanged(index) => {
                self.sample = index.max(0) as usize;
                self.reference_start = 0.0;
            }
            SpeechMsg::Begin => self.run(studio),
            SpeechMsg::Cancel => {
                studio.host.speech.cancel();
                studio.host.capcut.cancel_tts();
                self.cloud_job = 0;
                self.cloud_scope = None;
                self.running = false;
                self.open = false;
            }
            SpeechMsg::Progress(id, stage) => {
                if self.running && self.cloud_job == id {
                    self.pace.report(stage);
                }
            }
            SpeechMsg::CapcutProgress(id, p) => {
                if self.cloud_job == id && self.running {
                    self.cloud_stage = crate::panes::capcut::stage(&p.stage);
                    self.pace.report(JobStage::Working {
                        done: p.completed as f32 / p.total.max(1) as f32,
                        next: p.completed as f32 / p.total.max(1) as f32,
                    });
                }
            }
            SpeechMsg::CapcutFinished(id, result) => {
                if self.cloud_job == id && self.running {
                    studio.flush_commit();
                    let current = self
                        .cloud_scope
                        .take()
                        .is_some_and(|snapshot| snapshot.is_current(studio.committed()));
                    let result = if current {
                        result
                    } else {
                        Box::new(Err(Halt::from(t("capcut.clipChanged"))))
                    };
                    self.finish_capcut(id, result, studio);
                }
            }
            SpeechMsg::Finished(id, result) => {
                if !self.accept_completion(id) {
                    return;
                }
                self.running = false;
                if let (Ok(_), Some((model, chars))) = (result.as_ref(), self.reading.take()) {
                    self.timings.keep(&model, self.pace.learned(chars));
                }
                match *result {
                    Ok(summary) => {
                        // Marked as read aloud: the bin shelves it under
                        // Generated › Speech, apart from the imports.
                        let mut media = summary.to_new_media();
                        media.origin = Some(MediaOrigin::Speech);
                        let created = studio.apply(Command::AddMedia { media });
                        let media_id = created.and_then(|id| id.typed::<MediaId>()).or_else(|| {
                            doc_view::media_at_path(studio.committed(), &summary.path)
                                .map(|(id, _)| id)
                        });
                        self.open = false;
                        if let Some(media) = media_id {
                            let clip = studio.apply(Command::AddClipAtFirstFree {
                                media,
                                start: doc_view::tick(self.landing),
                            });
                            // In a style: its effects on the clip, as the
                            // library would put them there.
                            if let (Some(item), Some(style)) = (
                                clip.and_then(|id| id.typed::<ItemId>()),
                                self.style.and_then(|row| STYLES.get(row)),
                            ) {
                                studio.apply(Command::UpdateClip {
                                    item,
                                    patch: ItemPatch {
                                        filters: Some(
                                            style
                                                .effects
                                                .iter()
                                                .map(|id| doc_view::new_effect(id))
                                                .collect(),
                                        ),
                                        ..ItemPatch::default()
                                    },
                                });
                            }
                            studio.notify(&t("speech.voiceAddedTimeline"), false);
                        }
                    }
                    // Asked for: the sheet is already on its way down.
                    Err(Halt::Cancelled) => self.open = false,
                    // Closed while it ran: the panel is not there to say
                    // it, so the notice does, and the panel too next time.
                    Err(Halt::Failed(error)) => {
                        if !self.open {
                            studio.notify(&error, true);
                        }
                        self.message = error;
                    }
                }
            }
        }
    }

    /// Reads the script on a worker: the WAV lands in the bin and on the
    /// timeline, at the title's start or at the playhead.
    fn run(&mut self, studio: &mut Studio) {
        if self.running {
            return;
        }
        if !self.refresh_inspector_targets(selected_speech_targets(studio)) {
            self.message = t("speech.nothingToReadYet");
            return;
        }
        if self.cloud {
            self.run_capcut(studio);
            return;
        }
        let text = self.text.trim().to_owned();
        if text.is_empty() {
            self.message = t("speech.nothingToReadYet");
            return;
        }
        let Some((model, megabytes)) = installed(&studio.settings.voices)
            .get(self.model)
            .map(|model| (model.id.clone(), model.megabytes))
        else {
            self.message = t("speech.downloadVoiceModelFirst");
            return;
        };
        // A sample voice is a recording of the sheet's choosing, handed over
        // as the request's reference under the family's own id for one.
        // Otherwise the voice is one the model names.
        let saved = self
            .saved_voice
            .filter(|_| !self.use_sample)
            .and_then(|row| self.saved.get(row));
        let (voice, reference) = if let Some(saved) = saved {
            let Some(voice) = self.sample_voice() else {
                self.message = t("speech.needsCloningModel");
                return;
            };
            (
                voice,
                Some(Reference {
                    path: saved.sample().to_string_lossy().into_owned(),
                    start: 0.0,
                }),
            )
        } else if self.use_sample {
            let Some(voice) = self.sample_voice() else {
                self.message = t("speech.modelReadsOnlyOwn");
                return;
            };
            let Some(sample) = self.sample_media(studio).cloned() else {
                self.message = t("speech.pickSampleVoice");
                return;
            };
            let start = self.reference_offset(length_of(&sample));
            (
                voice,
                Some(Reference {
                    path: sample.path,
                    start,
                }),
            )
        } else {
            let Some(voice) = self.offered().get(self.voice).map(|speaker| speaker.id) else {
                self.message = t("speech.noVoiceRead");
                return;
            };
            (voice, None)
        };
        let Some(project) = studio
            .session
            .as_ref()
            .map(|session| session.path().to_owned())
        else {
            return;
        };
        // Remembered: the voice chosen is the voice wanted next time. A
        // sample is a recording in one project, and is not.
        if !self.use_sample && saved.is_none() {
            studio.prefs.tts_voice = Some(voice);
            studio.prefs.save(&studio.host.dirs);
        }
        self.landing = self
            .clip
            .as_ref()
            .and_then(|id| studio.clip(id))
            .map(doc_view::start_s)
            .unwrap_or(f64::from(studio.playhead));
        // The read as the bar lays it out: the model loaded unless it
        // still is, the recording the voice comes from read in (the
        // phone's voice has none), and the reading at the pace the last
        // read with this model measured, or the model's usual pace.
        let chars = text.chars().count() as f32;
        let learned = self.timings.get(&model);
        let loaded = studio.host.speech.loaded_model().as_deref() == Some(model.as_str());
        let load = if loaded {
            0.0
        } else {
            learned.load.unwrap_or(0.5 + megabytes / 150.0)
        };
        let per_char = learned
            .per_unit
            .unwrap_or(reading_pace(self.family) / CHARS_PER_SECOND / self.rate());
        let mut plan = vec![(Stage::Loading, load)];
        if self.family == Family::Chatterbox {
            plan.push((Stage::Reading, 0.3));
        }
        plan.push((Stage::Working, chars * per_char));
        self.pace = Pace::new(plan);
        self.reading = Some((model.clone(), chars));
        let request = cutsub_speech::tts::SpeakRequest {
            model_id: model,
            voice,
            reference,
            text,
            speed: self.rate(),
            project,
        };
        let dirs = studio.host.dirs.clone();
        let speech = Arc::clone(&studio.host.speech);
        self.running = true;
        self.message.clear();
        let id = cutsub_speech::capcut::job_id();
        self.cloud_job = id;
        let epoch = crate::host::project_epoch();
        spawn_long_in_project(
            move || {
                let spoken = speech.speak(&dirs, &request, move |stage| {
                    on_ui_in_project(epoch, move |studio, _, _| {
                        studio.handle(Msg::Speech(SpeechMsg::Progress(id, stage)));
                    });
                })?;
                let summary = media::probe(&spoken.path)?;
                Ok::<_, Halt>(summary)
            },
            move |studio, _, _, result| {
                studio.handle(Msg::Speech(SpeechMsg::Finished(id, Box::new(result))))
            },
        );
    }

    /// What the sheet's script would take to say, for the line under it.
    fn estimate(&self, studio: &Studio) -> String {
        let chars = self.text.trim().chars().count();
        if chars == 0 {
            return t("speech.nothingToReadYet");
        }
        let seconds = chars as f32 / CHARS_PER_SECOND / self.rate();
        let whole = seconds.round() as i32;
        let voice = if self.use_sample {
            self.sample_media(studio)
                .map(|sample| sample.name.clone())
                .unwrap_or_default()
        } else if let Some(saved) = self.saved_voice.and_then(|row| self.saved.get(row)) {
            saved.name.clone()
        } else {
            self.offered()
                .get(self.voice)
                .map(|speaker| voice_label(&speaker.name).0)
                .unwrap_or_default()
        };
        tf(
            "speech.aboutInCharacters",
            &[&(whole / 60), &format!("{:02}", whole % 60), &voice, &chars],
        )
    }

    /// Whether the chosen model reads at a speed of the sheet's choosing.
    /// Chatterbox does not: it reads at its own pace, and the sheet does
    /// not offer what the engine would ignore.
    pub fn reads_at_a_pace(&self) -> bool {
        self.cloud || self.family != Family::Chatterbox
    }

    /// The rate the request carries: the slider's, or 1 for a model that
    /// reads at its own.
    fn rate(&self) -> f32 {
        if self.reads_at_a_pace() {
            self.speed
        } else {
            1.0
        }
    }

    /// The id under which the chosen model reads in a recording of the
    /// sheet's choosing; None for a model that reads only with its own
    /// speakers.
    fn sample_voice(&self) -> Option<i32> {
        if self.cloud {
            return None;
        }
        match self.family {
            Family::System => None,
            Family::Chatterbox => Some(CHATTERBOX_CLONE),
        }
    }

    /// The recordings a voice can be taken from: everything in the bin with
    /// sound in it, in the bin's order.
    pub fn samples<'a>(&self, studio: &'a Studio) -> Vec<(MediaId, &'a Media)> {
        self.sample_sources(studio.committed())
    }

    fn sample_sources<'a>(&self, doc: &'a cutsub_doc::model::Model) -> Vec<(MediaId, &'a Media)> {
        if self.sample_voice().is_none() {
            return Vec::new();
        }
        doc_view::bin(doc)
            .filter(|(_, item)| item.has_sound)
            .collect()
    }

    /// The chosen sample.
    fn sample_media<'a>(&self, studio: &'a Studio) -> Option<&'a Media> {
        self.samples(studio)
            .get(self.sample)
            .map(|(_, media)| *media)
    }

    /// The row to open the sample list on: the selected clip's recording,
    /// when one clip with sound in it is selected, else the first.
    fn default_sample(&self, studio: &Studio) -> usize {
        let selected = studio
            .sole_selection()
            .and_then(|id| studio.clip(&id))
            .filter(|clip| matches!(studio.kind(clip), Kind::Video | Kind::Audio))
            .and_then(doc_view::media_id);
        // Initial selection is independent of the current provider's hidden
        // picker: changing from CapCut to local cloning keeps this recording.
        sample_selection::selected_row(
            doc_view::bin(studio.committed())
                .filter(|(_, item)| item.has_sound)
                .map(|(id, _)| id),
            selected,
        )
    }

    /// How far into a recording of `duration` the voice is taken from: what
    /// the sheet asked for, held short of the end so there is always at
    /// least a second of sound left to listen to.
    fn reference_offset(&self, duration: f64) -> f64 {
        self.reference_start.clamp(0.0, (duration - 1.0).max(0.0))
    }

    /// The voices the chosen model reads with, in table order.
    pub fn offered(&self) -> Vec<&VoiceInfo> {
        // The family's clone id is not a voice to pick from a list: it is
        // what a sample is sent under, and the sample switch offers it.
        self.speakers
            .iter()
            .filter(|speaker| speaker.family == self.family && !is_clone(speaker.id))
            .collect()
    }

    /// The row of `wanted` among the offered voices, or of the family's
    /// default, or the first.
    fn voice_row(&self, wanted: Option<i32>) -> usize {
        let offered = self.offered();
        let default = match self.family {
            Family::System => DEFAULT_SYSTEM_VOICE,
            Family::Chatterbox => DEFAULT_CHATTERBOX_VOICE,
        };
        wanted
            .and_then(|id| offered.iter().position(|voice| voice.id == id))
            .or_else(|| offered.iter().position(|voice| voice.id == default))
            .unwrap_or(0)
    }

    /// How many saved voices the voice list offers: all of them for a
    /// model that reads in a recording, none for one that does not.
    fn saved_offered(&self) -> usize {
        if self.clone_row() {
            self.saved.len()
        } else {
            0
        }
    }

    /// The saved voices the list offers.
    fn saved_rows(&self) -> &[SavedVoice] {
        &self.saved[..self.saved_offered()]
    }

    /// The voice list's rows: each offered voice's name, then the user's
    /// saved voices, and last, for a model that reads in a recording, the
    /// row that clones one.
    pub fn speaker_rows(&self) -> Vec<SharedString> {
        if self.cloud {
            return self
                .cloud_voices()
                .iter()
                .map(|v| v.name.as_str().into())
                .collect();
        }
        self.offered()
            .iter()
            .map(|speaker| voice_label(&speaker.name).0.into())
            .chain(
                self.saved_rows()
                    .iter()
                    .map(|voice| voice.name.as_str().into()),
            )
            .chain(self.clone_row().then(|| t("speech.cloneFromSample").into()))
            .collect()
    }

    /// The voice list's second lines: each voice's accent and gender, or
    /// where a Pocket voice comes from.
    pub fn speaker_detail_rows(&self) -> Vec<SharedString> {
        if self.cloud {
            return self
                .cloud_voices()
                .iter()
                .map(|v| v.language.as_str().into())
                .collect();
        }
        self.offered()
            .iter()
            .map(|speaker| voice_label(&speaker.name).1.into())
            .chain(
                self.saved_rows()
                    .iter()
                    .map(|_| t("speech.savedVoice").into()),
            )
            .chain(
                self.clone_row()
                    .then(|| t("speech.fromRecordingInBin").into()),
            )
            .collect()
    }

    /// The voice list's avatars: a voice's picture where it has one, else
    /// the first letter of its name in the colour its name picks; and a
    /// plain mark for the clone row, which is nobody yet.
    pub fn speaker_avatar_rows(&self) -> Vec<crate::ui::AvatarData> {
        if self.cloud {
            return self
                .cloud_voices()
                .iter()
                .map(|v| crate::ui::AvatarData {
                    letter: avatar_letter(&v.name).into(),
                    hue: avatar_hue(&v.name),
                    ..Default::default()
                })
                .collect();
        }
        self.offered()
            .iter()
            .map(|speaker| {
                let name = voice_label(&speaker.name).0;
                let picture = speaker
                    .avatar
                    .as_deref()
                    .and_then(|path| slint::Image::load_from_path(path.as_ref()).ok());
                crate::ui::AvatarData {
                    letter: avatar_letter(&name).into(),
                    hue: avatar_hue(&name),
                    pictured: picture.is_some(),
                    picture: picture.unwrap_or_default(),
                }
            })
            .chain(
                self.saved_rows()
                    .iter()
                    .map(|voice| self.saved_avatar(voice)),
            )
            .chain(self.clone_row().then(|| crate::ui::AvatarData {
                letter: "+".into(),
                hue: -1,
                ..Default::default()
            }))
            .collect()
    }

    /// Whether the voice list ends in "Clone from a sample…": the model
    /// reads in a recording, so one can stand in for a named voice.
    fn clone_row(&self) -> bool {
        self.sample_voice().is_some()
    }

    /// The model list's second lines: what each model is for, in a few
    /// words, since which one is chosen decides everything under it.
    pub fn model_detail_rows(&self, studio: &Studio) -> Vec<SharedString> {
        installed(&studio.settings.voices)
            .iter()
            .map(|model| match family_of(&model.id) {
                Family::System => t("speech.builtInSpeakersFast"),
                Family::Chatterbox => t("speech.studioVoiceSlow"),
            })
            .map(SharedString::from)
            .chain(
                cutsub_speech::capcut::provider_labels()
                    .iter()
                    .map(|_| SharedString::from(t("capcut.internet"))),
            )
            .collect()
    }

    /// The sample list's rows: each recording's name.
    pub fn sample_rows(&self, studio: &Studio) -> Vec<SharedString> {
        self.samples(studio)
            .iter()
            .map(|(_, item)| item.name.as_str().into())
            .collect()
    }

    /// The sample list's pictures: each recording's envelope as path
    /// commands, the same drawing the bin's card and the timeline's clip
    /// make of it, or empty while the peaks have not been read yet.
    pub fn sample_wave_rows(&self, studio: &Studio) -> Vec<SharedString> {
        self.samples(studio)
            .iter()
            .map(|(id, item)| {
                let id = id.to_string();
                studio
                    .media
                    .waveform(&id, length_of(item) as f32, studio.peaks.get(&id))
            })
            .collect()
    }

    /// The sample list's second column: how long each recording is.
    pub fn sample_detail_rows(&self, studio: &Studio) -> Vec<SharedString> {
        self.samples(studio)
            .iter()
            .map(|(_, item)| {
                let whole = length_of(item).round() as i64;
                format!("{}:{:02}", whole / 60, whole % 60).into()
            })
            .collect()
    }

    /// The sheet as Slint shows it.
    pub fn data(&self, studio: &Studio) -> SpeechSheetData {
        let sample = self.sample_media(studio);
        let length = sample.map_or(0.0, length_of);
        let named = self.offered().len();
        SpeechSheetData {
            // The sheet, which is up only while the dock is not showing the
            // tool as its pane.
            open: self.open
                && !studio.dock.contains(PaneKind::Speech)
                && !(self.inspector
                    && !studio.compact
                    && !studio.meters.phone
                    && studio.dock.contains(PaneKind::Inspector)),
            text: self.text.as_str().into(),
            cloud: self.cloud,
            cloud_filter: self.cloud_filter.as_str().into(),
            voice: if self.cloud {
                self.cloud_voices()
                    .iter()
                    .position(|v| Some(&v.id) == self.cloud_voice_id.as_ref())
                    .map_or(-1, |i| i as i32)
            } else {
                self.saved_voice
                    .filter(|row| *row < self.saved_offered())
                    .map_or(self.voice, |row| named + row) as i32
            },
            voice_count: if self.cloud {
                self.cloud_voices().len() as i32
            } else {
                (named + self.saved_offered()) as i32
            },
            style: self
                .style
                .and_then(|row| STYLES.get(row))
                .map(|style| (style.name)())
                .unwrap_or_default()
                .into(),
            save_name: self.save_name.as_str().into(),
            save_picture: self
                .save_picture
                .as_ref()
                .and_then(|path| path.file_name())
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
                .into(),
            saving: self.saving,
            model: crate::panes::capcut::model_row(
                installed(&studio.settings.voices).len(),
                self.model,
                self.cloud,
                studio.prefs.capcut.backend,
            ),
            family: if self.cloud {
                0
            } else {
                match self.family {
                    Family::System => 0,
                    Family::Chatterbox => 2,
                }
            },
            speed: self.speed,
            samples_offered: self.sample_voice().is_some(),
            use_sample: self.use_sample,
            sample: self.sample as i32,
            sample_name: sample
                .map(|item| item.name.as_str())
                .unwrap_or_default()
                .into(),
            reference_length: length as f32,
            reference_start: self.reference_offset(length) as f32,
            running: self.running,
            progress: self.pace.floor,
            ceiling: self.pace.ceiling,
            step: self.pace.step,
            left: self.pace.left,
            stage: if self.cloud {
                self.cloud_stage.clone()
            } else {
                match self.pace.stage() {
                    Some(Stage::Reading) => t("speech.readingTheSample"),
                    Some(Stage::Working) => t("speech.generatingVoice"),
                    _ => t("speech.loadingTheModel"),
                }
            }
            .into(),
            ready: self.cloud || !installed(&studio.settings.voices).is_empty(),
            estimate: self.estimate(studio).into(),
            message: self.message.as_str().into(),
        }
    }
}

/// Prepare all generated audio in one native transaction, without refreshing the live UI per file.
fn narration_batch(
    document: &cutsub_doc::Document<cutsub_doc::model::Model>,
    audio: Vec<(Media, f64)>,
    style: Option<&VoiceStyle>,
) -> Result<Command, String> {
    let mut draft = document.begin("CapCut narration", cutsub_doc::Origin(0));
    let mut commands = Vec::with_capacity(audio.len() * 3);
    for (mut media, start) in audio {
        media.origin = Some(MediaOrigin::Speech);
        let add_media = Command::AddMedia { media };
        let id = cutsub_doc::commands::apply(&mut draft, &add_media)
            .map_err(|error| error.to_string())?
            .created
            .and_then(|id| id.typed::<MediaId>())
            .ok_or("CapCut audio could not be added to the project")?;
        commands.push(add_media);
        let add_clip = Command::AddClipAtFirstFree {
            media: id,
            start: doc_view::tick(start),
        };
        let item = cutsub_doc::commands::apply(&mut draft, &add_clip)
            .map_err(|error| error.to_string())?
            .created
            .and_then(|id| id.typed::<ItemId>())
            .ok_or("CapCut audio could not be placed on the timeline")?;
        commands.push(add_clip);
        if let Some(style) = style {
            let update = Command::UpdateClip {
                item,
                patch: ItemPatch {
                    filters: Some(
                        style
                            .effects
                            .iter()
                            .map(|id| doc_view::new_effect(id))
                            .collect(),
                    ),
                    ..ItemPatch::default()
                },
            };
            cutsub_doc::commands::apply(&mut draft, &update).map_err(|error| error.to_string())?;
            commands.push(update);
        }
    }
    Ok(Command::Batch { commands })
}

/// `tag` written into `text` at byte offset `at` - the caret, as the script
/// box reports it - with a space on whichever side is against a word, so
/// `[laugh]` lands as a word of its own and never as the tail of one. An
/// offset inside a character steps back to the character's start; one past
/// the end is the end. A trailing space is always written when the tag is
/// not already followed by one, so the caller can put the caret after it.
fn selected_speech_targets(studio: &Studio) -> Vec<SpeechTarget> {
    ordered_speech_targets(
        studio
            .selection
            .iter()
            .filter_map(|id| {
                let clip = studio.clip(id)?;
                let title = doc_view::title(clip)?;
                Some(SpeechTarget::new(
                    id.clone(),
                    title.content.clone(),
                    doc_view::start_s(clip),
                ))
            })
            .collect(),
    )
}

pub fn insert_tag(text: &str, tag: &str, at: usize) -> String {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    let (before, after) = text.split_at(at);
    let lead = if before.is_empty() || before.ends_with(char::is_whitespace) {
        ""
    } else {
        " "
    };
    let trail = if after.starts_with(char::is_whitespace) {
        ""
    } else {
        " "
    };
    format!("{before}{lead}{tag}{trail}{after}")
}

impl SpeechPane {
    /// The sheet, closed, with the voices saved on this machine.
    pub fn with_saved(dirs: &cutsub_host::AppDirs) -> SpeechPane {
        SpeechPane {
            saved: voices::list(&voices::dir_in(dirs)),
            ..SpeechPane::default()
        }
    }

    /// The saved voices, read from disk again.
    pub fn reload_saved(&mut self, studio: &Studio) {
        self.saved = voices::list(&voices::dir_in(&studio.host.dirs));
        self.pictures.borrow_mut().clear();
        if self.saved_voice.is_some_and(|row| row >= self.saved.len()) {
            self.saved_voice = None;
        }
    }

    /// The sheet, just opened, on what the Audio page's card names.
    fn choose(&mut self, choice: VoiceChoice, studio: &Studio) {
        let models = installed(&studio.settings.voices);
        let pick_model = |pane: &mut SpeechPane, row: usize| {
            pane.model = row;
            pane.family = models
                .get(row)
                .map(|model| family_of(&model.id))
                .unwrap_or_default();
        };
        match choice {
            VoiceChoice::Builtin(id) => {
                let Some(family) = voice_family(id) else {
                    return;
                };
                if self.family != family {
                    match models
                        .iter()
                        .position(|model| family_of(&model.id) == family)
                    {
                        Some(row) => pick_model(self, row),
                        None => {
                            self.message = t("speech.downloadModelForVoice");
                            return;
                        }
                    }
                }
                self.voice = self.voice_row(Some(id));
            }
            VoiceChoice::Saved(id) => {
                if self.sample_voice().is_none() {
                    match models
                        .iter()
                        .position(|model| family_of(&model.id) == Family::Chatterbox)
                    {
                        Some(row) => pick_model(self, row),
                        None => {
                            self.message = t("speech.needsCloningModel");
                            return;
                        }
                    }
                }
                self.saved_voice = self.saved.iter().position(|voice| voice.id == id);
                self.use_sample = false;
            }
            VoiceChoice::Style(row) => self.style = (row < STYLES.len()).then_some(row),
        }
    }

    /// Keeps the sample being read in as a voice of the user's own, on a
    /// worker: a few seconds of it from where the sheet listens.
    fn save_voice(&mut self, studio: &mut Studio) {
        let name = self.save_name.trim().to_owned();
        if name.is_empty() || self.saving {
            return;
        }
        let Some(sample) = self.sample_media(studio).cloned() else {
            self.message = t("speech.pickSampleVoice");
            return;
        };
        let start = self.reference_offset(length_of(&sample));
        let picture = self.save_picture.clone();
        let dir = voices::dir_in(&studio.host.dirs);
        self.saving = true;
        self.message.clear();
        crate::host::spawn_long(
            move || {
                voices::save(
                    &dir,
                    &name,
                    std::path::Path::new(&sample.path),
                    start,
                    picture.as_deref(),
                    None,
                )
            },
            |studio, _, _, result| {
                studio.handle(Msg::Speech(SpeechMsg::VoiceSaved(Box::new(result))));
            },
        );
    }

    /// The New voice sheet on a recording just picked: named for its file,
    /// and listened to on a worker for where its voice is, the start held
    /// until that is known. A save under way keeps the sheet it is saving.
    fn import_voice(&mut self, source: PathBuf) {
        if self.new_voice.saving {
            return;
        }
        let name = source
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.new_voice = NewVoice {
            open: true,
            source: source.clone(),
            name,
            listening: true,
            ..NewVoice::default()
        };
        crate::host::spawn_long(
            move || {
                let heard = voices::listen(&source);
                (source, heard)
            },
            |studio, _, _, (source, heard)| {
                studio.handle(Msg::Speech(SpeechMsg::VoiceHeard(source, Box::new(heard))));
            },
        );
    }

    /// Keeps the New voice sheet's recording as a voice, on a worker: the
    /// few seconds from where the sheet's start is, under its name, with
    /// its picture and its description.
    fn save_new_voice(&mut self, studio: &Studio) {
        let sheet = &mut self.new_voice;
        let name = sheet.name.trim().to_owned();
        if name.is_empty() || sheet.listening || sheet.saving {
            return;
        }
        let dir = voices::dir_in(&studio.host.dirs);
        let source = sheet.source.clone();
        let start = sheet.start;
        let picture = sheet.picture.clone();
        let description = sheet.description.clone();
        sheet.saving = true;
        crate::host::spawn_long(
            move || {
                voices::save(
                    &dir,
                    &name,
                    &source,
                    start,
                    picture.as_deref(),
                    Some(&description),
                )
            },
            |studio, _, _, result| {
                studio.handle(Msg::Speech(SpeechMsg::NewVoiceSaved(Box::new(result))));
            },
        );
    }

    /// The New voice sheet as Slint shows it.
    pub fn new_voice_data(&self) -> NewVoiceData {
        let sheet = &self.new_voice;
        let file_name = |path: &std::path::Path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        NewVoiceData {
            open: sheet.open,
            source: file_name(&sheet.source).into(),
            name: sheet.name.as_str().into(),
            description: sheet.description.as_str().into(),
            picture: sheet
                .picture
                .as_deref()
                .map(file_name)
                .unwrap_or_default()
                .into(),
            duration: sheet.duration as f32,
            start: sheet.start as f32,
            found: sheet.found as f32,
            listening: sheet.listening,
            saving: sheet.saving,
        }
    }
}

impl SpeechPane {
    /// A saved voice's avatar: its picture, or its initial in its colour.
    pub fn saved_avatar(&self, voice: &SavedVoice) -> crate::ui::AvatarData {
        let picture = voice
            .picture_path()
            .map(|path| {
                self.pictures
                    .borrow_mut()
                    .entry(voice.id.clone())
                    .or_insert_with(|| slint::Image::load_from_path(&path).unwrap_or_default())
                    .clone()
            })
            .filter(|image| image.size().width > 0);
        crate::ui::AvatarData {
            letter: avatar_letter(&voice.name).into(),
            hue: avatar_hue(&voice.name),
            pictured: picture.is_some(),
            picture: picture.unwrap_or_default(),
        }
    }
}

/// A voice's avatar as the Audio page draws it: its initial in the colour
/// its name picks.
pub fn letter_avatar(name: &str) -> crate::ui::AvatarData {
    crate::ui::AvatarData {
        letter: avatar_letter(name).into(),
        hue: avatar_hue(name),
        ..Default::default()
    }
}

/// A voice's name and its second line, as the voice list says them.
pub fn voice_names(name: &str) -> (String, String) {
    voice_label(name)
}

/// "af_heart" as a person would say it: the name, and the accent and
/// gender its prefix encodes; "bf_ruth" is Ruth, British, female.
fn voice_label(name: &str) -> (String, String) {
    if name == "chatterbox_clone" {
        return (
            t("speech.theSelectedClipsVoice"),
            t("speech.readsVoiceHeardClip"),
        );
    }
    let (prefix, rest) = name.split_once('_').unwrap_or(("", name));
    let mut chars = rest.chars();
    let title = match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    };
    let accent = match prefix.chars().next() {
        Some('a') => t("speech.american"),
        Some('b') => t("speech.british"),
        Some('e') => t("speech.spanish"),
        Some('f') => t("speech.french"),
        Some('h') => t("speech.hindi"),
        Some('i') => t("speech.italian"),
        Some('j') => t("speech.japanese"),
        Some('p') => t("speech.portuguese"),
        Some('z') => t("speech.chinese"),
        _ => String::new(),
    };
    let gender = match prefix.chars().nth(1) {
        Some('f') => t("speech.female"),
        Some('m') => t("speech.male"),
        _ => String::new(),
    };
    let detail = [accent, gender]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    (title, detail)
}

/// The letter a voice's avatar shows: the first of its first name.
fn avatar_letter(name: &str) -> String {
    name.split_whitespace()
        .next()
        .and_then(|first| first.chars().next())
        .map(|letter| letter.to_uppercase().collect())
        .unwrap_or_default()
}

/// Which of the avatar palette's eight hues a voice's name picks: a hash
/// of the name (FNV-1a), so a voice keeps its colour from run to run.
fn avatar_hue(name: &str) -> i32 {
    let hash = name
        .to_lowercase()
        .bytes()
        .fold(0x811c_9dc5_u32, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
        });
    (hash % 8) as i32
}

#[cfg(test)]
mod tests {
    use super::{
        SpeechTarget, avatar_hue, avatar_letter, insert_tag, ordered_speech_targets, voice_label,
    };

    #[test]
    fn only_a_sample_cloning_provider_builds_rows_for_a_large_audio_bin() {
        use crate::doc_view::bench::Bench;
        use cutsub_doc::model::MediaKind;
        let mut bench = Bench::new();
        for id in 0..1216 {
            bench.add_media(&format!("tts-{id}.wav"), MediaKind::Audio, 1.0);
        }
        bench.add_media("still.png", MediaKind::Image, 1.0);
        let mut pane = super::SpeechPane::default();
        pane.family = super::Family::Chatterbox;
        pane.cloud = true;
        assert!(
            pane.sample_sources(bench.doc()).is_empty(),
            "CapCut must not build 1216 hidden waveform rows"
        );
        pane.cloud = false;
        pane.family = super::Family::System;
        assert!(
            pane.sample_sources(bench.doc()).is_empty(),
            "system voices do not offer sample cloning"
        );
        pane.family = super::Family::Chatterbox;
        let samples = pane.sample_sources(bench.doc());
        assert_eq!(samples.len(), 1216);
        assert!(samples.iter().all(|(_, media)| media.has_sound));
    }

    #[test]
    fn capcut_audio_is_placed_as_one_atomic_batch_with_matching_starts_and_style() {
        use crate::doc_view::bench::Bench;
        use cutsub_doc::model::{Media, MediaKind, MediaOrigin};
        let mut bench = Bench::new();
        let before_items = bench.doc().items.len();
        let inputs: Vec<_> = (0..228)
            .map(|i| {
                (
                    Media {
                        path: format!("/synthetic/tts-{i}.wav"),
                        name: format!("tts-{i}"),
                        kind: MediaKind::Audio,
                        has_sound: true,
                        length: Some(crate::doc_view::len(1.0)),
                        ..Media::default()
                    },
                    i as f64 * 3.0,
                )
            })
            .collect();
        let started = std::time::Instant::now();
        let command =
            super::narration_batch(&bench.document, inputs, Some(&super::STYLES[0])).unwrap();
        assert!(matches!(
            &command,
            cutsub_doc::commands::Command::Batch { .. }
        ));
        assert_eq!(
            bench.doc().items.len(),
            before_items,
            "planning cannot mutate the open project"
        );
        bench.apply(&command);
        assert_eq!(bench.doc().media.len(), 228);
        assert_eq!(bench.doc().items.len(), before_items + 228);
        for (id, media) in bench.doc().media.iter() {
            assert_eq!(media.origin, Some(MediaOrigin::Speech));
            let i: usize = media.name.strip_prefix("tts-").unwrap().parse().unwrap();
            let item = bench.doc().items.iter().find(|(_, item)| matches!(&item.content, cutsub_doc::model::Content::Media(cut) if cut.media == id)).unwrap().1;
            assert_eq!(crate::doc_view::start_s(item), i as f64 * 3.0);
            assert_eq!(item.filters.len(), super::STYLES[0].effects.len());
        }
        eprintln!(
            "228-audio command planning and atomic application: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn inspector_reads_current_subtitles_even_when_the_selected_ids_are_unchanged() {
        let mut pane = super::SpeechPane::default();
        pane.inspector = true;
        pane.set_targets(vec![SpeechTarget::new("caption", "Before", 2.0)]);
        assert!(pane.refresh_inspector_targets(vec![SpeechTarget::new("caption", "After", 4.0),]));
        assert_eq!(pane.text, "After");
        assert_eq!(pane.clip.as_deref(), Some("caption"));
        assert_eq!(pane.targets[0].start, 4.0);
        assert!(pane.refresh_inspector_targets(vec![
            SpeechTarget::new("other", "Second", 9.0),
            SpeechTarget::new("caption", "After", 4.0),
        ]));
        assert_eq!(pane.text, "After\nSecond");
        assert!(pane.clip.is_none(), "a batch has separate caption anchors");
    }

    #[test]
    fn inspector_without_selected_text_cannot_reuse_a_previous_narration() {
        let mut pane = super::SpeechPane::default();
        pane.inspector = true;
        pane.clip = Some("old-caption".into());
        pane.set_targets(vec![SpeechTarget::new("old-caption", "Old script", 2.0)]);
        assert!(!pane.refresh_inspector_targets(Vec::new()));
        assert!(pane.text.is_empty());
        assert!(pane.targets.is_empty());
        assert!(pane.clip.is_none());
    }

    #[test]
    fn standalone_narration_keeps_its_editable_script() {
        let mut pane = super::SpeechPane::default();
        pane.text = "My narration".into();
        assert!(pane.refresh_inspector_targets(vec![SpeechTarget::new(
            "caption",
            "Selected subtitle",
            4.0
        ),]));
        assert_eq!(pane.text, "My narration");
    }

    #[test]
    fn punctuation_only_subtitles_are_omitted_but_words_and_numbers_are_kept() {
        let targets = ordered_speech_targets(vec![
            SpeechTarget::new("punctuation", "…?!", 1.0),
            SpeechTarget::new("dash", "—", 2.0),
            SpeechTarget::new("number", "2026", 3.0),
            SpeechTarget::new("words", "你好。", 4.0),
        ]);
        assert_eq!(
            targets.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            vec!["number", "words"]
        );
    }

    #[test]
    fn selected_subtitles_seed_a_readable_batch_and_edits_become_one_script() {
        let mut pane = super::SpeechPane::default();
        pane.set_targets(vec![
            SpeechTarget::new("later", "Second", 8.0),
            SpeechTarget::new("empty", "  ", 3.0),
            SpeechTarget::new("first", "First", 2.0),
        ]);
        assert_eq!(pane.text, "First\nSecond");
        assert_eq!(pane.targets.len(), 2);
        assert_eq!(pane.targets[0].start, 2.0);
        assert_eq!(pane.targets[1].start, 8.0);
        pane.edit_text("Edited narration".into());
        assert_eq!(pane.text, "Edited narration");
        assert!(pane.targets.is_empty(), "edited text is one narration");
    }

    #[test]
    fn selected_speech_targets_are_nonempty_and_timeline_ordered() {
        let targets = ordered_speech_targets(vec![
            SpeechTarget::new("c3", "  third  ", 3.0),
            SpeechTarget::new("c1", "", 1.0),
            SpeechTarget::new("c2", "second", 2.0),
            SpeechTarget::new("c0", "first", 2.0),
        ]);
        assert_eq!(
            targets,
            vec![
                SpeechTarget::new("c0", "first", 2.0),
                SpeechTarget::new("c2", "second", 2.0),
                SpeechTarget::new("c3", "  third  ", 3.0),
            ]
        );
    }

    #[test]
    fn speech_target_detects_changed_text_or_start() {
        let target = SpeechTarget::new("c1", "hello", 4.0);
        assert!(target.matches("hello", 4.0));
        assert!(!target.matches("changed", 4.0));
        assert!(!target.matches("hello", 4.5));
    }

    #[test]
    fn capcut_run_ignores_a_late_local_completion() {
        let mut pane = super::SpeechPane::default();
        pane.running = true;
        pane.cloud_job = 42;
        assert!(!pane.accept_completion(41));
        assert!(pane.running);
        assert_eq!(pane.cloud_job, 42);
        assert!(pane.accept_completion(42));
        assert_eq!(pane.cloud_job, 0);
        assert!(!pane.accept_completion(42));
    }

    /// An avatar is the first letter of the first name, in a colour the
    /// name settles: the same every time, one of the palette's eight.
    #[test]
    fn a_voice_avatar_is_its_initial_in_its_own_colour() {
        assert_eq!(avatar_letter("Bria"), "B");
        assert_eq!(avatar_letter("émile dupont"), "É");
        assert_eq!(avatar_letter(""), "");
        assert_eq!(avatar_hue("Bria"), avatar_hue("bria"));
        let hues: std::collections::HashSet<i32> = [
            "Bria", "Adam", "Heart", "Lewis", "Nova", "Sky", "Eric", "Alba",
        ]
        .iter()
        .map(|name| avatar_hue(name))
        .collect();
        assert!(hues.iter().all(|hue| (0..8).contains(hue)));
        assert!(hues.len() > 2, "names spread over the palette: {hues:?}");
    }

    /// A tag lands as a word of its own wherever the caret is: spaced off a
    /// word on either side, not doubled against a space already there, and
    /// snapped to a character when the caret is reported inside one.
    #[test]
    fn a_tag_lands_as_its_own_word() {
        assert_eq!(insert_tag("", "[laugh]", 0), "[laugh] ");
        assert_eq!(insert_tag("hello", "[laugh]", 5), "hello [laugh] ");
        assert_eq!(insert_tag("hello world", "[sigh]", 5), "hello [sigh] world");
        assert_eq!(insert_tag("hello world", "[sigh]", 6), "hello [sigh] world");
        assert_eq!(
            insert_tag("hello world", "[sigh]", 3),
            "hel [sigh] lo world"
        );
        assert_eq!(insert_tag("hi", "[chuckle]", 0), "[chuckle] hi");
        // Past the end is the end; inside "é" (two bytes) steps back to it.
        assert_eq!(insert_tag("hi", "[laugh]", 40), "hi [laugh] ");
        assert_eq!(insert_tag("café", "[laugh]", 4), "caf [laugh] é");
        assert_eq!(insert_tag("café ", "[laugh]", 6), "café [laugh] ");
    }

    #[test]
    fn a_voice_name_reads_as_a_person_would_say_it() {
        let _english = crate::i18n::language_lock();
        let (title, detail) = voice_label("af_heart");
        assert_eq!(title, "Heart");
        assert!(detail.contains("American"));
        assert!(detail.contains("female"));
        assert_eq!(voice_label("nova").0, "Nova");
        // The stock Chatterbox voices: a British woman, and a man whose
        // accent goes unsaid.
        let (title, detail) = voice_label("bf_ruth");
        assert_eq!(title, "Ruth");
        assert!(detail.contains("British") && detail.contains("female"));
        let (title, detail) = voice_label("xm_bob");
        assert_eq!(title, "Bob");
        assert!(!detail.contains("·") && detail.contains("male"), "{detail}");
        assert!(voice_label("chatterbox_clone").0.contains("clip"));
    }
}
