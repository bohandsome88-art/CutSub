// SPDX-License-Identifier: AGPL-3.0-or-later
//! Exact document snapshots and guarded, unapplied translation previews.

use cutsub_doc::{
    commands::{Command, ExpectedCue, SubtitleTarget, SubtitleTextChange},
    model::*,
};
use cutsub_translation::{
    TranslationError,
    context::DialogueContext,
    model::*,
    orchestrator::*,
    parser::{ParsedCue, ParsedReply, validate_parsed},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

#[derive(Clone, Debug)]
enum Scope {
    Selected(Vec<ItemId>),
    Group(String),
    Lane(LaneId),
}
/// One explicitly selectable caption group, legacy caption lane or text selection.
#[derive(Clone, Debug)]
pub struct SourceChoice {
    /// Stable selection identity, independent of its display label.
    pub key: String,
    /// Human-readable source label.
    pub label: String,
    scope: Scope,
}
impl SourceChoice {
    fn members(&self, model: &Model) -> Vec<ItemId> {
        let mut items = model
            .items
            .iter()
            .filter_map(|(id, item)| {
                let lane = model.lanes.get(item.lane)?;
                if Some(lane.sequence) != model.view.showing
                    || !matches!(&item.content,Content::Title(t) if !t.content.trim().is_empty())
                {
                    return None;
                }
                let chosen = match &self.scope {
                    Scope::Selected(ids) => ids.contains(&id),
                    Scope::Group(group) => lane
                        .subtitle_track
                        .as_ref()
                        .is_some_and(|track| track.group_key == *group),
                    Scope::Lane(id) => item.lane == *id,
                };
                chosen.then_some((item.start, id))
            })
            .collect::<Vec<_>>();
        items.sort();
        items.into_iter().map(|(_, id)| id).collect()
    }
}
/// Caption groups are discoverable; decorative titles require an explicit selection.
pub fn sources(model: &Model, selected: &[ItemId]) -> Vec<SourceChoice> {
    let mut out = Vec::new();
    let identity = selected
        .iter()
        .map(ToString::to_string)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
        .join(",");
    let picked = SourceChoice {
        key: format!("selection:{identity}"),
        label: format!("Selected text clips · {}", selected.len()),
        scope: Scope::Selected(selected.to_vec()),
    };
    if !picked.members(model).is_empty() {
        out.push(picked);
    }
    let mut seen = BTreeSet::new();
    for (id, lane) in model.lanes.iter() {
        if Some(lane.sequence) != model.view.showing {
            continue;
        }
        let source = if let Some(track) = &lane.subtitle_track {
            if !seen.insert(track.group_key.clone()) {
                continue;
            }
            SourceChoice {
                key: format!("group:{}", track.group_key),
                label: format!("{} · {}", track.language, track.group_key),
                scope: Scope::Group(track.group_key.clone()),
            }
        } else if lane.captions.is_some() {
            SourceChoice {
                key: format!("lane:{id}"),
                label: format!("Captions · {id}"),
                scope: Scope::Lane(id),
            }
        } else {
            continue;
        };
        if !source.members(model).is_empty() {
            out.push(source);
        }
    }
    out
}
/// Immutable words, exact clocks, membership and timeline captured before translation.
#[derive(Clone, Debug)]
pub struct SourceSnapshot {
    /// The timeline whose source is captured.
    pub sequence: SequenceId,
    /// Exact source expectations used again by the atomic document command.
    pub expected: Vec<ExpectedCue>,
    choice: SourceChoice,
}
impl SourceSnapshot {
    /// Capture only the source explicitly chosen by the person.
    pub fn capture(model: &Model, choice: &SourceChoice) -> Result<Self, String> {
        let sequence = model.view.showing.ok_or("Open a timeline first.")?;
        let expected = choice
            .members(model)
            .into_iter()
            .map(|id| {
                ExpectedCue::capture(id, model)
                    .map_err(|_| "The selected subtitles cannot be read.".to_owned())
            })
            .collect::<Result<Vec<_>, _>>()?;
        if expected.is_empty() {
            return Err("Choose nonempty source captions first.".into());
        }
        Ok(Self {
            sequence,
            expected,
            choice: choice.clone(),
        })
    }
    /// Text-only provider inputs. Exact clocks remain in this host snapshot.
    pub fn inputs(&self) -> Vec<InputCue> {
        self.expected
            .iter()
            .map(|cue| InputCue {
                key: CueKey(cue.key.clone()),
                source: cue.text.clone(),
                draft: None,
                speaker: cue.subtitle.as_ref().and_then(|s| s.speaker.clone()),
            })
            .collect()
    }
    /// Reject edits, moved/deleted cues, changed membership and timeline switches.
    pub fn matches(&self, model: &Model) -> bool {
        Some(self.sequence) == model.view.showing
            && self.choice.members(model)
                == self.expected.iter().map(|cue| cue.item).collect::<Vec<_>>()
            && self
                .expected
                .iter()
                .all(|cue| ExpectedCue::capture(cue.item, model).is_ok_and(|now| now == *cue))
    }
}
/// Visible lifecycle of an unapplied translation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    /// No job belongs to the current timeline.
    #[default]
    Idle,
    /// Provider work or context analysis is running.
    Running,
    /// Rules must be approved or explicitly skipped.
    Review,
    /// Every cue is validated and may be applied to unchanged sources.
    Preview,
    /// A terminal provider/configuration failure; partial preview may remain.
    Failed,
    /// The person cancelled; late callbacks are ignored, accepted rows remain applicable.
    Cancelled,
    /// Sources changed; the preview is retained for reading only.
    Stale,
    /// The preview was applied once.
    Applied,
}
/// Callback identity including the project, timeline and unique job generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ticket {
    /// Project epoch captured on the event-loop thread.
    pub project: u64,
    /// Source timeline, not merely the currently shown project.
    pub sequence: SequenceId,
    /// Unique job ID carried by every service event.
    pub job_id: String,
}
struct Current {
    ticket: Ticket,
    snapshot: SourceSnapshot,
    request: TranslationRequest,
    cancel: Arc<AtomicBool>,
    began: Instant,
}
/// Window-independent job state; provider callbacks never mutate the document.
#[derive(Default)]
pub struct TranslationJob {
    current: Option<Current>,
    phase: Phase,
    context: Option<DialogueContext>,
    preview: Option<TranslationOutput>,
    accepted: BTreeMap<CueKey, TranslatedCue>,
    warnings: Vec<String>,
    message: String,
    stopped: Option<std::time::Duration>,
}
impl TranslationJob {
    /// Start a new generation, cancelling any previous worker first.
    pub fn start(
        &mut self,
        project: u64,
        snapshot: SourceSnapshot,
        mut request: TranslationRequest,
    ) -> Result<Ticket, String> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        if request.cues != snapshot.inputs() {
            return Err("The request does not match its source snapshot.".into());
        }
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        request.job_id = format!("translation-{}-{project}-{id}", std::process::id());
        request
            .validate()
            .map_err(|_| "Check the translation settings.".to_owned())?;
        self.cancel();
        *self = Self::default();
        let ticket = Ticket {
            project,
            sequence: snapshot.sequence,
            job_id: request.job_id.clone(),
        };
        self.current = Some(Current {
            ticket: ticket.clone(),
            snapshot,
            request,
            cancel: Arc::new(AtomicBool::new(false)),
            began: Instant::now(),
        });
        self.phase = Phase::Running;
        Ok(ticket)
    }
    /// Invalidate every callback/preview when a project or timeline changes.
    pub fn sync_scope(&mut self, project: u64, sequence: Option<SequenceId>) {
        if self
            .current
            .as_ref()
            .is_some_and(|c| c.ticket.project != project || Some(c.ticket.sequence) != sequence)
        {
            self.cancel();
            *self = Self::default();
        }
    }
    /// Cancel cooperatively and reject late output, retaining already accepted words.
    pub fn cancel(&mut self) {
        if matches!(self.phase, Phase::Applied | Phase::Stale) {
            return;
        }
        self.stop_clock();
        if let Some(c) = &self.current {
            c.cancel.store(true, Ordering::Release);
            self.retain_accepted_preview();
            self.phase = Phase::Cancelled;
        }
    }
    /// The current lifecycle.
    pub fn phase(&self) -> Phase {
        self.phase
    }
    /// The immutable request, including approved context after non-review analysis.
    pub fn request(&self) -> Option<&TranslationRequest> {
        self.current.as_ref().map(|c| &c.request)
    }
    /// The exact captured source.
    pub fn snapshot(&self) -> Option<&SourceSnapshot> {
        self.current.as_ref().map(|c| &c.snapshot)
    }
    /// Worker cancellation flag.
    pub fn cancel_flag(&self) -> Option<Arc<AtomicBool>> {
        self.current.as_ref().map(|c| c.cancel.clone())
    }
    /// Validated final words; they have not yet changed the document.
    pub fn preview(&self) -> Option<&TranslationOutput> {
        self.preview.as_ref()
    }
    /// A complete preview, or validated rows retained after failure/stop, can be applied.
    pub fn can_apply(&self) -> bool {
        matches!(
            self.phase,
            Phase::Preview | Phase::Failed | Phase::Cancelled
        ) && self
            .preview
            .as_ref()
            .is_some_and(|output| !output.cues.is_empty())
    }
    /// Edit one validated target while a terminal preview is waiting for application.
    pub fn edit_preview(&mut self, key: &CueKey, text: &str) -> bool {
        if !self.can_apply() || !self.accepted.contains_key(key) {
            return false;
        }
        let Some(cue) = self
            .preview
            .as_mut()
            .and_then(|output| output.cues.iter_mut().find(|cue| &cue.key == key))
        else {
            return false;
        };
        cue.text = text.to_owned();
        self.accepted.get_mut(key).unwrap().text = text.to_owned();
        true
    }
    /// Context waiting for review, with sample size.
    pub fn context(&self) -> Option<&DialogueContext> {
        self.context.as_ref()
    }
    /// Validated words, including partial success after a terminal failure.
    pub fn accepted(&self) -> &BTreeMap<CueKey, TranslatedCue> {
        &self.accepted
    }
    /// Unique completed cue count.
    pub fn completed(&self) -> usize {
        self.accepted.len()
    }
    /// Safe operational warnings.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }
    /// Safe terminal status.
    pub fn message(&self) -> &str {
        &self.message
    }
    /// Elapsed wall time, without blocking playback.
    pub fn elapsed_seconds(&self) -> u64 {
        self.stopped
            .or_else(|| self.current.as_ref().map(|c| c.began.elapsed()))
            .map_or(0, |elapsed| elapsed.as_secs())
    }
    fn stop_clock(&mut self) {
        if self.stopped.is_none() {
            self.stopped = self.current.as_ref().map(|c| c.began.elapsed());
        }
    }
    fn retain_accepted_preview(&mut self) {
        let Some(current) = &self.current else {
            return;
        };
        let cues = current
            .request
            .cues
            .iter()
            .filter_map(|cue| self.accepted.get(&cue.key).cloned())
            .collect::<Vec<_>>();
        self.preview = (!cues.is_empty()).then(|| TranslationOutput {
            job_id: current.request.job_id.clone(),
            cues,
            warnings: self.warnings.clone(),
        });
    }
    fn active(&mut self, project: u64, model: &Model, ticket: &Ticket) -> bool {
        self.sync_scope(project, model.view.showing);
        if !matches!(self.phase, Phase::Running | Phase::Review)
            || self.current.as_ref().is_none_or(|c| c.ticket != *ticket)
        {
            return false;
        }
        if !self.current.as_ref().unwrap().snapshot.matches(model) {
            self.cancel();
            self.phase = Phase::Stale;
            self.message = "Source subtitles changed; start a new translation.".into();
            return false;
        }
        true
    }
    /// Consume an owned event only for the active project/timeline/generation.
    pub fn event(
        &mut self,
        project: u64,
        model: &Model,
        ticket: &Ticket,
        event: TranslationEvent,
    ) -> bool {
        if !self.active(project, model, ticket) || event.job_id != ticket.job_id {
            return false;
        }
        match event.kind {
            EventKind::ContextReady(context) => {
                if !self
                    .current
                    .as_ref()
                    .unwrap()
                    .request
                    .context
                    .review_before_translation
                {
                    self.current
                        .as_mut()
                        .unwrap()
                        .request
                        .context
                        .approved_rules = Some(context.rules.clone());
                }
                self.context = Some(context);
            }
            EventKind::ReviewRequired(context) => {
                self.stop_clock();
                self.context = Some(context);
                self.phase = Phase::Review;
            }
            EventKind::BatchAccepted { cues, .. } => {
                let keys = self
                    .current
                    .as_ref()
                    .unwrap()
                    .request
                    .cues
                    .iter()
                    .map(|c| c.key.clone())
                    .collect::<BTreeSet<_>>();
                let mut seen = BTreeSet::new();
                if cues.iter().any(|c| {
                    !keys.contains(&c.key)
                        || c.text.trim().is_empty()
                        || c.provider.is_none()
                        || c.retained_draft
                        || !seen.insert(c.key.clone())
                }) {
                    return false;
                }
                for cue in cues {
                    self.accepted.entry(cue.key.clone()).or_insert(cue);
                }
            }
            EventKind::Warning(w) => self.warnings.push(w),
            EventKind::ProviderChanged { from, to } => {
                self.warnings.push(format!("Recovery: {from:?} → {to:?}"))
            }
            EventKind::Cancelled => self.cancel(),
            _ => {}
        }
        true
    }
    /// Finish without applying; reject missing/duplicate/late results centrally.
    pub fn finish(
        &mut self,
        project: u64,
        model: &Model,
        ticket: &Ticket,
        result: Result<TranslationOutput, TranslationError>,
    ) -> bool {
        if !self.active(project, model, ticket) {
            return false;
        }
        self.stop_clock();
        match result {
            Ok(output) => {
                let keys = self
                    .current
                    .as_ref()
                    .unwrap()
                    .request
                    .cues
                    .iter()
                    .map(|c| c.key.clone())
                    .collect::<Vec<_>>();
                let parsed = ParsedReply {
                    cues: output
                        .cues
                        .iter()
                        .map(|c| ParsedCue {
                            key: c.key.clone(),
                            text: c.text.clone(),
                        })
                        .collect(),
                    warnings: vec![],
                };
                if output.job_id != ticket.job_id
                    || validate_parsed(&parsed, &keys).is_err()
                    || output
                        .cues
                        .iter()
                        .any(|c| c.provider.is_none() || c.retained_draft)
                {
                    self.retain_accepted_preview();
                    self.phase = Phase::Failed;
                    self.message = "The translation did not cover every source subtitle.".into();
                    return true;
                }
                self.accepted = output
                    .cues
                    .iter()
                    .map(|c| (c.key.clone(), c.clone()))
                    .collect();
                self.warnings.extend(output.warnings.clone());
                self.preview = Some(output);
                self.phase = Phase::Preview;
            }
            Err(error) => {
                if self.phase != Phase::Review {
                    self.phase =
                        if error.kind == cutsub_translation::TranslationErrorKind::Cancelled {
                            Phase::Cancelled
                        } else {
                            Phase::Failed
                        };
                    self.retain_accepted_preview();
                    self.message =
                        format!("Translation stopped: {:?}. {}", error.kind, error.message);
                }
            }
        }
        true
    }
    /// Build one native undoable command, only while every exact source still matches.
    pub fn apply_command(
        &mut self,
        project: u64,
        model: &Model,
        look: CaptionLook,
    ) -> Result<Command, String> {
        self.sync_scope(project, model.view.showing);
        if !self.can_apply() {
            return Err("A validated terminal translation preview is required.".into());
        }
        let current = self.current.as_ref().ok_or("No translation job.")?;
        if !current.snapshot.matches(model) {
            self.phase = Phase::Stale;
            return Err("Source subtitles changed; the preview cannot be applied.".into());
        }
        let request = &current.request;
        let output = self.preview.as_ref().ok_or("No translation preview.")?;
        let keys = output
            .cues
            .iter()
            .map(|cue| cue.key.0.as_str())
            .collect::<BTreeSet<_>>();
        let signature = format!("p06-job:{}", request.job_id);
        let changes = output
            .cues
            .iter()
            .map(|cue| SubtitleTextChange {
                key: cue.key.0.clone(),
                text: cue.text.clone(),
                provenance: TranslationProvenance {
                    provider: serde_json::to_value(cue.provider.unwrap())
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .unwrap_or_default(),
                    model: cue.model.clone().unwrap_or_default(),
                    profile_id: cue.profile_id.clone().unwrap_or_default(),
                    prompt_version: cue.prompt_version,
                    request_fingerprint: signature.clone(),
                    warnings: cue.warnings.clone(),
                    ..TranslationProvenance::default()
                },
            })
            .collect();
        let mut track = SubtitleTrackMeta::new(
            format!("target:{}", request.job_id),
            &request.target_language,
            SubtitleRole::Primary,
        );
        track.source_language = request.source_language.clone();
        track.source_group = current.snapshot.expected[0]
            .track
            .as_ref()
            .map(|t| t.group_key.clone());
        track.preset_id = request.prompt.preset_id.clone();
        track.custom_prompt = request.prompt.custom_system_prompt.clone();
        track.context_rules = request.context.approved_rules.clone().unwrap_or_default();
        track.source_signature = signature;
        Ok(Command::ApplySubtitleTranslation {
            expected: current
                .snapshot
                .expected
                .iter()
                .filter(|cue| keys.contains(cue.key.as_str()))
                .cloned()
                .collect(),
            changes,
            target: SubtitleTarget::NewTrack {
                look: Box::new(look),
            },
            track,
        })
    }
    /// Prevent duplicate Apply after the host confirms the command succeeded.
    pub fn applied(&mut self) {
        if self.can_apply() {
            self.phase = Phase::Applied;
        }
    }
}
