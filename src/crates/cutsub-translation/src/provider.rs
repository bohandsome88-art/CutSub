// SPDX-License-Identifier: AGPL-3.0-or-later
//! Explicit provider selection; no global provider and no implicit cloud fallback.

use crate::{TranslationError, TranslationErrorKind as Kind, model::*, parser::*, transport::*};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    sync::{Mutex, atomic::AtomicBool},
    time::{Duration, Instant},
};

/// An immutable job snapshot and the exact subset of cues in this batch.
pub struct ProviderBatch<'a> {
    /// The configuration approved for the whole job.
    pub request: &'a TranslationRequest,
    /// Batch cues, retaining stable keys outside provider-local numbering.
    pub cues: &'a [InputCue],
}
/// Operations actually implemented by a provider, independent of model naming.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    /// Translation is implemented.
    pub translate: bool,
    /// Draft rewriting is implemented.
    pub rewrite: bool,
    /// Whether the remote server itself can cancel an in-flight request.
    pub server_cancellation: bool,
}
/// A provider returns only a fully validated batch.
pub trait Provider: Send + Sync {
    /// Release retained browser sessions after a terminal job, but not context review.
    fn finish_job(&self, _job_id: &str) {}
    /// Run this batch once; orchestration owns cross-provider retries.
    fn run_batch(
        &self,
        batch: &ProviderBatch<'_>,
        cancel: &AtomicBool,
    ) -> Result<ParsedReply, TranslationError>;
    /// Run one child of a split recovery. Browser children use a fresh chat once.
    fn run_split_batch(
        &self,
        batch: &ProviderBatch<'_>,
        cancel: &AtomicBool,
    ) -> Result<ParsedReply, TranslationError> {
        self.run_batch(batch, cancel)
    }
    /// Analyze source context. Providers without an analysis surface refuse it.
    fn analyze(
        &self,
        _request: &crate::context::ContextRequest,
        _cancel: &AtomicBool,
    ) -> Result<String, TranslationError> {
        Err(TranslationError::new(
            Kind::Unavailable,
            "This provider does not support context analysis.",
        ))
    }
}

