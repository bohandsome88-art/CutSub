// SPDX-License-Identifier: AGPL-3.0-or-later
//! Translation UI and immutable workers; preview never edits the document.

use crate::{
    host::{on_ui_in_project, spawn_long_in_project},
    i18n::{t, tf},
    panes::Msg,
    studio::Studio,
    ui::{App, TranslationData, TranslationRow},
};
use cutsub_doc::model::{Model, SequenceId};
use cutsub_host::translation::{
    bridge::BrowserBridge,
    secrets::SessionSecrets,
    session::{self, Phase, SourceSnapshot, Ticket, TranslationJob},
    settings::{TranslationSettings, controls},
    transport::TranslationHttp,
};
use cutsub_translation::{
    TranslationError, TranslationService,
    browser::BrowserTransport,
    context::ContextRequest,
    model::*,
    orchestrator::{EventKind, TranslationEvent, TranslationOutput},
    provider::{Provider, ProviderBatch, ProviderRegistry},
    transport::{Secret, SecretStore},
};
#[path = "translation_preview.rs"]
mod translation_preview;

use slint::ComponentHandle;
use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// Sensitive edit/event payloads are deliberately omitted from Debug and activity logs.
pub enum TranslationMsg {
    Action(String),
    Edit(String, String),
    Progress(Ticket, TranslationEvent),
    Finished(Ticket, Result<TranslationOutput, TranslationError>),
    Analyzed(
        Ticket,
        Result<cutsub_translation::context::DialogueContext, TranslationError>,
    ),
    Tested(u64, Option<SequenceId>, Result<(), TranslationError>),
    Tick,
}
impl std::fmt::Debug for TranslationMsg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TranslationMsg([payload redacted])")
    }
}

