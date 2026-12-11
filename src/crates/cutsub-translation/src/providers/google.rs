// SPDX-License-Identifier: AGPL-3.0-or-later
//! Google JSON/mobile fallback and bounded delimiter batches (CapCap flow).

use super::{chunks, language, translate_chunk};
use crate::{
    TranslationError, TranslationErrorKind as Kind,
    parser::ParsedReply,
    provider::{Context, invalid, parsed_texts, status},
};
use std::collections::BTreeMap;

pub(crate) fn run(context: &Context<'_, '_>) -> Result<ParsedReply, TranslationError> {
    let mut texts = Vec::new();
    for cues in chunks(context.batch.cues, 15, 1800) {
        texts.extend(translate_chunk(cues, |text| translate(context, text))?);
    }
    parsed_texts(context.batch.cues, texts)
}
fn translate(context: &Context<'_, '_>, text: &str) -> Result<String, TranslationError> {
    let request = context.batch.request;
    let source = language(&request.source_language, false);
    let target = language(&request.target_language, false);
    for client in ["dict-chrome-ex", "at", "it", "gtx"] {
        let mut url = url::Url::parse("https://translate.googleapis.com/translate_a/single")
            .expect("constant URL");
        url.query_pairs_mut().extend_pairs([
            ("client", client),
            ("sl", &source),
            ("tl", &target),
            ("dt", "t"),
            ("q", text),
        ]);
        let reply = context.send("GET", url.to_string(), headers(), Vec::new())?;
        // A blocked/rate-limited client is a reason to try another Google
        // surface, not permission to switch to a different provider.
        if reply.status == 401 {
            status(reply.status)?;
        }
        if reply.status >= 500 {
            status(reply.status)?;
        }
        if reply.status == 200
            && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&reply.body)
            && let Some(rows) = value.get(0).and_then(|v| v.as_array())
        {
            let parts = rows
                .iter()
                .map(|row| row.get(0).and_then(|v| v.as_str()))
                .collect::<Option<Vec<_>>>();
            if let Some(parts) = parts {
                let out = parts.concat();
                if !out.trim().is_empty() {
                    return Ok(out);
                }
            }
        }
    }
    if text.chars().count() > 2048 {
        return Err(invalid(
            "The Google mobile response limit requires a smaller batch.",
        ));
    }
    let mut url = url::Url::parse("https://translate.google.com/m").expect("constant URL");
    url.query_pairs_mut().extend_pairs([
        ("sl", source.as_str()),
        ("tl", target.as_str()),
        ("q", text),
    ]);
    let reply = context.send("GET", url.to_string(), headers(), Vec::new())?;
    status(reply.status)?;
    let html = String::from_utf8(reply.body)
        .map_err(|_| invalid("Google returned invalid HTML encoding."))?;
    // The mobile surface's documented fallback container. Decode entities
    // after stripping tags, so an escaped '<' remains translated text.
    let divs = regex::Regex::new(r#"(?is)<(/?)div\b(?:[^>"']|"[^"]*"|'[^']*')*>"#)
        .expect("constant regex");
    let class =
        regex::Regex::new(r#"(?is)\bclass\s*=\s*(?:"([^"]*)"|'([^']*)')"#).expect("constant regex");
    let opening = divs
        .captures_iter(&html)
        .find(|tag| {
            tag[1].is_empty()
                && class.captures(&tag[0]).is_some_and(|attrs| {
                    attrs.get(1).or_else(|| attrs.get(2)).is_some_and(|value| {
                        value
                            .as_str()
                            .split_whitespace()
                            .any(|name| name == "result-container")
                    })
                })
        })
        .and_then(|tag| tag.get(0))
        .ok_or_else(|| invalid("Google returned no mobile translation."))?;
    let body = &html[opening.end()..];
    let mut depth = 1;
    let mut captured = None;
    for tag in divs.captures_iter(body) {
        if !tag[1].is_empty() {
            depth -= 1;
            if depth == 0 {
                captured = Some(&body[..tag.get(0).expect("matched div").start()]);
                break;
            }
        } else if !tag[0].ends_with("/>") {
            depth += 1;
        }
    }
    let captured = captured.ok_or_else(|| invalid("Google returned incomplete mobile HTML."))?;
    let tags = regex::Regex::new(r"(?s)<[^>]*>").expect("constant regex");
    let text = tags.replace_all(captured, "");
    let out = html_escape::decode_html_entities(&text).trim().to_owned();
    if out.is_empty() {
        return Err(TranslationError::new(
            Kind::InvalidOutput,
            "Google returned an empty translation.",
        ));
    }
    Ok(out)
}
fn headers() -> BTreeMap<String, String> {
    BTreeMap::from([
        (
            "User-Agent".into(),
            "Mozilla/5.0 CutSub subtitle translation".into(),
        ),
        ("Accept".into(), "application/json,text/html".into()),
    ])
}
