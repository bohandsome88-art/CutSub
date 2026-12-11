// SPDX-License-Identifier: AGPL-3.0-or-later
//! Legacy CapCap Remote envelopes, carrying synthetic times only.

use super::compatible::join;
use crate::{
    TranslationError, TranslationErrorKind as Kind,
    model::TranslationMode,
    parser::ParsedReply,
    provider::{Context, RemoteFormat, invalid, parsed_texts},
    transport::configuration,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(crate) fn run(
    context: &Context<'_, '_>,
    format: RemoteFormat,
) -> Result<ParsedReply, TranslationError> {
    let request = context.batch.request;
    let rewrite = request.mode == TranslationMode::Rewrite;
    if rewrite && !request.target_language.eq_ignore_ascii_case("vi") {
        return Err(TranslationError::new(
            Kind::Unavailable,
            "This CapCap Remote server only rewrites Vietnamese subtitles.",
        ));
    }
    if !request.profile.allow_legacy_remote_routing {
        return Err(configuration(
            "Legacy Remote chooses upstream providers and fallback on the server. Explicitly allow server routing for this profile first.",
        ));
    }
    let segments_translate = !rewrite && format == RemoteFormat::Segments;
    let rules = request.context.approved_rules.as_deref();
    if request.prompt.ocr_capture
        || (!segments_translate
            && (!request.prompt.custom_system_prompt.is_empty()
                || request.prompt.preset_id != "general_default"
                || rules.is_some_and(|text| !text.trim().is_empty())))
    {
        return Err(TranslationError::new(
            Kind::Unavailable,
            "This legacy Remote operation cannot honor the selected prompt or context options.",
        ));
    }
    if !rewrite
        && format == RemoteFormat::Srt
        && (rules.is_some()
            || !request.context.auto_analyze
            || request.context.review_before_translation)
    {
        return Err(TranslationError::new(
            Kind::Unavailable,
            "Legacy Remote SRT controls context analysis on the server. Use segments to supply or skip approved rules.",
        ));
    }
    if segments_translate
        && rules.is_none()
        && request.context.auto_analyze
        && request.context.review_before_translation
    {
        return Err(configuration(
            "Approve or explicitly skip context before using legacy Remote.",
        ));
    }
    let base = context.base("")?;
    let headers = BTreeMap::from([(
        "X-CapCap-Token".into(),
        context.credential()?.expose().to_owned(),
    )]);
    let rows=context.batch.cues.iter().enumerate().map(|(i,cue)|json!({"id":i+1,"start":i,"end":i+1,"text":cue.source,"speaker":cue.speaker})).collect::<Vec<_>>();
    let drafts = context
        .batch
        .cues
        .iter()
        .enumerate()
        .map(|(i, cue)| json!({"id":i+1,"start":i,"end":i+1,"text":cue.draft}))
        .collect::<Vec<_>>();
    let mut body = json!({"src_lang":request.source_language,"target_lang":request.target_language,"style_instruction":request.prompt.style_instruction,"optimize_subtitles":false,"enable_polish":true});
    if segments_translate {
        let context_guidance = match rules {
            Some(text) if text.trim().is_empty() => "__SKIP__",
            Some(text) => text,
            None if !request.context.auto_analyze => "__SKIP__",
            None => "",
        };
        body["translation_preset_id"] = json!(request.prompt.preset_id);
        body["custom_system_prompt"] = json!(request.prompt.custom_system_prompt);
        body["context_guidance"] = json!(context_guidance);
    }
    let operation = if rewrite { "rewrite" } else { "translate" };
    let suffix = if format == RemoteFormat::Srt {
        "srt"
    } else {
        "segments"
    };
    if rewrite {
        body["source_segments"] = json!(rows);
        body["translated_segments"] = json!(drafts);
    } else if format == RemoteFormat::Srt {
        let srt = context
            .batch
            .cues
            .iter()
            .enumerate()
            .map(|(i, cue)| {
                format!(
                    "{}\n{} --> {}\n{}\n",
                    i + 1,
                    stamp(i),
                    stamp(i + 1),
                    cue.source
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        body["srt_text"] = json!(srt);
    } else {
        body["segments"] = json!(rows);
    }
    let reply = context.json(
        "POST",
        join(&base, &format!("v1/{operation}-{suffix}")),
        headers,
        Some(body),
    )?;
    if reply.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(invalid("The Remote server did not complete the operation."));
    }
    let texts = match format {
        RemoteFormat::Segments => {
            let rows = reply
                .get("segments")
                .and_then(Value::as_array)
                .ok_or_else(|| invalid("Remote returned no segments."))?;
            if rows.len() != context.batch.cues.len() {
                return Err(invalid("Remote changed the cue count."));
            }
            rows.iter()
                .enumerate()
                .map(|(i, row)| {
                    if row.get("start").and_then(Value::as_f64) != Some(i as f64)
                        || row.get("end").and_then(Value::as_f64) != Some((i + 1) as f64)
                        || row
                            .get("id")
                            .is_some_and(|id| id.as_u64() != Some((i + 1) as u64))
                    {
                        return Err(invalid("Remote changed the cue identity or ordering."));
                    }
                    row.get("text")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .ok_or_else(|| invalid("Remote returned a cue without text."))
                })
                .collect::<Result<Vec<_>, _>>()?
        }
        RemoteFormat::Srt => {
            let srt = reply
                .get("srt_text")
                .and_then(Value::as_str)
                .ok_or_else(|| invalid("Remote returned no SRT."))?;
            let normalized = srt.trim_start_matches('\u{feff}').replace("\r\n", "\n");
            normalized
                .trim()
                .split("\n\n")
                .enumerate()
                .map(|(i, block)| {
                    let mut lines = block.lines();
                    if lines.next().and_then(|line| line.parse::<usize>().ok()) != Some(i + 1)
                        || lines.next()
                            != Some(format!("{} --> {}", stamp(i), stamp(i + 1)).as_str())
                    {
                        return Err(invalid("Remote changed the SRT cue identity or ordering."));
                    }
                    Ok(lines.collect::<Vec<_>>().join("\n"))
                })
                .collect::<Result<Vec<_>, _>>()?
        }
    };
    let mut output = parsed_texts(context.batch.cues, texts)?;
    output.warnings.push("Legacy Remote delegates upstream provider selection and fallback to the server; in-flight server work cannot be cancelled by this client.".into());
    if !rewrite && rules.is_none() && request.context.auto_analyze {
        output.warnings.push(
            "Legacy Remote may analyze context on the server without a client review step.".into(),
        );
    }
    if let Some(rows) = reply.get("segments").and_then(Value::as_array) {
        for (index, row) in rows.iter().enumerate() {
            let label = row
                .get("provider")
                .and_then(provider_label)
                .unwrap_or("not reported");
            output
                .warnings
                .push(format!("Remote cue {} provider: {label}.", index + 1));
        }
    }
    if let Some(updates) = reply.get("translation_status").and_then(Value::as_array) {
        let mut route = Vec::new();
        for update in updates {
            if let Some(label) = update.get(0).and_then(provider_label)
                && route.last() != Some(&label)
            {
                route.push(label);
            }
        }
        if !route.is_empty() {
            output
                .warnings
                .push(format!("Remote reported route: {}.", route.join(" -> ")));
        }
    }
    Ok(output)
}
fn provider_label(value: &Value) -> Option<&'static str> {
    match value.as_str()? {
        "google" | "google-web" => Some("Google Translate"),
        "bing" | "bing-web" => Some("Bing Translate"),
        "openai" => Some("OpenAI-compatible"),
        "gemini" => Some("Google AI Studio"),
        "ollama" => Some("Ollama"),
        "ai" => Some("server AI"),
        _ => None,
    }
}
fn stamp(seconds: usize) -> String {
    format!(
        "{:02}:{:02}:{:02},000",
        seconds / 3600,
        (seconds / 60) % 60,
        seconds % 60
    )
}
