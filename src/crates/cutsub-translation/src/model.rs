// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Text and configuration cross this boundary; document timing and credentials do not.

use crate::{TranslationError, TranslationErrorKind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// A cue's stable identity, unrelated to its current row on screen.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CueKey(pub String);

impl From<&str> for CueKey {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

/// One cue's source and optional draft. Its clock remains with the document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputCue {
    /// Stable cue identity.
    pub key: CueKey,
    /// Original words, not the previous translation.
    pub source: String,
    /// Existing translation when rewriting.
    pub draft: Option<String>,
    /// A speaker label for context, not for the displayed reply.
    pub speaker: Option<String>,
}

/// The operation requested on the cue text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranslationMode {
    /// Translate original words into the target language.
    Translate,
    /// Revise an existing draft against the original.
    Rewrite,
}

/// A service implementation; custom compatible endpoints use `OpenAi` profiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderId {
    /// Keyless Google web translation.
    GoogleWeb,
    /// Keyless Bing web translation.
    BingWeb,
    /// Google's compatible AI Studio endpoint.
    GoogleAiStudio,
    /// OpenAI or a custom OpenAI-compatible service.
    OpenAi,
    /// An explicitly configured Ollama service.
    Ollama,
    /// Gemini through the paired browser extension.
    BrowserGemini,
    /// ChatGPT through the paired browser extension.
    BrowserChatGpt,
    /// An optional CapCap remote server.
    Remote,
}

/// Persistable provider configuration. Credentials live outside this value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderProfile {
    /// User-visible profile identity, also separating caches.
    pub id: String,
    /// The service implementation.
    pub provider: ProviderId,
    /// A chosen model, when the service has models.
    pub model: Option<String>,
    /// A configured service endpoint, without embedded credentials.
    pub base_url: Option<String>,
    /// A reference into the host's secret store, never the secret itself.
    pub secret_ref: Option<String>,
    /// Explicit endpoint/model options, never inferred from a model name.
    #[serde(default)]
    pub completion: CompletionOptions,
    /// Explicit permission for legacy Remote to choose upstream services and
    /// fallback itself. The old protocol cannot enforce our provider allowlist.
    #[serde(default)]
    pub allow_legacy_remote_routing: bool,
}

impl ProviderProfile {
    /// A profile awaiting optional model and endpoint choices.
    pub fn new(id: impl Into<String>, provider: ProviderId) -> Self {
        Self {
            id: id.into(),
            provider,
            model: None,
            base_url: None,
            secret_ref: None,
            completion: CompletionOptions::default(),
            allow_legacy_remote_routing: false,
        }
    }
}

/// The token-limit field accepted by the configured compatible endpoint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenLimitField {
    /// Conventional compatible completion limit.
    #[default]
    MaxTokens,
    /// Completion plus reasoning token limit used by some reasoning APIs.
    MaxCompletionTokens,
}

/// Explicit reasoning settings supported by the person's chosen API/model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    /// The model's low reasoning budget.
    Low,
    /// The model's medium reasoning budget.
    Medium,
    /// The model's high reasoning budget.
    High,
}

/// Optional, explicitly selected wire capabilities. Defaults send no reasoning
/// or temperature options, avoiding guesses based on provider/model names.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CompletionOptions {
    /// Token-limit field this compatible endpoint accepts.
    pub max_tokens_field: TokenLimitField,
    /// Reasoning effort, only when explicitly configured for a supporting model.
    pub reasoning_effort: Option<ReasoningEffort>,
}

/// Prompt choices captured for this job, not read from global settings mid-run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PromptOptions {
    /// Bundled preset identity.
    pub preset_id: String,
    /// An optional editable system prompt.
    pub custom_system_prompt: String,
    /// Additional style guidance.
    pub style_instruction: String,
    /// The input words were captured from on-screen text.
    pub ocr_capture: bool,
}

impl Default for PromptOptions {
    fn default() -> Self {
        Self {
            preset_id: "general_default".into(),
            custom_system_prompt: String::new(),
            style_instruction: String::new(),
            ocr_capture: false,
        }
    }
}

/// The context choices and rules approved for one job.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextOptions {
    /// Whether to learn context when approved rules have not been supplied.
    pub auto_analyze: bool,
    /// Whether learned rules must be reviewed before translation.
    pub review_before_translation: bool,
    /// Explicit rules; an empty string intentionally means no rules.
    pub approved_rules: Option<String>,
}

impl Default for ContextOptions {
    fn default() -> Self {
        Self {
            auto_analyze: true,
            review_before_translation: true,
            approved_rules: None,
        }
    }
}