pub(crate) fn check_profile_policy(request: &TranslationRequest) -> Result<(), TranslationError> {
    if let Some(url) = &request.profile.base_url {
        endpoint(url)?;
    }
    if !request.online_allowed {
        if request.profile.provider != ProviderId::Ollama {
            return Err(configuration(
                "Local-only translation cannot contact this provider.",
            ));
        }
        let url = endpoint(
            request
                .profile
                .base_url
                .as_deref()
                .unwrap_or("http://127.0.0.1:11434"),
        )?;
        if !is_loopback(&url) {
            return Err(configuration(
                "Local-only Ollama requires a loopback endpoint.",
            ));
        }
    }
    Ok(())
}
/// Legacy CapCap endpoints, adapted without leaking document clocks into the core.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteFormat {
    /// Segment JSON with synthetic ordinal positions.
    Segments,
    /// SRT envelope with synthetic ordinal positions.
    Srt,
}
/// Registry bound to the host's transport and session credential source.
pub struct ProviderRegistry<'a> {
    pub(crate) transport: &'a dyn HttpTransport,
    pub(crate) secrets: &'a dyn SecretStore,
    pub(crate) bing: Mutex<Option<crate::providers::bing::Session>>,
    pub(crate) browser: Option<&'a dyn crate::browser::BrowserTransport>,
}
impl<'a> ProviderRegistry<'a> {
    /// Create a registry without opening any connection.
    pub fn new(transport: &'a dyn HttpTransport, secrets: &'a dyn SecretStore) -> Self {
        Self {
            transport,
            secrets,
            bing: Mutex::new(None),
            browser: None,
        }
    }
    /// Attach the native CutSub browser bridge to this immutable registry.
    pub fn with_browser(mut self, browser: &'a dyn crate::browser::BrowserTransport) -> Self {
        self.browser = Some(browser);
        self
    }
    /// The operations implemented by the supplied transports.
    pub fn capabilities(&self, provider: ProviderId) -> Capabilities {
        Capabilities {
            translate: !matches!(
                provider,
                ProviderId::BrowserGemini | ProviderId::BrowserChatGpt
            ) || self.browser.is_some(),
            rewrite: matches!(
                provider,
                ProviderId::OpenAi
                    | ProviderId::GoogleAiStudio
                    | ProviderId::Ollama
                    | ProviderId::Remote
                    | ProviderId::BrowserGemini
                    | ProviderId::BrowserChatGpt
            ),
            server_cancellation: false,
        }
    }
    /// Use a specific CapCap wire format, still under the same validation and policy.
    pub fn run_remote(
        &self,
        batch: &ProviderBatch<'_>,
        format: RemoteFormat,
        cancel: &AtomicBool,
    ) -> Result<ParsedReply, TranslationError> {
        self.execute(batch, cancel, Some(format), false)
    }
    fn execute(
        &self,
        batch: &ProviderBatch<'_>,
        cancel: &AtomicBool,
        format: Option<RemoteFormat>,
        split_recovery: bool,
    ) -> Result<ParsedReply, TranslationError> {
        let provider = batch.request.profile.provider;
        let result = (|| {
            check_cancel(cancel)?;
            batch.request.validate()?;
            crate::model::validate_cues(batch.cues, batch.request.mode)?;
            if batch
                .cues
                .iter()
                .any(|cue| !batch.request.cues.contains(cue))
            {
                return Err(configuration("The batch does not match its job snapshot."));
            }
            if !batch.request.online_allowed && provider != ProviderId::Ollama {
                return Err(configuration(
                    "Enable online translation before contacting this provider.",
                ));
            }
            let capabilities = self.capabilities(provider);
            if !capabilities.translate
                || (batch.request.mode == TranslationMode::Rewrite && !capabilities.rewrite)
            {
                return Err(TranslationError::new(
                    Kind::Unavailable,
                    "This provider does not support the requested operation.",
                ));
            }
            if format.is_some() && provider != ProviderId::Remote {
                return Err(configuration(
                    "Choose a Remote profile for this wire format.",
                ));
            }
            let context = Context {
                registry: self,
                batch,
                cancel,
                split_recovery,
                deadline: Instant::now()
                    .checked_add(Duration::from_secs(batch.request.limits.timeout_seconds))
                    .ok_or_else(|| configuration("The timeout is too large."))?,
            };
            let output = match provider {
                ProviderId::GoogleWeb => crate::providers::google::run(&context),
                ProviderId::BingWeb => crate::providers::bing::run(&context),
                ProviderId::OpenAi | ProviderId::GoogleAiStudio | ProviderId::Ollama => {
                    crate::providers::compatible::run(&context)
                }
                ProviderId::Remote => crate::providers::remote::run(
                    &context,
                    format.unwrap_or(RemoteFormat::Segments),
                ),
                ProviderId::BrowserGemini | ProviderId::BrowserChatGpt => {
                    crate::browser::run(&context)
                }
            }?;
            check_cancel(cancel)?;
            Ok(output)
        })();
        result.map_err(|mut error: TranslationError| {
            error.provider = Some(provider);
            error
        })
    }
}
impl Provider for ProviderRegistry<'_> {
    fn finish_job(&self, job_id: &str) {
        if let Some(browser) = self.browser {
            browser.finish_job(job_id);
        }
    }
    fn run_batch(
        &self,
        batch: &ProviderBatch<'_>,
        cancel: &AtomicBool,
    ) -> Result<ParsedReply, TranslationError> {
        self.execute(batch, cancel, None, false)
    }
    fn run_split_batch(
        &self,
        batch: &ProviderBatch<'_>,
        cancel: &AtomicBool,
    ) -> Result<ParsedReply, TranslationError> {
        self.execute(batch, cancel, None, true)
    }
    fn analyze(
        &self,
        input: &crate::context::ContextRequest,
        cancel: &AtomicBool,
    ) -> Result<String, TranslationError> {
        let request = &input.translation;
        let provider = request.profile.provider;
        let result = (|| {
            check_cancel(cancel)?;
            request.validate()?;
            check_profile_policy(request)?;
            if matches!(
                provider,
                ProviderId::BrowserGemini | ProviderId::BrowserChatGpt
            ) {
                return crate::browser::analyze(self, input, cancel);
            }
            if !matches!(
                provider,
                ProviderId::OpenAi | ProviderId::GoogleAiStudio | ProviderId::Ollama
            ) {
                return Err(TranslationError::new(
                    Kind::Unavailable,
                    "This provider does not support context analysis.",
                ));
            }
            let batch = ProviderBatch {
                request,
                cues: &request.cues,
            };
            let context = Context {
                registry: self,
                batch: &batch,
                cancel,
                split_recovery: false,
                deadline: Instant::now()
                    .checked_add(Duration::from_secs(request.limits.timeout_seconds))
                    .ok_or_else(|| configuration("The timeout is too large."))?,
            };
            let rules = crate::providers::compatible::analyze(&context, input)?;
            check_cancel(cancel)?;
            Ok(rules)
        })();
        result.map_err(|mut error: TranslationError| {
            error.provider = Some(provider);
            error
        })
    }
}
pub(crate) struct Context<'a, 'b> {
    pub registry: &'a ProviderRegistry<'a>,
    pub batch: &'a ProviderBatch<'b>,
    pub cancel: &'a AtomicBool,
    pub deadline: Instant,
    pub split_recovery: bool,
}
impl Context<'_, '_> {
    pub fn send(
        &self,
        method: &'static str,
        url: String,
        headers: BTreeMap<String, String>,
        body: Vec<u8>,
    ) -> Result<HttpResponse, TranslationError> {
        check_cancel(self.cancel)?;
        let policy = if self.batch.request.online_allowed {
            NetworkPolicy::Online
        } else {
            NetworkPolicy::LocalOnly
        };
        validate_destination(&url, policy)?;
        let timeout = self
            .deadline
            .checked_duration_since(Instant::now())
            .filter(|t| !t.is_zero())
            .ok_or_else(|| {
                TranslationError::new(Kind::Timeout, "Translation request timed out.")
            })?;
        let reply = self.registry.transport.send(
            HttpRequest {
                method,
                url,
                headers,
                body,
                timeout,
                max_response_bytes: 4 * 1024 * 1024,
                policy,
            },
            self.cancel,
        );
        check_cancel(self.cancel)?;
        if Instant::now() >= self.deadline {
            return Err(TranslationError::new(
                Kind::Timeout,
                "Translation request timed out.",
            ));
        }
        let reply = reply
            .map_err(|e| TranslationError::new(e.kind, "The translation HTTP request failed."))?;
        if reply.body.len() > 4 * 1024 * 1024 {
            return Err(TranslationError::new(
                Kind::InvalidOutput,
                "The provider response exceeds the size limit.",
            ));
        }
        Ok(reply)
    }
    pub fn json(
        &self,
        method: &'static str,
        url: String,
        headers: BTreeMap<String, String>,
        body: Option<Value>,
    ) -> Result<Value, TranslationError> {
        let mut headers = headers;
        let bytes = if let Some(body) = body {
            headers.insert("Content-Type".into(), "application/json".into());
            body.to_string().into_bytes()
        } else {
            Vec::new()
        };
        let reply = self.send(method, url, headers, bytes)?;
        status(reply.status)?;
        serde_json::from_slice(&reply.body)
            .map_err(|_| invalid("The provider returned invalid JSON."))
    }
    pub fn credential(&self) -> Result<Secret, TranslationError> {
        let reference = self
            .batch
            .request
            .profile
            .secret_ref
            .as_deref()
            .ok_or_else(|| configuration("Select a session credential for this profile."))?;
        self.registry
            .secrets
            .get(reference)
            .map_err(|_| configuration("The session credential could not be read."))?
            .filter(|secret| !secret.expose().is_empty())
            .ok_or_else(|| configuration("The session credential is not available."))
    }
    pub fn base(&self, default: &str) -> Result<url::Url, TranslationError> {
        endpoint(
            self.batch
                .request
                .profile
                .base_url
                .as_deref()
                .unwrap_or(default),
        )
    }
}
pub(crate) fn status(code: u16) -> Result<(), TranslationError> {
    if (200..300).contains(&code) {
        return Ok(());
    }
    let kind = match code {
        401 | 403 => Kind::Authentication,
        429 => Kind::Quota,
        408 | 504 => Kind::Timeout,
        500..=599 => Kind::Network,
        _ => Kind::Unavailable,
    };
    Err(TranslationError::new(
        kind,
        format!("The translation service answered HTTP {code}."),
    ))
}
pub(crate) fn invalid(message: &str) -> TranslationError {
    TranslationError::new(Kind::InvalidOutput, message)
}
pub(crate) fn parsed_texts(
    cues: &[InputCue],
    texts: Vec<String>,
) -> Result<ParsedReply, TranslationError> {
    if cues.len() != texts.len() || texts.iter().any(|text| text.trim().is_empty()) {
        return Err(invalid("The response does not cover every requested cue."));
    }
    Ok(ParsedReply {
        cues: cues
            .iter()
            .zip(texts)
            .map(|(cue, text)| ParsedCue {
                key: cue.key.clone(),
                text: text.trim().to_owned(),
            })
            .collect(),
        warnings: Vec::new(),
    })
}
