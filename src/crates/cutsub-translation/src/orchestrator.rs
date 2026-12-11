// SPDX-License-Identifier: AGPL-3.0-or-later
//! Publish only complete validated batches, retaining accepted keys across recovery.

use crate::{
    TranslationError, TranslationErrorKind as Kind,
    context::{self, ContextRequest, DialogueContext, SequentialLedger},
    model::*,
    parser::{ParsedReply, validate_parsed},
    planner::{self, PlannedBatch},
    prompt::PROMPT_VERSION,
    provider::{Provider, ProviderBatch, check_profile_policy},
    transport::check_cancel,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

/// Bounded retries. Invalid output is split once, never retried unchanged.
#[derive(Clone, Debug)]
pub struct RunPolicy {
    /// Total attempts for a transient failure, from one through three.
    pub max_attempts: usize,
    /// Cancellable delay between transient attempts, within the batch deadline.
    pub retry_delay: Duration,
    /// Recover malformed/truncated multi-cue batches by splitting one level.
    pub split_invalid: bool,
}
impl Default for RunPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 2,
            retry_delay: Duration::from_millis(100),
            split_invalid: true,
        }
    }
}
/// Validated words and the actual profile used for this cue.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslatedCue {
    /// Stable original key.
    pub key: CueKey,
    /// Validated result, or retained draft on rewrite failure.
    pub text: String,
    /// None when no provider successfully rewrote the retained draft.
    pub provider: Option<ProviderId>,
    /// Actual profile snapshot, not a credential reference.
    pub profile_id: Option<String>,
    /// Explicit configured model, if any.
    pub model: Option<String>,
    /// Semantics version of the prompt builder.
    pub prompt_version: u32,
    /// Attempts spent by this provider, including a split parent.
    pub attempts: usize,
    /// Whether an explicitly allowed recovery provider supplied these words.
    pub fallback: bool,
    /// Whether a provider successfully revised the draft.
    pub rewritten: bool,
    /// True when the original draft was kept after rewrite failure.
    pub retained_draft: bool,
    /// Validated parser/adapter warnings for this batch.
    pub warnings: Vec<String>,
}
/// Complete, source-ordered output. Terminal failures retain earlier batches in events.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationOutput {
    /// Job snapshot identity.
    pub job_id: String,
    /// Exactly one result per requested key, in source order.
    pub cues: Vec<TranslatedCue>,
    /// Safe operational warnings, never raw upstream errors.
    pub warnings: Vec<String>,
}
/// Job phases, independent of the host's worker or document clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stage {
    /// Validate and partition the snapshot.
    Planning,
    /// Learn source context.
    Analyzing,
    /// Request and validate cue batches.
    Translating,
}
/// Events carry owned values so a host can retain accepted batches after a failure.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventKind {
    /// Phase changed.
    Stage(Stage),
    /// Learned rules with sampling extent.
    ContextReady(DialogueContext),
    /// No cue request will be sent until these rules are approved or skipped.
    ReviewRequired(DialogueContext),
    /// A full validated batch eligible for later cache/persistence work.
    BatchAccepted {
        /// Newly accepted keys only; an existing result is never overwritten.
        cues: Vec<TranslatedCue>,
        /// Number of unique accepted keys for the whole job.
        completed: usize,
        /// Original cue count, never a count of requests or retries.
        total: usize,
    },
    /// An explicitly configured provider transition.
    ProviderChanged {
        /// Previous selected provider.
        from: ProviderId,
        /// New recovery provider.
        to: ProviderId,
    },
    /// Display-safe operational message.
    Warning(String),
    /// A complete output is available, distinguishing unchanged drafts.
    Completed {
        /// Successfully generated/revised cue count.
        translated: usize,
        /// Existing drafts retained after failure.
        retained: usize,
        /// Original requested count.
        total: usize,
    },
    /// No late results or fallback will be published.
    Cancelled,
    /// Terminal error; previously accepted batches remain valid events.
    Failed(Kind),
}
/// Every callback is associated with the immutable job identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationEvent {
    /// Job snapshot identity; host additionally checks its project epoch/generation.
    pub job_id: String,
    /// Phase, accepted batch or terminal state.
    pub kind: EventKind,
}
type Emit<'a> = dyn Fn(TranslationEvent) + Send + Sync + 'a;

