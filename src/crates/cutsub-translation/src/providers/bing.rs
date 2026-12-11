// SPDX-License-Identifier: AGPL-3.0-or-later
//! Bing session tokens, expiry recovery and delimiter batches (CapCap flow).

use super::{chunks, language, translate_chunk};
use crate::{
    TranslationError,
    parser::ParsedReply,
    provider::{Context, invalid, parsed_texts, status},
};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

#[derive(Clone)]
pub(crate) struct Session {
    ig: String,
    iid: String,
    key: String,
    token: String,
    expires: Instant,
}

pub(crate) fn run(context: &Context<'_, '_>) -> Result<ParsedReply, TranslationError> {
    let mut texts = Vec::new();
    for cues in chunks(context.batch.cues, 12, 1000) {
        texts.extend(translate_chunk(cues, |text| translate(context, text))?);
    }
    parsed_texts(context.batch.cues, texts)
}
fn session(context: &Context<'_, '_>) -> Result<Session, TranslationError> {
    if let Some(known) = context
        .registry
        .bing
        .lock()
        .ok()
        .and_then(|cached| cached.clone())
        && known.expires > Instant::now()
    {
        return Ok(known);
    }
    let reply = context.send(
        "GET",
        "https://www.bing.com/translator".into(),
        headers(),
        Vec::new(),
    )?;
    status(reply.status)?;
    let html = String::from_utf8(reply.body)
        .map_err(|_| invalid("Bing returned invalid page encoding."))?;
    let capture = |pattern: &str, index: usize| {
        regex::Regex::new(pattern)
            .expect("constant regex")
            .captures(&html)
            .and_then(|c| c.get(index).map(|v| v.as_str().to_owned()))
    };
    let ig = capture(r#"(?:"ig"\s*:\s*"|IG:\s*")([A-Za-z0-9]+)"#, 1)
        .ok_or_else(|| invalid("Bing session identity is missing."))?;
    let iid = capture(r#"data-iid\s*=\s*"([^"]+)"#, 1).unwrap_or_else(|| "translator.5028".into());
    let pattern = r#"params_AbusePreventionHelper\s*=\s*\[\s*(\d+)\s*,\s*"([^"]+)"#;
    let key = capture(pattern, 1).ok_or_else(|| invalid("Bing session key is missing."))?;
    let token = capture(pattern, 2).ok_or_else(|| invalid("Bing session token is missing."))?;
    let known = Session {
        ig,
        iid,
        key,
        token,
        expires: Instant::now() + Duration::from_secs(300),
    };
    if let Ok(mut cache) = context.registry.bing.lock() {
        *cache = Some(known.clone());
    }
    Ok(known)
}
fn translate(context: &Context<'_, '_>, text: &str) -> Result<String, TranslationError> {
    for attempt in 0..2 {
        let session = session(context)?;
        let mut url = url::Url::parse("https://www.bing.com/ttranslatev3").expect("constant URL");
        url.query_pairs_mut().extend_pairs([
            ("isVertical", "1"),
            ("IG", &session.ig),
            ("IID", &session.iid),
        ]);
        let source = language(&context.batch.request.source_language, true);
        let target = language(&context.batch.request.target_language, true);
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs([
                ("fromLang", source.as_str()),
                ("to", target.as_str()),
                ("text", text),
                ("token", &session.token),
                ("key", &session.key),
            ])
            .finish();
        let mut headers = headers();
        headers.insert(
            "Content-Type".into(),
            "application/x-www-form-urlencoded".into(),
        );
        let reply = context.send("POST", url.to_string(), headers, body.into_bytes())?;
        if matches!(reply.status, 401 | 403) && attempt == 0 {
            if let Ok(mut cache) = context.registry.bing.lock() {
                *cache = None;
            }
            continue;
        }
        status(reply.status)?;
        let value: serde_json::Value = serde_json::from_slice(&reply.body)
            .map_err(|_| invalid("Bing returned invalid JSON."))?;
        let text = value
            .get(0)
            .and_then(|v| v.get("translations"))
            .and_then(|v| v.get(0))
            .and_then(|v| v.get("text"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty());
        return text
            .map(str::to_owned)
            .ok_or_else(|| invalid("Bing returned no translated text."));
    }
    Err(invalid("Bing could not renew the translation session."))
}
fn headers() -> BTreeMap<String, String> {
    BTreeMap::from([
        (
            "User-Agent".into(),
            "Mozilla/5.0 CutSub subtitle translation".into(),
        ),
        ("Origin".into(), "https://www.bing.com".into()),
        ("Referer".into(), "https://www.bing.com/translator".into()),
    ])
}
