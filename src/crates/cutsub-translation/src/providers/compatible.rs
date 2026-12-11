// SPDX-License-Identifier: AGPL-3.0-or-later
//! Compatible chat endpoints and explicit native Ollama model discovery.

use crate::{
    TranslationError,
    model::{ProviderId, TokenLimitField},
    parser::{ParsedReply, ReplyFormat, parse_reply},
    prompt::{PromptMessages, build_messages},
    provider::{Context, invalid},
    transport::{configuration, is_loopback},
};
use serde_json::json;
use std::collections::BTreeMap;

pub(crate) fn run(context: &Context<'_, '_>) -> Result<ParsedReply, TranslationError> {
    let request = context.batch.request;
    let messages = build_messages(
        context.batch.cues,
        request.mode,
        &request.source_language,
        &request.target_language,
        &request.prompt,
        request.context.approved_rules.as_deref().unwrap_or(""),
    )?;
    let text = complete(
        context,
        messages,
        request
            .limits
            .batch_response_tokens
            .min(request.limits.max_output_tokens),
    )?;
    let keys = context
        .batch
        .cues
        .iter()
        .map(|cue| cue.key.clone())
        .collect::<Vec<_>>();
    parse_reply(&text, &keys, ReplyFormat::Numbered)
}

pub(crate) fn analyze(
    context: &Context<'_, '_>,
    input: &crate::context::ContextRequest,
) -> Result<String, TranslationError> {
    let messages = crate::context::analysis_messages(input);
    let output_limit = crate::context::analysis_output_limit(input, &messages)?;
    let text = complete(context, messages, output_limit)?;
    let rules = crate::parser::clean_reply(&text)?;
    if rules.trim().is_empty() {
        return Err(invalid("Context analysis returned no rules."));
    }
    Ok(rules.trim().to_owned())
}

fn complete(
    context: &Context<'_, '_>,
    messages: PromptMessages,
    output_limit: usize,
) -> Result<String, TranslationError> {
    let request = context.batch.request;
    let ollama = request.profile.provider == ProviderId::Ollama;
    let model = request
        .profile
        .model
        .as_deref()
        .filter(|m| !m.trim().is_empty())
        .ok_or_else(|| configuration("Choose a model for this profile."))?;
    let default = match request.profile.provider {
        ProviderId::GoogleAiStudio => "https://generativelanguage.googleapis.com/v1beta/openai",
        ProviderId::Ollama => "http://127.0.0.1:11434",
        _ => "https://api.openai.com/v1",
    };
    let mut base = context.base(default)?;
    let mut headers = BTreeMap::new();
    if ollama {
        if !request.online_allowed && !is_loopback(&base) {
            return Err(configuration(
                "Local-only Ollama requires a loopback endpoint.",
            ));
        }
        // Accept the legacy compatible /v1 setting but use the native API
        // for model inventory and context options, whose support is known.
        let prefix = base
            .path()
            .trim_end_matches('/')
            .trim_end_matches("/v1")
            .to_owned();
        base.set_path(&prefix);
        let tags = context.json("GET", join(&base, "api/tags"), BTreeMap::new(), None)?;
        let installed = tags
            .get("models")
            .and_then(|v| v.as_array())
            .and_then(|models| {
                models.iter().find(|entry| {
                    entry
                        .get("name")
                        .or_else(|| entry.get("model"))
                        .and_then(|v| v.as_str())
                        == Some(model)
                })
            });
        let installed = installed.ok_or_else(|| {
            configuration("The selected Ollama model is not installed on this endpoint.")
        })?;
        if !request.online_allowed
            && ["remote_host", "remote_model"].iter().any(|field| {
                installed
                    .get(field)
                    .and_then(|v| v.as_str())
                    .is_some_and(|value| !value.is_empty())
            })
        {
            return Err(configuration(
                "Local-only translation cannot use a cloud-backed Ollama model.",
            ));
        }
    } else {
        headers.insert(
            "Authorization".into(),
            format!("Bearer {}", context.credential()?.expose()),
        );
    }
    let chat = json!([{"role":"system","content":messages.system},{"role":"user","content":messages.user}]);
    let (url, body) = if ollama {
        (
            join(&base, "api/chat"),
            json!({"model":model,"messages":chat,"stream":false,"options":{"num_ctx":request.limits.context_tokens,"num_predict":output_limit}}),
        )
    } else {
        let mut body = json!({"model":model,"messages":chat,"stream":false});
        let field = match request.profile.completion.max_tokens_field {
            TokenLimitField::MaxTokens => "max_tokens",
            TokenLimitField::MaxCompletionTokens => "max_completion_tokens",
        };
        body[field] = json!(output_limit);
        if let Some(effort) = request.profile.completion.reasoning_effort {
            body["reasoning_effort"] = json!(effort);
        }
        (join(&base, "chat/completions"), body)
    };
    let value = context.json("POST", url, headers, Some(body))?;
    let text = if ollama {
        if value.get("done").and_then(|v| v.as_bool()) != Some(true)
            || value.get("done_reason").and_then(|v| v.as_str()) == Some("length")
        {
            return Err(invalid("Ollama did not complete the response."));
        }
        value
            .get("message")
            .and_then(|v| v.get("content"))
            .and_then(|v| v.as_str())
    } else {
        let choice = value
            .get("choices")
            .and_then(|v| v.get(0))
            .ok_or_else(|| invalid("The model returned no completion."))?;
        if choice.get("finish_reason").and_then(|v| v.as_str()) != Some("stop") {
            return Err(invalid("The model response is incomplete or refused."));
        }
        choice
            .get("message")
            .and_then(|v| v.get("content"))
            .and_then(|v| v.as_str())
    }
    .ok_or_else(|| invalid("The model returned no text."))?;
    Ok(text.to_owned())
}
pub(crate) fn join(base: &url::Url, suffix: &str) -> String {
    format!("{}/{suffix}", base.as_str().trim_end_matches('/'))
}