/// Text-only service. The host supplies providers, credentials and immutable profiles.
pub struct TranslationService<'a> {
    provider: &'a dyn Provider,
    profiles: BTreeMap<ProviderId, ProviderProfile>,
    policy: RunPolicy,
}
impl<'a> TranslationService<'a> {
    /// Bind a transport-backed or deterministic provider implementation.
    pub fn new(provider: &'a dyn Provider) -> Self {
        Self {
            provider,
            profiles: BTreeMap::new(),
            policy: RunPolicy::default(),
        }
    }
    /// Select finite recovery behavior before starting a run.
    pub fn with_policy(mut self, policy: RunPolicy) -> Self {
        self.policy = policy;
        self
    }
    /// Capture the chosen fallback profile for one provider kind.
    pub fn with_fallback_profile(mut self, profile: ProviderProfile) -> Self {
        self.profiles.insert(profile.provider, profile);
        self
    }
    /// Learn or revise context without starting translation.
    pub fn analyze(
        &self,
        request: ContextRequest,
        cancel: &AtomicBool,
    ) -> Result<DialogueContext, TranslationError> {
        let job = request.translation.job_id.clone();
        let result = context::analyze(self.provider, request, cancel);
        if result.is_err() {
            self.provider.finish_job(&job);
        }
        result
    }
    /// Run one immutable job; cancellation never triggers fallback or completion.
    pub fn run(
        &self,
        request: TranslationRequest,
        cancel: &AtomicBool,
        emit: &Emit<'_>,
    ) -> Result<TranslationOutput, TranslationError> {
        let job = request.job_id.clone();
        let reviewing = AtomicBool::new(false);
        let forward = |event: TranslationEvent| {
            if matches!(event.kind, EventKind::ReviewRequired(_)) {
                reviewing.store(true, Ordering::Release);
            }
            emit(event);
        };
        let result = self.execute(request, cancel, &forward).and_then(|out| {
            check_cancel(cancel)?;
            Ok(out)
        });
        if !reviewing.load(Ordering::Acquire) || cancel.load(Ordering::Acquire) {
            self.provider.finish_job(&job);
        }
        let terminal = match &result {
            Ok(out) => EventKind::Completed {
                translated: out.cues.iter().filter(|c| !c.retained_draft).count(),
                retained: out.cues.iter().filter(|c| c.retained_draft).count(),
                total: out.cues.len(),
            },
            Err(e) if e.kind == Kind::Cancelled => EventKind::Cancelled,
            Err(e) => EventKind::Failed(e.kind),
        };
        if !job.trim().is_empty() {
            emit(TranslationEvent {
                job_id: job,
                kind: terminal,
            });
        }
        result
    }
    fn execute(
        &self,
        mut request: TranslationRequest,
        cancel: &AtomicBool,
        emit: &Emit<'_>,
    ) -> Result<TranslationOutput, TranslationError> {
        check_cancel(cancel)?;
        request.validate()?;
        if !(1..=3).contains(&self.policy.max_attempts) {
            return Err(config("Retry attempts must be between one and three."));
        }
        if Instant::now()
            .checked_add(Duration::from_secs(request.limits.timeout_seconds))
            .is_none()
        {
            return Err(config("Invalid batch deadline."));
        }
        let chain = self.chain(&request)?;
        let analysis_fallback = if request.mode == TranslationMode::Translate
            && matches!(
                request.profile.provider,
                ProviderId::BrowserGemini | ProviderId::BrowserChatGpt
            ) {
            chain
                .iter()
                .enumerate()
                .skip(1)
                .find(|(_, profile)| {
                    matches!(
                        profile.provider,
                        ProviderId::GoogleWeb | ProviderId::BingWeb
                    )
                })
                .map(|(index, _)| index)
        } else {
            None
        };
        let mut first_profile = 0;
        let event = |kind| {
            emit(TranslationEvent {
                job_id: request.job_id.clone(),
                kind,
            })
        };
        event(EventKind::Stage(Stage::Planning));
        if planner::plan(&request)?
            .batches
            .iter()
            .any(|batch| batch.oversized)
        {
            return Err(config(
                "A cue and its context exceed the configured translation budget.",
            ));
        }
        let mut warnings = Vec::new();
        if request.context.approved_rules.is_none() {
            if request.context.auto_analyze {
                event(EventKind::Stage(Stage::Analyzing));
                match context::analyze(self.provider, ContextRequest::new(request.clone()), cancel)
                {
                    Ok(context) => {
                        event(EventKind::ContextReady(context.clone()));
                        check_cancel(cancel)?;
                        if request.context.review_before_translation {
                            event(EventKind::ReviewRequired(context));
                            return Err(config(
                                "Context review is required before translating. Supply approved rules or an explicit empty skip.",
                            ));
                        }
                        request.context.approved_rules = Some(context.rules);
                    }
                    Err(e)
                        if analysis_fallback.is_some()
                            && !matches!(
                                e.kind,
                                Kind::Cancelled | Kind::StaleSource | Kind::Configuration
                            ) =>
                    {
                        // Explicit basic-translation recovery must also cover a browser
                        // failure before any cue batch, including the context-review path.
                        first_profile = analysis_fallback.expect("checked analysis fallback");
                        let warning = "Browser context analysis failed; using the explicitly allowed translation fallback without learned character rules.".to_owned();
                        event(EventKind::Warning(warning.clone()));
                        warnings.push(warning);
                        request.context.approved_rules = Some(String::new());
                    }
                    Err(e)
                        if request.context.review_before_translation
                            || matches!(
                                e.kind,
                                Kind::Cancelled | Kind::StaleSource | Kind::Configuration
                            ) =>
                    {
                        return Err(e);
                    }
                    Err(_) => {
                        warnings.push("Context analysis failed; proceeding without learned rules as review was not required.".into());
                        request.context.approved_rules = Some(String::new());
                    }
                }
            } else {
                request.context.approved_rules = Some(String::new());
            }
        }
        check_cancel(cancel)?;
        let mut state = RunState {
            request: &request,
            cancel,
            emit,
            accepted: BTreeMap::new(),
            warnings,
            ledger: SequentialLedger::default(),
        };
        state.event(EventKind::Stage(Stage::Translating));
        if request.limits.workers > 1 {
            state.warn(
                "Parallel batches share approved context without a sequential continuity ledger.",
            );
        }
        let mut last = TranslationError::new(
            Kind::Unavailable,
            "No provider produced a complete translation.",
        );
        for (index, profile) in chain.iter().enumerate().skip(first_profile) {
            check_cancel(cancel)?;
            if state.accepted.len() == request.cues.len() {
                break;
            }
            if index > 0 {
                state.event(EventKind::ProviderChanged {
                    from: chain[index - 1].provider,
                    to: profile.provider,
                });
            }
            if request.mode == TranslationMode::Rewrite
                && matches!(
                    profile.provider,
                    ProviderId::GoogleWeb | ProviderId::BingWeb
                )
            {
                last = TranslationError::new(
                    Kind::Unavailable,
                    "This recovery provider cannot rewrite drafts.",
                );
                state.warn("A provider without rewrite support was not contacted.");
                continue;
            }
            if request.limits.workers == 1 {
                let continuity = !(request.mode == TranslationMode::Rewrite
                    && profile.provider == ProviderId::Remote);
                if !continuity {
                    state.warn(
                        "Legacy Remote rewriting cannot use the sequential continuity ledger.",
                    );
                }
                loop {
                    check_cancel(cancel)?;
                    let mut round = state.pending(profile);
                    if round.cues.is_empty() {
                        break;
                    }
                    if continuity {
                        round.context.approved_rules =
                            Some(state.ledger.with_rules(
                                request.context.approved_rules.as_deref().unwrap_or(""),
                            ));
                    }
                    let plan = planner::plan(&round)?;
                    let batch = &plan.batches[0];
                    if batch.oversized {
                        return Err(config(
                            "A cue and its context exceed the configured translation budget.",
                        ));
                    }
                    let mut failed = false;
                    let mut publish = |result| {
                        if let Some(error) = state.publish(result, profile, index > 0)? {
                            last = error;
                            failed = true;
                        }
                        Ok(())
                    };
                    for result in self.work(&round, batch, cancel, &mut publish)? {
                        publish(result)?;
                    }
                    if failed {
                        break;
                    }
                }
            } else {
                let round = state.pending(profile);
                let plan = planner::plan(&round)?;
                if plan.batches.iter().any(|b| b.oversized) {
                    return Err(config(
                        "A cue and its context exceed the configured translation budget.",
                    ));
                }
                let next = AtomicUsize::new(0);
                let stopped = AtomicBool::new(false);
                let (send, receive) = mpsc::channel();
                thread::scope(|scope| -> Result<(), TranslationError> {
                    for _ in 0..request.limits.workers.min(plan.batches.len()) {
                        let send = send.clone();
                        let next = &next;
                        let stopped = &stopped;
                        let batches = &plan.batches;
                        let round = &round;
                        scope.spawn(move || {
                            while !cancel.load(Ordering::Acquire)
                                && !stopped.load(Ordering::Acquire)
                            {
                                let i = next.fetch_add(1, Ordering::AcqRel);
                                let Some(batch) = batches.get(i) else {
                                    break;
                                };
                                if stopped.load(Ordering::Acquire) {
                                    break;
                                }
                                let result = self.work(round, batch, cancel, &mut |result| {
                                    if result.reply.is_err() {
                                        stopped.store(true, Ordering::Release);
                                    }
                                    let (published, acknowledged) = mpsc::sync_channel(0);
                                    send.send((Ok(vec![result]), Some(published))).map_err(
                                        |_| {
                                            TranslationError::new(
                                                Kind::Cancelled,
                                                "Translation result channel closed.",
                                            )
                                        },
                                    )?;
                                    // Publish each validated child before starting its sibling.
                                    // Cancellation while queued never permits another provider call.
                                    loop {
                                        check_cancel(cancel)?;
                                        match acknowledged.recv_timeout(Duration::from_millis(20)) {
                                            Ok(()) => return Ok(()),
                                            Err(mpsc::RecvTimeoutError::Timeout) => {}
                                            Err(mpsc::RecvTimeoutError::Disconnected) => {
                                                return Err(TranslationError::new(
                                                    Kind::Cancelled,
                                                    "Translation publication stopped.",
                                                ));
                                            }
                                        }
                                    }
                                });
                                let failed = match &result {
                                    Ok(results) => {
                                        results.iter().any(|result| result.reply.is_err())
                                    }
                                    Err(_) => true,
                                };
                                if failed {
                                    stopped.store(true, Ordering::Release);
                                }
                                if send.send((result, None)).is_err() {
                                    break;
                                }
                            }
                        });
                    }
                    drop(send);
                    for (results, published) in receive {
                        for result in results? {
                            if let Some(error) = state.publish(result, profile, index > 0)? {
                                last = error;
                            }
                        }
                        if let Some(published) = published {
                            let _ = published.send(());
                        }
                    }
                    Ok(())
                })?;
            }
        }
        check_cancel(cancel)?;
        if state.accepted.len() != request.cues.len() {
            if request.mode != TranslationMode::Rewrite {
                return Err(last);
            }
            state.warn("Some rewrites failed; their original drafts were retained unchanged.");
            for cue in &request.cues {
                state
                    .accepted
                    .entry(cue.key.clone())
                    .or_insert_with(|| TranslatedCue {
                        key: cue.key.clone(),
                        text: cue.draft.clone().expect("validated rewrite draft"),
                        provider: None,
                        profile_id: None,
                        model: None,
                        prompt_version: PROMPT_VERSION,
                        attempts: 0,
                        fallback: false,
                        rewritten: false,
                        retained_draft: true,
                        warnings: vec!["Rewrite failed; original draft retained.".into()],
                    });
            }
        }
        check_cancel(cancel)?;
        let cues = request
            .cues
            .iter()
            .map(|cue| state.accepted.remove(&cue.key).expect("all keys present"))
            .collect();
        Ok(TranslationOutput {
            job_id: request.job_id.clone(),
            cues,
            warnings: state.warnings,
        })
    }
    fn chain(
        &self,
        request: &TranslationRequest,
    ) -> Result<Vec<ProviderProfile>, TranslationError> {
        let mut profiles = vec![request.profile.clone()];
        let mut seen = BTreeSet::from([request.profile.provider]);
        if let FallbackPolicy::Allowed(ids) = &request.fallback_policy {
            for id in ids {
                if !seen.insert(*id) {
                    continue;
                }
                let profile = if let Some(profile) = self.profiles.get(id) {
                    profile.clone()
                } else if matches!(id, ProviderId::GoogleWeb | ProviderId::BingWeb) {
                    ProviderProfile::new(format!("fallback:{id:?}"), *id)
                } else {
                    return Err(config(
                        "Select an explicit profile for every configured recovery provider.",
                    ));
                };
                profiles.push(profile);
            }
        }
        for profile in &profiles {
            let mut snapshot = request.clone();
            snapshot.profile = profile.clone();
            snapshot.validate()?;
            check_profile_policy(&snapshot)?;
        }
        Ok(profiles)
    }
    fn work(
        &self,
        request: &TranslationRequest,
        batch: &PlannedBatch,
        cancel: &AtomicBool,
        publish: &mut dyn FnMut(WorkResult) -> Result<(), TranslationError>,
    ) -> Result<Vec<WorkResult>, TranslationError> {
        let deadline = Instant::now()
            .checked_add(Duration::from_secs(request.limits.timeout_seconds))
            .ok_or_else(|| config("Invalid batch deadline."))?;
        Ok(WorkRunner {
            provider: self.provider,
            policy: &self.policy,
            cancel,
            deadline,
            publish,
        }
        .run(request, batch, 0, 0))
    }
}
fn config(message: &str) -> TranslationError {
    TranslationError::new(Kind::Configuration, message)
}
struct RunState<'a> {
    request: &'a TranslationRequest,
    cancel: &'a AtomicBool,
    emit: &'a Emit<'a>,
    accepted: BTreeMap<CueKey, TranslatedCue>,
    warnings: Vec<String>,
    ledger: SequentialLedger,
}
impl RunState<'_> {
    fn event(&self, kind: EventKind) {
        (self.emit)(TranslationEvent {
            job_id: self.request.job_id.clone(),
            kind,
        });
    }
    fn warn(&mut self, message: &str) {
        self.warnings.push(message.into());
        self.event(EventKind::Warning(message.into()));
    }
    fn pending(&self, profile: &ProviderProfile) -> TranslationRequest {
        let mut r = self.request.clone();
        r.profile = profile.clone();
        r.cues.retain(|cue| !self.accepted.contains_key(&cue.key));
        r
    }
    fn publish(
        &mut self,
        result: WorkResult,
        profile: &ProviderProfile,
        fallback: bool,
    ) -> Result<Option<TranslationError>, TranslationError> {
        check_cancel(self.cancel)?;
        let parsed = match result.reply {
            Ok(reply) => reply,
            Err(error) => {
                if error.kind == Kind::Cancelled {
                    self.cancel.store(true, Ordering::Release);
                    return Err(error);
                }
                if error.kind == Kind::StaleSource {
                    return Err(error);
                }
                self.warn(&format!(
                    "A batch failed ({:?}); accepted batches are retained.",
                    error.kind
                ));
                return Ok(Some(error));
            }
        };
        let mut new_sources = Vec::new();
        let mut new_parsed = Vec::new();
        let mut cues = Vec::new();
        for (source, target) in result.cues.into_iter().zip(parsed.cues) {
            if self.accepted.contains_key(&target.key) {
                continue;
            }
            new_sources.push(source);
            new_parsed.push(target.clone());
            let cue = TranslatedCue {
                key: target.key.clone(),
                text: target.text,
                provider: Some(profile.provider),
                profile_id: Some(profile.id.clone()),
                model: profile.model.clone(),
                prompt_version: PROMPT_VERSION,
                attempts: result.attempts,
                fallback,
                rewritten: self.request.mode == TranslationMode::Rewrite,
                retained_draft: false,
                warnings: parsed.warnings.clone(),
            };
            self.accepted.insert(cue.key.clone(), cue.clone());
            cues.push(cue);
        }
        if !cues.is_empty() {
            if self.request.limits.workers == 1 {
                self.ledger.record(&new_sources, &new_parsed)?;
            }
            self.warnings.extend(parsed.warnings);
            self.event(EventKind::BatchAccepted {
                cues,
                completed: self.accepted.len(),
                total: self.request.cues.len(),
            });
        }
        check_cancel(self.cancel)?;
        Ok(None)
    }
}
struct WorkResult {
    cues: Vec<InputCue>,
    reply: Result<ParsedReply, TranslationError>,
    attempts: usize,
}
struct WorkRunner<'a> {
    provider: &'a dyn Provider,
    policy: &'a RunPolicy,
    cancel: &'a AtomicBool,
    deadline: Instant,
    publish: &'a mut dyn FnMut(WorkResult) -> Result<(), TranslationError>,
}
impl WorkRunner<'_> {
    fn active(&self) -> Result<(), TranslationError> {
        check_cancel(self.cancel)?;
        if Instant::now() >= self.deadline {
            return Err(TranslationError::new(
                Kind::Timeout,
                "Translation batch timed out.",
            ));
        }
        Ok(())
    }
    fn run(
        &mut self,
        request: &TranslationRequest,
        batch: &PlannedBatch,
        depth: usize,
        spent: usize,
    ) -> Vec<WorkResult> {
        let mut attempts = 0;
        let browser = matches!(
            request.profile.provider,
            ProviderId::BrowserGemini | ProviderId::BrowserChatGpt
        );
        let reply = loop {
            if let Err(e) = self.active() {
                break Err(e);
            }
            attempts += 1;
            let mut snapshot = request.clone();
            snapshot.cues = batch.cues.clone();
            snapshot.limits.batch_response_tokens = batch.output_limit.max(1);
            let remaining = self.deadline.saturating_duration_since(Instant::now());
            snapshot.limits.timeout_seconds = remaining
                .as_secs()
                .saturating_add(u64::from(remaining.subsec_nanos() > 0))
                .max(1);
            let keys = batch.cues.iter().map(|c| c.key.clone()).collect::<Vec<_>>();
            let input = ProviderBatch {
                request: &snapshot,
                cues: &snapshot.cues,
            };
            let result = if depth > 0 {
                self.provider.run_split_batch(&input, self.cancel)
            } else {
                self.provider.run_batch(&input, self.cancel)
            };
            if let Err(e) = self.active() {
                break Err(e);
            }
            // The browser may return a completed, safely numbered subset. Publish
            // that verified unit and leave only its missing keys for recovery.
            if browser && let Ok(reply) = &result {
                let present = reply
                    .cues
                    .iter()
                    .map(|cue| &cue.key)
                    .collect::<BTreeSet<_>>();
                let kept = batch
                    .cues
                    .iter()
                    .filter(|cue| present.contains(&cue.key))
                    .cloned()
                    .collect::<Vec<_>>();
                let kept_keys = kept.iter().map(|cue| cue.key.clone()).collect::<Vec<_>>();
                if !kept.is_empty()
                    && kept.len() < keys.len()
                    && let Ok(verified) = validate_parsed(reply, &kept_keys)
                {
                    let missing = batch
                        .cues
                        .iter()
                        .filter(|cue| !present.contains(&cue.key))
                        .cloned()
                        .collect();
                    return vec![
                        WorkResult {
                            cues: kept,
                            reply: Ok(verified),
                            attempts: spent + attempts,
                        },
                        WorkResult {
                            cues: missing,
                            reply: Err(TranslationError::new(
                                Kind::InvalidOutput,
                                "The browser omitted some numbered subtitles.",
                            )),
                            attempts: spent + attempts,
                        },
                    ];
                }
            }
            let result = result.and_then(|reply| validate_parsed(&reply, &keys));
            match result {
                Ok(reply) => break Ok(reply),
                Err(e) if e.kind == Kind::Cancelled => {
                    self.cancel.store(true, Ordering::Release);
                    break Err(TranslationError::new(
                        Kind::Cancelled,
                        "Translation cancelled.",
                    ));
                }
                Err(e)
                    if e.kind == Kind::InvalidOutput
                        && self.policy.split_invalid
                        && depth == 0
                        && batch.cues.len() > 1 =>
                {
                    let mid = batch.cues.len() / 2;
                    for cues in [&batch.cues[..mid], &batch.cues[mid..]] {
                        let child = PlannedBatch {
                            cues: cues.to_vec(),
                            input_tokens: batch.input_tokens,
                            output_tokens: batch.output_tokens,
                            output_limit: batch.output_limit,
                            oversized: false,
                        };
                        let children = self.run(request, &child, depth + 1, spent + attempts);
                        let fatal = children.iter().any(|result| {
                            matches!(&result.reply, Err(error) if browser || matches!(error.kind, Kind::Cancelled | Kind::StaleSource))
                        });
                        for child in children {
                            if let Err(error) = (self.publish)(child) {
                                return vec![WorkResult {
                                    cues: Vec::new(),
                                    reply: Err(error),
                                    attempts: spent + attempts,
                                }];
                            }
                        }
                        if fatal {
                            break;
                        }
                    }
                    // Children have already been published, never replay them at the parent.
                    return Vec::new();
                }
                Err(e)
                    if matches!(e.kind, Kind::Network | Kind::Timeout | Kind::Quota)
                        && !(browser && depth > 0)
                        && attempts < self.policy.max_attempts =>
                {
                    let end = Instant::now()
                        .checked_add(self.policy.retry_delay)
                        .unwrap_or(self.deadline)
                        .min(self.deadline);
                    while Instant::now() < end {
                        if let Err(e) = self.active() {
                            return vec![WorkResult {
                                cues: batch.cues.clone(),
                                reply: Err(e),
                                attempts: spent + attempts,
                            }];
                        }
                        thread::sleep(
                            end.saturating_duration_since(Instant::now())
                                .min(Duration::from_millis(20)),
                        );
                    }
                }
                Err(e) => {
                    break Err(TranslationError {
                        kind: e.kind,
                        provider: Some(request.profile.provider),
                        message: "Translation batch failed.".into(),
                    });
                }
            }
        };
        vec![WorkResult {
            cues: batch.cues.clone(),
            reply,
            attempts: spent + attempts,
        }]
    }
}