/// One manual translation job and its reusable configuration.
pub struct TranslationPane {
    pub open: bool,
    settings: TranslationSettings,
    browser_bridge: Option<Arc<BrowserBridge>>,
    secrets: Arc<SessionSecrets>,
    job: TranslationJob,
    ticket: Option<Ticket>,
    scope: Option<(u64, Option<SequenceId>)>,
    source_key: Option<String>,
    source_language: String,
    prompt: PromptOptions,
    rules: String,
    feedback: String,
    online: bool,
    fallback: bool,
    workers: usize,
    named: Option<String>,
    restored: bool,
    message: String,
    dirty: Cell<bool>,
    clock: slint::Timer,
    check_cancel: Arc<AtomicBool>,
    checking: bool,
    check_generation: u64,
}
impl Default for TranslationPane {
    fn default() -> Self {
        Self {
            open: false,
            settings: TranslationSettings::default(),
            browser_bridge: None,
            secrets: Arc::new(SessionSecrets::default()),
            job: TranslationJob::default(),
            ticket: None,
            scope: None,
            source_key: None,
            source_language: "auto".into(),
            prompt: PromptOptions::default(),
            rules: String::new(),
            feedback: String::new(),
            online: false,
            fallback: false,
            workers: 1,
            named: None,
            restored: false,
            message: String::new(),
            dirty: Cell::new(true),
            clock: slint::Timer::default(),
            check_cancel: Arc::new(AtomicBool::new(false)),
            checking: false,
            check_generation: 0,
        }
    }
}
impl TranslationPane {
    fn restore(&mut self, prefs: &crate::prefs::Preferences) {
        self.settings = prefs.translation.clone();
        self.settings.normalize_standalone();
        self.restored = true;
    }
    fn persist(&self, studio: &mut Studio) {
        studio.prefs.translation = self.settings.clone();
        studio.prefs.save(&studio.host.dirs);
    }
    fn busy(&self) -> bool {
        self.job.phase() == Phase::Running || self.checking
    }
    fn edit_preview_target(&mut self, job_id: &str, key: &str, text: &str) -> bool {
        if self
            .job
            .request()
            .is_none_or(|request| request.job_id != job_id)
        {
            return false;
        }
        self.job.edit_preview(&CueKey::from(key), text)
    }
    fn finish_apply(&mut self, applied: bool) {
        if applied {
            self.job.applied();
            self.message = t("translation.applied");
            self.open = false;
        }
    }
    fn cancel_job(&mut self) {
        let job_id = self.job.request().map(|request| request.job_id.clone());
        self.job.cancel();
        if let (Some(bridge), Some(job_id)) = (&self.browser_bridge, job_id) {
            bridge.finish_job(&job_id);
        }
    }
    fn invalidate(&mut self) {
        self.cancel_job();
        self.job = TranslationJob::default();
        self.ticket = None;
        self.clock.stop();
        self.check_cancel.store(true, Ordering::Release);
        self.checking = false;
        self.check_generation = self.check_generation.wrapping_add(1);
        self.message.clear();
        self.rules.clear();
        self.feedback.clear();
        self.dirty.set(true);
    }
    /// Called whenever the committed document is refreshed, including undo/redo.
    pub fn scope_changed(&mut self, epoch: u64, model: &Model) {
        let next = (epoch, model.view.showing);
        if self.scope.is_some_and(|old| old != next) {
            self.invalidate();
            self.open = false;
            self.rules.clear();
            self.feedback.clear();
            self.source_key = None;
            self.prompt = PromptOptions::default();
            self.named = None;
            self.online = false;
            self.fallback = false;
        }
        self.scope = Some(next);
        self.job.sync_scope(epoch, model.view.showing);
        if matches!(
            self.job.phase(),
            Phase::Running | Phase::Review | Phase::Preview
        ) && self
            .job
            .snapshot()
            .is_some_and(|source| !source.matches(model))
        {
            self.cancel_job();
            self.clock.stop();
            self.rules.clear();
            self.feedback.clear();
            self.message = t("translation.sourceChanged");
        }
        self.dirty.set(true);
    }
    fn request_for(&self, cues: Vec<InputCue>) -> Result<TranslationRequest, String> {
        let profile = self
            .settings
            .selected()
            .ok_or_else(|| t("translation.chooseProfile"))?
            .clone();
        let capability = controls(profile.provider);
        if !capability.available {
            return Err(t("translation.browserUnavailable"));
        }
        let mut request = TranslationRequest::new(
            "pending",
            cues,
            &self.source_language,
            &self.settings.target_language,
            profile,
        );
        request.prompt = if capability.prompt {
            self.prompt.clone()
        } else {
            PromptOptions::default()
        };
        request.context = self
            .settings
            .context_options(capability.analysis, &self.rules);
        // The provider picker is the explicit online choice; the old
        // standalone permission switch is no longer part of this surface.
        request.online_allowed = true;
        request.limits.workers = self.workers;
        if matches!(
            request.profile.provider,
            ProviderId::BrowserGemini | ProviderId::BrowserChatGpt
        ) {
            request.limits.timeout_seconds = 300;
        }
        if self.fallback {
            request.fallback_policy =
                FallbackPolicy::Allowed(vec![ProviderId::GoogleWeb, ProviderId::BingWeb]);
        }
        request
            .validate()
            .map_err(|_| t("translation.checkSettings"))?;
        Ok(request)
    }
    fn connect_browser(&mut self) {
        if self.browser_bridge.is_none() {
            match BrowserBridge::bind(18766) {
                Ok(bridge) => self.browser_bridge = Some(bridge),
                Err(error) => {
                    self.message = error.to_string();
                    return;
                }
            }
        }
        if !self.clock.running() {
            let epoch = crate::host::project_epoch();
            self.clock.start(
                slint::TimerMode::Repeated,
                Duration::from_secs(1),
                move || {
                    on_ui_in_project(epoch, |studio, _, _| {
                        studio.handle(Msg::Translation(TranslationMsg::Tick))
                    })
                },
            );
        }
    }
    fn capture_secrets(
        &self,
        profiles: &[ProviderProfile],
    ) -> Result<Arc<SessionSecrets>, TranslationError> {
        let snapshot = SessionSecrets::default();
        for profile in profiles {
            if let Some(reference) = &profile.secret_ref
                && let Some(secret) = self.secrets.get(reference)?
            {
                snapshot.insert(reference, secret)?;
            }
        }
        Ok(Arc::new(snapshot))
    }
    pub fn update(&mut self, msg: TranslationMsg, studio: &mut Studio) {
        self.scope_changed(crate::host::project_epoch(), studio.committed());
        self.dirty.set(true);
        match msg {
            TranslationMsg::Action(action) => {
                if self.busy() && !matches!(action.as_str(), "cancel" | "close") {
                    return;
                }
                match action.as_str() {
                    "open" | "refresh" => {
                        if !self.restored {
                            self.restore(&studio.prefs);
                        }
                        self.open = true;
                    }
                    "close" => {
                        self.cancel_job();
                        self.check_cancel.store(true, Ordering::Release);
                        self.checking = false;
                        self.clock.stop();
                        self.open = false;
                    }
                    "cancel" => {
                        self.cancel_job();
                        self.check_cancel.store(true, Ordering::Release);
                        self.checking = false;
                        self.clock.stop();
                        self.message = t("translation.cancelled");
                    }
                    "import" => {
                        studio.handle(Msg::Captions(super::captions::CaptionsMsg::ImportSrt));
                    }
                    "transcribe" => {
                        self.open = false;
                        studio.handle(Msg::Captions(super::captions::CaptionsMsg::Open));
                    }
                    "browser-connect" => {
                        self.connect_browser();
                    }
                    "browser-folder" => {
                        let folder = std::env::current_exe()
                            .ok()
                            .and_then(|p| p.parent().map(|p| p.join("browser_extension")));
                        match folder.filter(|p| p.join("manifest.json").is_file()) {
                            Some(folder) => {
                                if let Err(error) =
                                    crate::platform::reveal(&folder.to_string_lossy())
                                {
                                    self.message = error.to_string();
                                }
                            }
                            None => self.message = t("translation.browserFolderMissing"),
                        }
                    }
                    "begin" => self.begin(studio, None, false),
                    "approve" => self.begin(studio, Some(self.rules.clone()), false),
                    "skip-context" => self.begin(studio, Some(String::new()), false),
                    "reanalyze" => self.begin(studio, None, true),
                    "apply" => {
                        let look = self
                            .job
                            .snapshot()
                            .and_then(|s| s.expected.first())
                            .and_then(|s| studio.committed().lanes.get(s.lane))
                            .and_then(|l| l.captions.clone())
                            .unwrap_or_default();
                        let group = self.job.request().map(|r| format!("target:{}", r.job_id));
                        match self.job.apply_command(
                            crate::host::project_epoch(),
                            studio.committed(),
                            look,
                        ) {
                            Ok(command) => {
                                studio.apply(command);
                                if studio.committed().lanes.iter().any(|(_, l)| {
                                    l.subtitle_track
                                        .as_ref()
                                        .is_some_and(|t| Some(&t.group_key) == group.as_ref())
                                }) {
                                    self.finish_apply(true);
                                } else {
                                    self.finish_apply(false);
                                }
                            }
                            Err(_) => self.message = t("translation.sourceChanged"),
                        }
                    }
                    "test" => self.test_connection(studio),
                    "restore-profiles" => {
                        self.invalidate();
                        self.settings.restore_profiles();
                        self.persist(studio);
                    }
                    "forget-key" => {
                        if let Some(reference) = self
                            .settings
                            .selected()
                            .and_then(|p| p.secret_ref.as_deref())
                        {
                            let _ = self.secrets.remove(reference);
                        }
                        self.message = t("translation.keyMissing");
                    }
                    "delete-profile" => {
                        self.invalidate();
                        let id = self.settings.selected_profile.clone();
                        if let Some(reference) = self
                            .settings
                            .selected()
                            .and_then(|p| p.secret_ref.as_deref())
                        {
                            let _ = self.secrets.remove(reference);
                        }
                        self.settings.profiles.remove(&id);
                        self.settings.selected_profile = self
                            .settings
                            .profiles
                            .profiles()
                            .first()
                            .map(|p| p.id.clone())
                            .unwrap_or_default();
                        self.persist(studio);
                    }
                    "delete-preset" => {
                        if let Some(id) = self.named.take() {
                            self.invalidate();
                            self.settings.remove_named(&id);
                            self.prompt = PromptOptions::default();
                            self.persist(studio);
                        }
                    }
                    _ => {}
                }
            }
            TranslationMsg::Edit(name, value) => {
                if let Some((job_id, key)) = name
                    .strip_prefix("preview-target:")
                    .and_then(|target| target.split_once(':'))
                {
                    self.edit_preview_target(job_id, key, &value);
                    return;
                }
                if self.busy() {
                    return;
                }
                if matches!(name.as_str(), "rules" | "feedback") {
                    if name == "rules" {
                        self.rules = value;
                    } else {
                        self.feedback = value;
                    }
                    return;
                }
                let context_unchanged = matches!(
                    name.as_str(),
                    "online"
                        | "fallback"
                        | "auto-analyze"
                        | "workers"
                        | "credential"
                        | "save-profile"
                        | "save-preset"
                );
                let previous_context =
                    context_unchanged.then(|| (self.rules.clone(), self.feedback.clone()));
                self.invalidate();
                if let Some((rules, feedback)) = previous_context {
                    self.rules = rules;
                    self.feedback = feedback;
                }
                match name.as_str() {
                    "source" => {
                        let choices = session::sources(studio.committed(), &studio.selected_ids());
                        self.source_key = value
                            .parse::<usize>()
                            .ok()
                            .and_then(|i| choices.get(i))
                            .map(|c| c.key.clone());
                        self.rules.clear();
                    }
                    "source-language" => {
                        self.source_language = value;
                        self.rules.clear();
                    }
                    "target-language" => {
                        self.settings.target_language = value;
                        self.rules.clear();
                        self.persist(studio);
                    }
                    "online" => self.online = value == "true",
                    "fallback" => self.fallback = value == "true",
                    "auto-analyze" => {
                        self.settings.auto_analyze = value == "true";
                        if !self.settings.auto_analyze {
                            self.settings.review_before_translation = false;
                        }
                        self.persist(studio);
                    }
                    "review-context" => {
                        self.settings.review_before_translation =
                            self.settings.auto_analyze && value == "true";
                        self.persist(studio);
                    }
                    "workers" => {
                        self.workers = value
                            .parse::<usize>()
                            .unwrap_or(0)
                            .saturating_add(1)
                            .clamp(1, 4)
                    }
                    "profile" => {
                        if let Some(profile) = value
                            .parse::<usize>()
                            .ok()
                            .and_then(|i| self.settings.profiles.profiles().get(i))
                        {
                            self.settings.selected_profile = profile.id.clone();
                            self.rules.clear();
                            self.feedback.clear();
                            self.persist(studio);
                        }
                    }
                    "model" | "endpoint" | "remote-routing" | "credential" => {
                        if let Some(mut profile) = self.settings.selected().cloned() {
                            match name.as_str() {
                                "model" => {
                                    profile.model =
                                        (!value.trim().is_empty()).then(|| value.trim().into())
                                }
                                "endpoint" => {
                                    profile.base_url =
                                        (!value.trim().is_empty()).then(|| value.trim().into())
                                }
                                "remote-routing" => {
                                    profile.allow_legacy_remote_routing = value == "true"
                                }
                                _ => {
                                    let reference = format!("translation:{}", profile.id);
                                    if self.secrets.insert(&reference, Secret::new(value)).is_err()
                                    {
                                        self.message = t("translation.keyMissing");
                                        return;
                                    }
                                    profile.secret_ref = Some(reference);
                                }
                            }
                            match self.settings.profiles.upsert(profile) {
                                Ok(()) => self.persist(studio),
                                Err(_) => self.message = t("translation.checkSettings"),
                            }
                        }
                    }
                    "save-profile" => {
                        if let Some(mut profile) = self.settings.selected().cloned() {
                            let name = value.trim();
                            if !name.is_empty() {
                                profile.id = name.into();
                                profile.secret_ref = None;
                                match self.settings.profiles.upsert(profile) {
                                    Ok(()) => {
                                        self.settings.selected_profile = name.into();
                                        self.persist(studio);
                                    }
                                    Err(_) => self.message = t("translation.checkSettings"),
                                }
                            }
                        }
                    }
                    "prompt" => {
                        let mut default_prompt = self.prompt.clone();
                        default_prompt.custom_system_prompt.clear();
                        let rendered = cutsub_translation::prompt::editable_system_prompt(
                            &self.source_language,
                            &self.settings.target_language,
                            &default_prompt,
                        )
                        .unwrap_or_default();
                        self.prompt.custom_system_prompt = if value.trim() == rendered.trim() {
                            String::new()
                        } else {
                            value
                        };
                    }
                    "preset" => {
                        let builtin =
                            cutsub_translation::prompt::translation_presets().unwrap_or_default();
                        let index = value.parse::<usize>().unwrap_or(usize::MAX);
                        if let Some(preset) = builtin.get(index) {
                            self.prompt = PromptOptions {
                                preset_id: preset.id.clone(),
                                ..PromptOptions::default()
                            };
                            self.named = None;
                        } else if let Some(preset) = index
                            .checked_sub(builtin.len())
                            .and_then(|i| self.settings.named_presets.get(i))
                        {
                            self.prompt = preset.options.clone();
                            self.named = Some(preset.id.clone());
                        }
                    }
                    "save-preset" => match self.settings.save_named(&value, self.prompt.clone()) {
                        Ok(id) => {
                            self.named = Some(id);
                            self.persist(studio);
                        }
                        Err(_) => self.message = t("translation.namePreset"),
                    },
                    _ => {}
                }
            }
            TranslationMsg::Progress(ticket, event) => {
                let review = matches!(&event.kind, EventKind::ReviewRequired(_));
                let recovery = match &event.kind {
                    EventKind::ProviderChanged {
                        to: ProviderId::GoogleWeb,
                        ..
                    } => Some("Google"),
                    EventKind::ProviderChanged {
                        to: ProviderId::BingWeb,
                        ..
                    } => Some("Bing"),
                    _ => None,
                };
                if self.job.event(
                    crate::host::project_epoch(),
                    studio.committed(),
                    &ticket,
                    event,
                ) {
                    if let Some(context) = self.job.context() {
                        self.rules = context.rules.clone();
                    }
                    if review {
                        self.clock.stop();
                        self.message = t("translation.reviewRequired");
                    } else if let Some(provider) = recovery {
                        self.message = format!("{} · {provider}", t("translation.working"));
                    }
                }
            }
            TranslationMsg::Finished(ticket, result) => {
                if self.job.finish(
                    crate::host::project_epoch(),
                    studio.committed(),
                    &ticket,
                    result,
                ) {
                    self.clock.stop();
                    log::info!(
                        "translation UI finished: phase={:?} accepted={} elapsed_s={}",
                        self.job.phase(),
                        self.job.completed(),
                        self.job.elapsed_seconds()
                    );
                    if self.job.phase() == Phase::Preview {
                        self.message = t("translation.previewReady");
                    } else if self.job.phase() != Phase::Review {
                        self.message = self.job.message().into();
                    }
                }
            }
            TranslationMsg::Analyzed(ticket, result) => match result {
                Ok(context) => {
                    let event = TranslationEvent {
                        job_id: ticket.job_id.clone(),
                        kind: EventKind::ReviewRequired(context),
                    };
                    if self.job.event(
                        crate::host::project_epoch(),
                        studio.committed(),
                        &ticket,
                        event,
                    ) {
                        self.clock.stop();
                        self.rules = self.job.context().unwrap().rules.clone();
                        self.message = t("translation.reviewRequired");
                    }
                }
                Err(error) => {
                    if self.job.finish(
                        crate::host::project_epoch(),
                        studio.committed(),
                        &ticket,
                        Err(error),
                    ) {
                        self.clock.stop();
                        self.message = self.job.message().into();
                    }
                }
            },
            TranslationMsg::Tested(generation, sequence, result) => {
                if self.checking
                    && generation == self.check_generation
                    && sequence == studio.committed().view.showing
                {
                    self.checking = false;
                    self.message = if result.is_ok() {
                        t("translation.connectionOk")
                    } else {
                        t("translation.connectionFailed")
                    };
                }
            }
            TranslationMsg::Tick => {}
        }
        if self.open
            && self.settings.selected().is_some_and(|profile| {
                matches!(
                    profile.provider,
                    ProviderId::BrowserGemini | ProviderId::BrowserChatGpt
                )
            })
        {
            self.connect_browser();
        }
    }
    fn begin(&mut self, studio: &Studio, approved: Option<String>, reanalyze: bool) {
        let resuming = approved.is_some() || reanalyze;
        let result = (|| {
            let snapshot = if resuming {
                let source = self
                    .job
                    .snapshot()
                    .ok_or_else(|| t("translation.chooseSource"))?
                    .clone();
                if !source.matches(studio.committed()) {
                    return Err(t("translation.sourceChanged"));
                }
                source
            } else {
                let choices = session::sources(studio.committed(), &studio.selected_ids());
                let choice = match &self.source_key {
                    Some(key) => choices.iter().find(|c| &c.key == key),
                    None => choices.first(),
                }
                .ok_or_else(|| t("translation.chooseSource"))?;
                self.source_key = Some(choice.key.clone());
                SourceSnapshot::capture(studio.committed(), choice)
                    .map_err(|_| t("translation.chooseSource"))?
            };
            let mut request = self.request_for(snapshot.inputs())?;
            if let Some(rules) = approved {
                request.context.approved_rules = Some(rules);
            }
            if reanalyze {
                request.context.auto_analyze = true;
                request.context.approved_rules = None;
            }
            let browser = self.browser_bridge.clone();
            if matches!(
                request.profile.provider,
                ProviderId::BrowserGemini | ProviderId::BrowserChatGpt
            ) && !browser.as_ref().is_some_and(|b| b.connected())
            {
                return Err(t("translation.browserUnavailable"));
            }
            let secrets = self
                .capture_secrets(&[request.profile.clone()])
                .map_err(|_| t("translation.keyMissing"))?;
            let previous_browser_job = if resuming {
                self.job.request().map(|request| request.job_id.clone())
            } else {
                self.cancel_job();
                None
            };
            let ticket = self
                .job
                .start(crate::host::project_epoch(), snapshot, request)?;
            let request = self.job.request().unwrap().clone();
            if let (Some(bridge), Some(previous)) = (&browser, previous_browser_job) {
                bridge.resume_job(&previous, &request.job_id);
            }
            let cancel = self.job.cancel_flag().unwrap();
            self.ticket = Some(ticket.clone());
            self.message = t("translation.working");
            let epoch = ticket.project;
            let progress_ticket = ticket.clone();
            let finished_ticket = ticket.clone();
            let previous_rules = self.rules.clone();
            let feedback = self.feedback.clone();
            let queued_at = std::time::Instant::now();
            self.clock.start(
                slint::TimerMode::Repeated,
                Duration::from_secs(1),
                move || {
                    on_ui_in_project(epoch, |studio, _, _| {
                        studio.handle(Msg::Translation(TranslationMsg::Tick))
                    })
                },
            );
            if reanalyze {
                spawn_long_in_project(
                    move || {
                        log::info!(
                            "translation analysis started: queue_ms={} cues={} provider={:?}",
                            queued_at.elapsed().as_millis(),
                            request.cues.len(),
                            request.profile.provider
                        );
                        let registry = browser_registry(&secrets, browser.as_deref());
                        let mut input = ContextRequest::new(request);
                        input.previous_rules = previous_rules;
                        input.feedback = feedback;
                        TranslationService::new(&registry).analyze(input, &cancel)
                    },
                    move |studio, _, _, result| {
                        studio.handle(Msg::Translation(TranslationMsg::Analyzed(
                            finished_ticket,
                            result,
                        )))
                    },
                );
            } else {
                spawn_long_in_project(
                    move || {
                        log::info!(
                            "translation started: queue_ms={} cues={} provider={:?} workers={} fallback={:?}",
                            queued_at.elapsed().as_millis(),
                            request.cues.len(),
                            request.profile.provider,
                            request.limits.workers,
                            request.fallback_policy
                        );
                        let registry = browser_registry(&secrets, browser.as_deref());
                        TranslationService::new(&registry).run(request, &cancel, &move |event| {
                            match &event.kind {
                                EventKind::Stage(stage) => {
                                    log::info!("translation stage: {stage:?}")
                                }
                                EventKind::ProviderChanged { from, to } => {
                                    log::info!("translation recovery: {from:?} -> {to:?}")
                                }
                                EventKind::BatchAccepted {
                                    completed, total, ..
                                } => log::info!("translation accepted: {completed}/{total}"),
                                EventKind::Failed(kind) => {
                                    log::warn!("translation failed: {kind:?}")
                                }
                                EventKind::Cancelled => log::info!("translation cancelled"),
                                _ => {}
                            }
                            let ticket = progress_ticket.clone();
                            let posted_at = std::time::Instant::now();
                            on_ui_in_project(epoch, move |studio, _, _| {
                                let delay = posted_at.elapsed();
                                if delay > Duration::from_millis(250) {
                                    log::warn!(
                                        "translation UI delivery delayed: {} ms",
                                        delay.as_millis()
                                    );
                                }
                                studio.handle(Msg::Translation(TranslationMsg::Progress(
                                    ticket, event,
                                )))
                            });
                        })
                    },
                    move |studio, _, _, result| {
                        studio.handle(Msg::Translation(TranslationMsg::Finished(
                            finished_ticket,
                            result,
                        )))
                    },
                );
            }
            Ok::<(), String>(())
        })();
        if let Err(message) = result {
            self.message = message;
        }
    }
    fn test_connection(&mut self, studio: &Studio) {
        let result = (|| {
            let mut request = self.request_for(vec![InputCue {
                key: CueKey::from("connection"),
                source: "Connection test".into(),
                draft: None,
                speaker: None,
            }])?;
            if matches!(
                request.profile.provider,
                ProviderId::BrowserGemini | ProviderId::BrowserChatGpt
            ) {
                self.message = t(
                    if self.browser_bridge.as_ref().is_some_and(|b| b.connected()) {
                        "translation.connectionOk"
                    } else {
                        "translation.browserUnavailable"
                    },
                );
                return Ok(());
            }
            request.context.auto_analyze = false;
            request.context.review_before_translation = false;
            request.context.approved_rules = Some(String::new());
            request.prompt = PromptOptions::default();
            request.limits.timeout_seconds = 15;
            request.limits.batch_response_tokens = 64;
            let secrets = self
                .capture_secrets(&[request.profile.clone()])
                .map_err(|_| t("translation.keyMissing"))?;
            self.check_generation = self.check_generation.wrapping_add(1);
            let generation = self.check_generation;
            let sequence = studio.committed().view.showing;
            self.check_cancel = Arc::new(AtomicBool::new(false));
            let cancel = self.check_cancel.clone();
            self.checking = true;
            self.message = t("translation.testing");
            spawn_long_in_project(
                move || {
                    ProviderRegistry::new(&TranslationHttp, &*secrets)
                        .run_batch(
                            &ProviderBatch {
                                request: &request,
                                cues: &request.cues,
                            },
                            &cancel,
                        )
                        .map(|_| ())
                },
                move |studio, _, _, result| {
                    studio.handle(Msg::Translation(TranslationMsg::Tested(
                        generation, sequence, result,
                    )))
                },
            );
            Ok::<(), String>(())
        })();
        if let Err(message) = result {
            self.message = message;
        }
    }
    /// Publish only after a change, so frame delivery never rebuilds every preview row.
    pub fn publish(&self, studio: &Studio, app: &App) {
        if !self.dirty.replace(false) {
            return;
        }
        let choices = session::sources(studio.committed(), &studio.selected_ids());
        let selected = match &self.source_key {
            Some(key) => choices.iter().position(|c| &c.key == key),
            None => (!choices.is_empty()).then_some(0),
        };
        let profile = self.settings.selected();
        let capability = controls(profile.map_or(ProviderId::GoogleWeb, |p| p.provider));
        let builtin = cutsub_translation::prompt::translation_presets().unwrap_or_default();
        let preset = self
            .named
            .as_ref()
            .and_then(|id| {
                self.settings
                    .named_presets
                    .iter()
                    .position(|p| &p.id == id)
                    .map(|i| i + builtin.len())
            })
            .or_else(|| builtin.iter().position(|p| p.id == self.prompt.preset_id));
        let model = |strings: Vec<String>| -> slint::ModelRc<slint::SharedString> {
            Rc::new(slint::VecModel::from(
                strings
                    .into_iter()
                    .map(slint::SharedString::from)
                    .collect::<Vec<_>>(),
            ))
            .into()
        };
        let rows = preview_rows(&self.job);
        let data = TranslationData {
            open: self.open,
            running: self.busy(),
            review: self.job.phase() == Phase::Review,
            ready: self.job.can_apply()
                && self
                    .job
                    .snapshot()
                    .is_some_and(|s| s.matches(studio.committed())),
            sources: model(choices.iter().map(|c| c.label.clone()).collect()),
            source: selected.map_or(-1, |i| i as i32),
            profiles: model(
                self.settings
                    .profiles
                    .profiles()
                    .iter()
                    .map(|p| p.id.clone())
                    .collect(),
            ),
            profile: self
                .settings
                .profiles
                .profiles()
                .iter()
                .position(|p| Some(p.id.as_str()) == profile.map(|p| p.id.as_str()))
                .map_or(-1, |i| i as i32),
            profile_id: profile.map_or("", |p| p.id.as_str()).into(),
            source_language: self.source_language.as_str().into(),
            target_language: self.settings.target_language.as_str().into(),
            model: profile
                .and_then(|p| p.model.as_deref())
                .unwrap_or("")
                .into(),
            endpoint: profile
                .and_then(|p| p.base_url.as_deref())
                .unwrap_or("")
                .into(),
            has_key: profile
                .and_then(|p| p.secret_ref.as_ref())
                .is_some_and(|r| self.secrets.get(r).is_ok_and(|v| v.is_some())),
            model_enabled: capability.model,
            endpoint_enabled: capability.endpoint,
            credentials_enabled: capability.credentials,
            prompt_enabled: capability.prompt,
            analysis_enabled: capability.analysis,
            browser: profile.is_some_and(|p| {
                matches!(
                    p.provider,
                    ProviderId::BrowserGemini | ProviderId::BrowserChatGpt
                )
            }),
            browser_address: self
                .browser_bridge
                .as_ref()
                .map(|b| format!("http://{}", b.address()))
                .unwrap_or_default()
                .into(),
            browser_status: if self.browser_bridge.as_ref().is_some_and(|b| b.connected()) {
                t("translation.browserConnected")
            } else {
                t("translation.browserWaiting")
            }
            .into(),
            online: self.online,
            fallback: self.fallback,
            auto_analyze: self.settings.auto_analyze,
            review_context: self.settings.auto_analyze && self.settings.review_before_translation,
            workers: self.workers as i32,
            presets: model(
                builtin
                    .iter()
                    .map(|p| p.name.clone())
                    .chain(self.settings.named_presets.iter().map(|p| p.name.clone()))
                    .collect(),
            ),
            preset: preset.map_or(-1, |i| i as i32),
            custom_preset: self.named.is_some(),
            prompt: cutsub_translation::prompt::editable_system_prompt(
                &self.source_language,
                &self.settings.target_language,
                &self.prompt,
            )
            .unwrap_or_default()
            .into(),
            rules: self.rules.as_str().into(),
            feedback: self.feedback.as_str().into(),
            context_summary: self
                .job
                .context()
                .map(|c| tf("translation.sampled", &[&c.sampled_cues, &c.total_cues]))
                .unwrap_or_default()
                .into(),
            message: self.message.as_str().into(),
            warnings: self.job.warnings().join("\n").into(),
            completed: self.job.completed() as i32,
            total: self.job.request().map_or(0, |r| r.cues.len()) as i32,
            elapsed: self.job.elapsed_seconds().min(i32::MAX as u64) as i32,
            rows: translation_preview::publish_rows(
                app.global::<crate::ui::Translation>().get_data().rows,
                rows,
            ),
        };
        app.global::<crate::ui::Translation>().set_data(data);
    }
}

