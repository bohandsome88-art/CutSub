// SPDX-License-Identifier: AGPL-3.0-or-later
//! Conservative text budgets. A cue is indivisible and an oversize is explicit.

use crate::{TranslationError, model::*, prompt::build_messages};

/// One ordered subset of the immutable input.
#[derive(Clone, Debug)]
pub struct PlannedBatch {
    /// Complete source/draft pairs in source order.
    pub cues: Vec<InputCue>,
    /// Estimated prompt, context and cue tokens.
    pub input_tokens: usize,
    /// Estimated tokens needed for the reply.
    pub output_tokens: usize,
    /// Finite completion limit passed to the provider.
    pub output_limit: usize,
    /// This single cue cannot fit the configured budgets.
    pub oversized: bool,
}
/// A complete partition; no input cue is lost or duplicated.
#[derive(Clone, Debug)]
pub struct BatchPlan {
    /// Whether the whole request fits the source single-pass heuristic.
    pub single_pass: bool,
    /// Nonempty, ordered batches.
    pub batches: Vec<PlannedBatch>,
}

/// ASCII uses four characters per estimated token; non-ASCII uses one.
/// This is a budget heuristic, not a promise about a model's tokenizer.
pub fn estimate_tokens(text: &str) -> usize {
    let ascii = text.chars().filter(char::is_ascii).count();
    ascii.div_ceil(4) + text.chars().filter(|c| !c.is_ascii()).count()
}
fn cue_tokens(cue: &InputCue) -> usize {
    estimate_tokens(&cue.source)
        .saturating_add(cue.draft.as_deref().map_or(0, estimate_tokens))
        .saturating_add(cue.speaker.as_deref().map_or(0, estimate_tokens))
        .saturating_add(8)
}
fn output_tokens(cue: &InputCue) -> usize {
    estimate_tokens(&cue.source)
        .max(cue.draft.as_deref().map_or(0, estimate_tokens))
        .max(1)
        .saturating_mul(2)
        .saturating_add(4)
}
fn cue_chars(cue: &InputCue) -> usize {
    cue.source
        .chars()
        .count()
        .saturating_add(cue.draft.as_deref().map_or(0, |s| s.chars().count()))
        .saturating_add(cue.speaker.as_deref().map_or(0, |s| s.chars().count()))
}
fn cap(provider: ProviderId) -> usize {
    match provider {
        ProviderId::Ollama => 30,
        ProviderId::BrowserChatGpt | ProviderId::BrowserGemini => 120,
        _ => 400,
    }
}
fn build(request: &TranslationRequest, ordered: bool) -> Result<BatchPlan, TranslationError> {
    request.validate()?;
    let rendered = build_messages(
        &request.cues[..1],
        request.mode,
        &request.source_language,
        &request.target_language,
        &request.prompt,
        request.context.approved_rules.as_deref().unwrap_or(""),
    )?;
    // Reserve speaker instructions/number width even if the first cue has no speaker.
    let overhead = estimate_tokens(&rendered.system).saturating_add(64);
    let limits = &request.limits;
    let hard_cap = cap(request.profile.provider);
    let configured = if limits.max_segments == 0 {
        hard_cap
    } else {
        limits.max_segments.min(hard_cap)
    };
    let measure = |cues: &[InputCue], single: bool| {
        let input = cues
            .iter()
            .fold(overhead, |n, c| n.saturating_add(cue_tokens(c)));
        let output = cues
            .iter()
            .fold(0usize, |n, c| n.saturating_add(output_tokens(c)));
        let chars = cues
            .iter()
            .fold(0usize, |n, c| n.saturating_add(cue_chars(c)));
        let maximum = if single {
            6000
        } else {
            limits.batch_response_tokens
        };
        let output_limit = maximum
            .min(limits.max_output_tokens)
            .min(limits.context_tokens.saturating_sub(input));
        let fits = input <= limits.context_tokens.min(48_000)
            && output <= output_limit
            && chars <= limits.max_chars;
        (input, output, output_limit, fits)
    };
    let (input, output, limit, fits) = measure(&request.cues, true);
    if !ordered && request.cues.len() <= configured && fits {
        return Ok(BatchPlan {
            single_pass: true,
            batches: vec![PlannedBatch {
                cues: request.cues.clone(),
                input_tokens: input,
                output_tokens: output,
                output_limit: limit,
                oversized: false,
            }],
        });
    }
    let default = if request.profile.provider == ProviderId::Ollama {
        25
    } else {
        50
    };
    let ordered_cap = if limits.max_segments == 0 {
        default.min(hard_cap)
    } else {
        configured
    };
    let mut batches = Vec::new();
    let mut start = 0;
    while start < request.cues.len() {
        let mut end = start + 1;
        let mut measured = measure(&request.cues[start..end], false);
        if measured.3 {
            while end < request.cues.len() && end - start < ordered_cap {
                let next = measure(&request.cues[start..=end], false);
                if !next.3 {
                    break;
                }
                measured = next;
                end += 1;
            }
        }
        batches.push(PlannedBatch {
            cues: request.cues[start..end].to_vec(),
            input_tokens: measured.0,
            output_tokens: measured.1,
            output_limit: measured.2,
            oversized: !measured.3,
        });
        start = end;
    }
    Ok(BatchPlan {
        single_pass: false,
        batches,
    })
}
/// Prefer the full-context single pass when every configured budget allows it.
pub fn plan(request: &TranslationRequest) -> Result<BatchPlan, TranslationError> {
    build(request, false)
}
/// Force bounded ordered batches for recovery from a full-context attempt.
pub fn plan_ordered(request: &TranslationRequest) -> Result<BatchPlan, TranslationError> {
    build(request, true)
}
