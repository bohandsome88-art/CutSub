// SPDX-License-Identifier: AGPL-3.0-or-later
//! Text-only browser operations; the native host owns pairing and networking.
use crate::{
    TranslationError, TranslationErrorKind as Kind,
    model::*,
    parser::{ParsedReply, ReplyFormat, parse_browser_partial, parse_reply},
    prompt::build_messages,
    provider::{Context, invalid},
    transport::check_cancel,
};
use std::{
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

/// One private, bounded browser operation. Debug never contains subtitle text.
#[derive(Clone)]
pub struct BrowserTask {
    /// Immutable native job identity.
    pub job_id: String,
    /// One owned conversation, separate from every concurrent batch.
    pub conversation: String,
    /// Gemini Web or ChatGPT Web.
    pub provider: ProviderId,
    /// Complete instructions and numbered source data.
    pub prompt: String,
    /// Zero for analysis; otherwise exact numbered output count.
    pub expected_cues: usize,
    /// Remaining time, including browser interaction.
    pub timeout: Duration,
    /// Verify an empty chat before this submission.
    pub fresh_chat: bool,
    /// Parallel workers own isolated tabs; sequential jobs may reuse a user tab.
    pub isolated: bool,
}
impl std::fmt::Debug for BrowserTask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserTask")
            .field("provider", &self.provider)
            .field("payload", &"[redacted]")
            .finish()
    }
}
/// A completed reply with explicit private-chat verification.
pub struct BrowserReply {
    /// The actual completed assistant turn.
    pub text: String,
    /// A partial/streaming reply is never accepted.
    pub completed: bool,
    /// The content script verified temporary mode before sending.
    pub temporary_chat: bool,
}
impl std::fmt::Debug for BrowserReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserReply")
            .field("completed", &self.completed)
            .field("temporary_chat", &self.temporary_chat)
            .field("text", &"[redacted]")
            .finish()
    }
}
/// Native, authenticated bridge. No browser credentials enter this interface.
pub trait BrowserTransport: Send + Sync {
    /// Submit once and wait with cancellation and a finite timeout.
    fn request(
        &self,
        task: BrowserTask,
        cancel: &AtomicBool,
    ) -> Result<BrowserReply, TranslationError>;
    /// Release only the tabs/windows belonging to this conversation.
    fn close_session(&self, _conversation: &str) {}
    /// End the logical job, releasing its retained context and worker sessions.
    fn finish_job(&self, _job_id: &str) {}
}
fn unavailable() -> TranslationError {
    TranslationError::new(
        Kind::Unavailable,
        "Connect the CutSub browser extension before translating.",
    )
}
fn reply(
    transport: &dyn BrowserTransport,
    task: BrowserTask,
    cancel: &AtomicBool,
) -> Result<String, TranslationError> {
    check_cancel(cancel)?;
    let out = transport.request(task, cancel)?;
    check_cancel(cancel)?;
    if !out.completed || !out.temporary_chat {
        return Err(TranslationError::new(
            Kind::Unavailable,
            "The browser did not verify a completed reply in temporary chat.",
        ));
    }
    if out.text.len() > 4 * 1024 * 1024 {
        return Err(invalid("The browser reply exceeds the size limit."));
    }
    Ok(out.text)
}
fn conversation(r: &TranslationRequest, parallel: bool) -> String {
    if parallel {
        format!(
            "{}:worker:{:?}:{:?}",
            r.job_id,
            r.profile.provider,
            std::thread::current().id()
        )
    } else {
        format!("{}:single:{:?}", r.job_id, r.profile.provider)
    }
}
pub(crate) fn run(context: &Context<'_, '_>) -> Result<ParsedReply, TranslationError> {
    let bridge = context.registry.browser.ok_or_else(unavailable)?;
    let r = context.batch.request;
    let messages = build_messages(
        context.batch.cues,
        r.mode,
        &r.source_language,
        &r.target_language,
        &r.prompt,
        r.context.approved_rules.as_deref().unwrap_or(""),
    )?;
    let parallel = r.limits.workers > 1;
    let conversation = conversation(r, parallel);
    let keys = context
        .batch
        .cues
        .iter()
        .map(|c| c.key.clone())
        .collect::<Vec<_>>();
    (|| {
        let attempts = if context.split_recovery { 1 } else { 2 };
        for attempt in 0..attempts {
            let timeout = context
                .deadline
                .checked_duration_since(Instant::now())
                .ok_or_else(|| {
                    TranslationError::new(Kind::Timeout, "Browser translation timed out.")
                })?;
            let text = reply(
                bridge,
                BrowserTask {
                    job_id: r.job_id.clone(),
                    conversation: conversation.clone(),
                    provider: r.profile.provider,
                    prompt: format!("{}\n\n{}", messages.system.trim(), messages.user.trim()),
                    expected_cues: keys.len(),
                    timeout,
                    fresh_chat: parallel || context.split_recovery || attempt > 0,
                    isolated: parallel,
                },
                context.cancel,
            )?;
            match parse_reply(&text, &keys, ReplyFormat::Browser) {
                Ok(out) => return Ok(out),
                Err(e) => {
                    if let Ok(partial) = parse_browser_partial(&text, &keys) {
                        return Ok(partial);
                    }
                    if attempt + 1 == attempts {
                        return Err(e);
                    }
                }
            }
        }
        unreachable!("finite attempts returned")
    })()
}
pub(crate) fn analyze(
    registry: &crate::provider::ProviderRegistry<'_>,
    input: &crate::context::ContextRequest,
    cancel: &AtomicBool,
) -> Result<String, TranslationError> {
    let bridge = registry.browser.ok_or_else(unavailable)?;
    let messages = crate::context::analysis_messages(input);
    crate::context::analysis_output_limit(input, &messages)?;
    let r = &input.translation;
    let conversation = conversation(r, false);
    reply(
        bridge,
        BrowserTask {
            job_id: r.job_id.clone(),
            conversation: conversation.clone(),
            provider: r.profile.provider,
            prompt: format!("{}\n\n{}", messages.system.trim(), messages.user.trim()),
            expected_cues: 0,
            timeout: Duration::from_secs(r.limits.timeout_seconds),
            fresh_chat: false,
            isolated: false,
        },
        cancel,
    )
    .and_then(|text| {
        let clean = crate::parser::clean_reply(&text)?;
        if clean.trim().is_empty() {
            Err(invalid("Browser context analysis returned no rules."))
        } else {
            Ok(clean.trim().into())
        }
    })
}