fn preview_rows(job: &TranslationJob) -> Vec<TranslationRow> {
    let (Some(snapshot), Some(request)) = (job.snapshot(), job.request()) else {
        return Vec::new();
    };
    let partial = matches!(job.phase(), Phase::Failed | Phase::Cancelled) && job.can_apply();
    snapshot
        .expected
        .iter()
        .filter(|cue| !partial || job.accepted().contains_key(&CueKey(cue.key.clone())))
        .map(|cue| {
            let target = job.accepted().get(&CueKey(cue.key.clone()));
            TranslationRow {
                key: cue.key.as_str().into(),
                job_id: request.job_id.as_str().into(),
                source: cue.text.as_str().into(),
                target: target.map_or("", |accepted| accepted.text.as_str()).into(),
                provider: target
                    .map(|accepted| {
                        format!(
                            "{:?}{}",
                            accepted.provider.unwrap_or(ProviderId::GoogleWeb),
                            if accepted.fallback {
                                " · recovery"
                            } else {
                                ""
                            }
                        )
                    })
                    .unwrap_or_default()
                    .into(),
            }
        })
        .collect()
}

fn browser_registry<'a>(
    secrets: &'a SessionSecrets,
    browser: Option<&'a BrowserBridge>,
) -> ProviderRegistry<'a> {
    let registry = ProviderRegistry::new(&TranslationHttp, secrets);
    if let Some(browser) = browser {
        registry.with_browser(browser)
    } else {
        registry
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cutsub_doc::model::CaptionLook;
    use cutsub_translation::orchestrator::TranslatedCue;
    use cutsub_translation::transport::{Secret, SecretStore};
    #[test]
    fn translation_target_is_separate_from_stt_language() {
        let mut prefs = crate::prefs::Preferences::default();
        prefs.caption_language = Some("ja".into());
        prefs.translation.target_language = "vi".into();
        let mut pane = TranslationPane::default();
        pane.restore(&prefs);
        let request = pane
            .request_for(vec![InputCue {
                key: CueKey::from("a"),
                source: "hello".into(),
                draft: None,
                speaker: None,
            }])
            .unwrap();
        assert_eq!(request.target_language, "vi");
        assert_eq!(prefs.caption_language.as_deref(), Some("ja"));
    }
    #[test]
    fn translation_web_request_explicitly_skips_inapplicable_analysis_and_prompt() {
        let mut pane = TranslationPane::default();
        pane.prompt.custom_system_prompt = "private custom prompt".into();
        pane.settings.auto_analyze = true;
        let request = pane
            .request_for(vec![InputCue {
                key: CueKey::from("a"),
                source: "hello".into(),
                draft: None,
                speaker: None,
            }])
            .unwrap();
        assert!(!request.context.auto_analyze);
        assert_eq!(request.context.approved_rules, Some(String::new()));
        assert_eq!(request.prompt, PromptOptions::default());
    }
    #[test]
    fn translation_request_allows_selected_online_provider_without_a_hidden_toggle() {
        let pane = TranslationPane::default();
        let request = pane
            .request_for(vec![InputCue {
                key: CueKey::from("a"),
                source: "hello".into(),
                draft: None,
                speaker: None,
            }])
            .unwrap();
        assert!(request.online_allowed);
    }
    #[test]
    fn translation_credentials_are_captured_for_each_worker() {
        let pane = TranslationPane::default();
        pane.secrets
            .insert("session:test", Secret::new("first-key"))
            .unwrap();
        let mut profile = ProviderProfile::new("p", ProviderId::OpenAi);
        profile.secret_ref = Some("session:test".into());
        let snapshot = pane.capture_secrets(&[profile]).unwrap();
        pane.secrets
            .insert("session:test", Secret::new("second-key"))
            .unwrap();
        assert_eq!(
            snapshot.get("session:test").unwrap().unwrap().expose(),
            "first-key"
        );
    }
    #[test]
    fn translation_browser_request_keeps_review_separate_from_analysis_and_custom_prompt() {
        for profile in ["Gemini Web", "ChatGPT Web"] {
            let mut pane = TranslationPane::default();
            pane.settings.selected_profile = profile.into();
            pane.settings.auto_analyze = true;
            pane.settings.review_before_translation = false;
            pane.prompt.custom_system_prompt = "Use the user's character names.".into();
            let input = vec![InputCue {
                key: CueKey::from("a"),
                source: "Hello".into(),
                draft: None,
                speaker: None,
            }];
            let request = pane.request_for(input.clone()).unwrap();
            assert!(request.context.auto_analyze);
            assert!(!request.context.review_before_translation);
            assert_eq!(request.context.approved_rules, None);
            assert_eq!(
                request.prompt.custom_system_prompt,
                "Use the user's character names."
            );
            pane.settings.auto_analyze = false;
            let skipped = pane.request_for(input).unwrap();
            assert!(!skipped.context.auto_analyze && !skipped.context.review_before_translation);
            assert_eq!(skipped.context.approved_rules, Some(String::new()));
        }
    }
    fn pending_preview_pane() -> (
        crate::doc_view::bench::Bench,
        TranslationPane,
        session::Ticket,
        TranslationOutput,
    ) {
        let mut bench = crate::doc_view::bench::Bench::new();
        bench.apply(&cutsub_doc::commands::Command::ImportSubtitles {
            cues: vec![
                cutsub_doc::commands::Cue {
                    start: cutsub_doc::Tick::ZERO,
                    len: cutsub_doc::TickLen::new(705_600_000).unwrap(),
                    words: "First source".into(),
                },
                cutsub_doc::commands::Cue {
                    start: cutsub_doc::Tick::new(1_000_000_000),
                    len: cutsub_doc::TickLen::new(705_600_000).unwrap(),
                    words: "Second source".into(),
                },
            ],
            look: CaptionLook::default(),
        });
        let choice = session::sources(bench.doc(), &[]).remove(0);
        let snapshot = SourceSnapshot::capture(bench.doc(), &choice).unwrap();
        let mut pane = TranslationPane::default();
        let request = pane.request_for(snapshot.inputs()).unwrap();
        let ticket = pane.job.start(1, snapshot, request.clone()).unwrap();
        let output = TranslationOutput {
            job_id: ticket.job_id.clone(),
            cues: request
                .cues
                .iter()
                .map(|cue| TranslatedCue {
                    key: cue.key.clone(),
                    text: format!("translated {}", cue.source),
                    provider: Some(ProviderId::GoogleWeb),
                    profile_id: Some("google".into()),
                    model: None,
                    prompt_version: cutsub_translation::prompt::PROMPT_VERSION,
                    attempts: 1,
                    fallback: false,
                    rewritten: false,
                    retained_draft: false,
                    warnings: vec![],
                })
                .collect(),
            warnings: vec![],
        };
        (bench, pane, ticket, output)
    }
    fn preview_pane() -> TranslationPane {
        let (bench, mut pane, ticket, output) = pending_preview_pane();
        assert!(pane.job.finish(1, bench.doc(), &ticket, Ok(output)));
        pane
    }
    #[test]
    fn translation_failed_preview_exposes_only_accepted_editable_targets() {
        let (bench, mut pane, ticket, output) = pending_preview_pane();
        let accepted = output.cues[0].clone();
        let key = accepted.key.0.clone();
        assert!(pane.job.event(
            1,
            bench.doc(),
            &ticket,
            TranslationEvent {
                job_id: ticket.job_id.clone(),
                kind: EventKind::BatchAccepted {
                    cues: vec![accepted],
                    completed: 1,
                    total: 2
                },
            }
        ));
        assert!(pane.job.finish(
            1,
            bench.doc(),
            &ticket,
            Err(TranslationError::new(
                cutsub_translation::TranslationErrorKind::InvalidOutput,
                "Later batch was invalid",
            ))
        ));
        let rows = preview_rows(&pane.job);
        assert_eq!(
            rows.len(),
            1,
            "failed preview must not expose an editable unaccepted target"
        );
        assert_eq!(rows[0].key.as_str(), key);
        assert_eq!(rows[0].source.as_str(), "First source");
        assert!(!rows[0].provider.is_empty());
        assert!(pane.edit_preview_target(&ticket.job_id, &key, "Edited accepted target"));
        assert_eq!(
            preview_rows(&pane.job)[0].target.as_str(),
            "Edited accepted target"
        );
    }
    #[test]
    fn translation_cancelled_preview_exposes_only_accepted_editable_targets() {
        let (bench, mut pane, ticket, output) = pending_preview_pane();
        let accepted = output.cues[0].clone();
        let key = accepted.key.0.clone();
        assert!(pane.job.event(
            1,
            bench.doc(),
            &ticket,
            TranslationEvent {
                job_id: ticket.job_id.clone(),
                kind: EventKind::BatchAccepted {
                    cues: vec![accepted],
                    completed: 1,
                    total: 2
                },
            }
        ));
        pane.job.cancel();
        assert_eq!(pane.job.phase(), Phase::Cancelled);
        let rows = preview_rows(&pane.job);
        assert_eq!(
            rows.len(),
            1,
            "cancelled preview must not expose an editable unaccepted target"
        );
        assert_eq!(rows[0].key.as_str(), key);
        assert_eq!(rows[0].source.as_str(), "First source");
        assert!(!rows[0].provider.is_empty());
        assert!(pane.edit_preview_target(&ticket.job_id, &key, "Edited accepted target"));
        assert_eq!(
            preview_rows(&pane.job)[0].target.as_str(),
            "Edited accepted target"
        );
    }
    #[test]
    fn translation_preview_rows_keep_job_and_cue_identity_when_editing() {
        let mut pane = preview_pane();
        let rows = preview_rows(&pane.job);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].source.to_string(), "First source");
        assert_eq!(rows[1].source.to_string(), "Second source");
        let first = pane.job.request().unwrap().cues[0].key.0.clone();
        let second = pane.job.request().unwrap().cues[1].key.0.clone();
        let job_id = pane.job.request().unwrap().job_id.clone();
        assert_eq!(rows[0].key.as_str(), first);
        assert_eq!(rows[1].key.as_str(), second);
        assert_eq!(rows[0].job_id.as_str(), job_id);
        assert!(!pane.edit_preview_target("stale-job", rows[1].key.as_str(), "wrong job"));
        assert!(pane.edit_preview_target(
            rows[1].job_id.as_str(),
            rows[1].key.as_str(),
            "Edited second"
        ));
        let edited = preview_rows(&pane.job);
        assert_eq!(edited[0].target.to_string(), "translated First source");
        assert_eq!(edited[1].target.to_string(), "Edited second");
    }
    #[test]
    fn applying_a_new_translation_group_closes_only_after_success() {
        let mut applied = preview_pane();
        applied.open = true;
        applied.finish_apply(true);
        assert!(!applied.open);
        assert_eq!(applied.job.phase(), Phase::Applied);

        let mut rejected = preview_pane();
        rejected.open = true;
        rejected.finish_apply(false);
        assert!(rejected.open);
        assert_eq!(rejected.job.phase(), Phase::Preview);
    }
    #[test]
    fn translation_activity_and_debug_never_quote_keys_or_subtitles() {
        for msg in [
            TranslationMsg::Edit("credential".into(), "fake-private-key".into()),
            TranslationMsg::Edit("prompt".into(), "private subtitle words".into()),
        ] {
            let debug = format!("{msg:?}");
            assert!(!debug.contains("fake-private-key") && !debug.contains("private subtitle"));
            assert!(crate::panes::activity(&crate::panes::Msg::Translation(msg)).is_none());
        }
    }
    #[test]
    fn translation_project_scope_does_not_carry_private_prompt_or_online_permission() {
        let mut pane = TranslationPane {
            scope: Some((1, None)),
            online: true,
            fallback: true,
            ..TranslationPane::default()
        };
        pane.prompt.custom_system_prompt = "Private instructions from project A".into();
        pane.rules = "Private context".into();
        pane.scope_changed(2, &Model::default());
        assert_eq!(pane.prompt, PromptOptions::default());
        assert!(!pane.online && !pane.fallback);
        assert!(pane.rules.is_empty());
    }
    #[test]
    fn translation_invalidating_request_discards_context_and_feedback() {
        let mut pane = TranslationPane {
            rules: "Context from the old source".into(),
            feedback: "Feedback about the old source".into(),
            ..TranslationPane::default()
        };
        pane.invalidate();
        assert!(pane.rules.is_empty());
        assert!(pane.feedback.is_empty());
    }
    #[test]
    fn translation_edited_source_discards_context_and_feedback() {
        use cutsub_doc::{Origin, commands::Command};
        let mut bench = crate::doc_view::bench::Bench::new();
        bench.apply(&Command::ImportSubtitles {
            cues: vec![cutsub_doc::commands::Cue {
                start: cutsub_doc::Tick::ZERO,
                len: cutsub_doc::TickLen::new(705_600_000).unwrap(),
                words: "Old source".into(),
            }],
            look: CaptionLook::default(),
        });
        let mut pane = TranslationPane::default();
        pane.scope_changed(1, bench.doc());
        let snapshot =
            SourceSnapshot::capture(bench.doc(), &session::sources(bench.doc(), &[])[0]).unwrap();
        let request = pane.request_for(snapshot.inputs()).unwrap();
        pane.job.start(1, snapshot, request).unwrap();
        pane.rules = "Old rules".into();
        pane.feedback = "Old feedback".into();
        let id = bench.doc().items.iter().next().unwrap().0;
        let mut edit = bench.document.begin("Edit source", Origin(0));
        edit.items
            .update(id, |item| {
                if let cutsub_doc::model::Content::Title(title) = &mut item.content {
                    title.content = "New source".into();
                }
            })
            .unwrap();
        bench.document = edit.commit().unwrap().into_document();
        pane.scope_changed(1, bench.doc());
        assert!(pane.rules.is_empty());
        assert!(pane.feedback.is_empty());
        assert!(!pane.busy());
    }
}