/// Request limits. Provider-specific planners can supply smaller limits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchLimits {
    /// Maximum cue count; zero lets the planner use its token budget.
    pub max_segments: usize,
    /// Maximum estimated input characters in a multi-cue batch.
    pub max_chars: usize,
    /// Available context token budget.
    pub context_tokens: usize,
    /// Maximum response tokens.
    pub max_output_tokens: usize,
    /// Estimated response tokens per ordered batch.
    pub batch_response_tokens: usize,
    /// Concurrent batches, from one through four.
    pub workers: usize,
    /// Finite request deadline in seconds.
    pub timeout_seconds: u64,
}

impl Default for BatchLimits {
    fn default() -> Self {
        Self {
            max_segments: 0,
            max_chars: 12_000,
            context_tokens: 64_000,
            max_output_tokens: 8_192,
            batch_response_tokens: 1_800,
            workers: 1,
            timeout_seconds: 300,
        }
    }
}

/// Provider transitions the person has allowed. No implicit network fallback.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FallbackPolicy {
    /// Keep the selected provider only.
    #[default]
    Disabled,
    /// Try only these providers, in this order.
    Allowed(Vec<ProviderId>),
}

/// One immutable job snapshot. It contains neither timestamps nor API keys.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationRequest {
    /// Job identity used to discard late events.
    pub job_id: String,
    /// Translate or rewrite.
    pub mode: TranslationMode,
    /// Cues in document order, identified independently of that order.
    pub cues: Vec<InputCue>,
    /// Source language; `auto` remains `auto`.
    pub source_language: String,
    /// Explicit output language.
    pub target_language: String,
    /// Captured service configuration.
    pub profile: ProviderProfile,
    /// Captured prompt choices.
    pub prompt: PromptOptions,
    /// Captured context choices.
    pub context: ContextOptions,
    /// Batching and deadline limits.
    pub limits: BatchLimits,
    /// Allowed recovery providers.
    pub fallback_policy: FallbackPolicy,
    /// Explicit permission to send words outside the machine.
    pub online_allowed: bool,
}

impl TranslationRequest {
    /// A job with conservative defaults and no automatic online permission.
    pub fn new(
        job_id: impl Into<String>,
        cues: Vec<InputCue>,
        source: impl Into<String>,
        target: impl Into<String>,
        profile: ProviderProfile,
    ) -> Self {
        Self {
            job_id: job_id.into(),
            mode: TranslationMode::Translate,
            cues,
            source_language: source.into(),
            target_language: target.into(),
            profile,
            prompt: PromptOptions::default(),
            context: ContextOptions::default(),
            limits: BatchLimits::default(),
            fallback_policy: FallbackPolicy::Disabled,
            online_allowed: false,
        }
    }

    /// Refuse incomplete jobs before any provider is contacted.
    pub fn validate(&self) -> Result<(), TranslationError> {
        let invalid = |message| TranslationError::new(TranslationErrorKind::Configuration, message);
        if self.job_id.trim().is_empty() || self.profile.id.trim().is_empty() {
            return Err(invalid("A job and provider profile must have an identity."));
        }
        validate_cues(&self.cues, self.mode)?;
        if self.source_language.trim().is_empty()
            || self.target_language.trim().is_empty()
            || self.target_language.trim().eq_ignore_ascii_case("auto")
        {
            return Err(invalid("Choose a source and an explicit target language."));
        }
        let limits = &self.limits;
        if !(1..=4).contains(&limits.workers)
            || limits.timeout_seconds == 0
            || limits.context_tokens == 0
            || limits.max_output_tokens == 0
            || limits.max_chars == 0
            || limits.batch_response_tokens == 0
        {
            return Err(invalid(
                "Translation limits must be positive, with one to four workers.",
            ));
        }
        Ok(())
    }
}

pub(crate) fn validate_cues(
    cues: &[InputCue],
    mode: TranslationMode,
) -> Result<(), TranslationError> {
    let mut keys = BTreeSet::new();
    if cues.is_empty() {
        return Err(TranslationError::new(
            TranslationErrorKind::Configuration,
            "No cues to translate.",
        ));
    }
    for cue in cues {
        if cue.key.0.trim().is_empty()
            || !keys.insert(&cue.key)
            || cue.source.trim().is_empty()
            || (mode == TranslationMode::Rewrite
                && cue.draft.as_ref().is_none_or(|s| s.trim().is_empty()))
        {
            return Err(TranslationError::new(
                TranslationErrorKind::Configuration,
                "Cues require unique nonempty keys, source words, and a draft when rewriting.",
            ));
        }
    }
    Ok(())
}
