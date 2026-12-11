// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Numbered provider replies mapped back to stable cue keys, never row guesses.

use crate::model::CueKey;
use crate::{TranslationError, TranslationErrorKind};
use std::collections::{BTreeMap, BTreeSet};

/// The reply contract of the selected provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplyFormat {
    /// Exactly the numbered input IDs.
    Numbered,
    /// Numbered, or an exact number of plain lines as in CapCap's browser provider.
    Browser,
}

/// Validated words for one stable key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedCue {
    /// The original request key.
    pub key: CueKey,
    /// Translated words, without list markers.
    pub text: String,
}

/// Provider rows; the service revalidates a complete batch or an explicit browser subset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedReply {
    /// One result per returned key; complete batches cover every requested key.
    pub cues: Vec<ParsedCue>,
    /// Recoveries such as duplicate IDs or browser positional output.
    pub warnings: Vec<String>,
}

fn bad(message: &str) -> TranslationError {
    TranslationError::new(TranslationErrorKind::InvalidOutput, message)
}

/// Revalidate a structured provider reply and put it in the requested key order.
/// This is also the publication boundary for custom provider implementations.
pub fn validate_parsed(
    reply: &ParsedReply,
    keys: &[CueKey],
) -> Result<ParsedReply, TranslationError> {
    let expected = keys.iter().collect::<BTreeSet<_>>();
    if keys.is_empty()
        || expected.len() != keys.len()
        || keys.iter().any(|key| key.0.trim().is_empty())
        || reply.cues.len() != keys.len()
    {
        return Err(bad("The batch does not cover the requested unique keys."));
    }
    let mut rows = BTreeMap::new();
    for cue in &reply.cues {
        if !expected.contains(&cue.key)
            || cue.text.trim().is_empty()
            || rows.insert(&cue.key, cue.text.trim()).is_some()
        {
            return Err(bad(
                "The batch contains missing, duplicate, unexpected or empty cues.",
            ));
        }
    }
    Ok(ParsedReply {
        cues: keys
            .iter()
            .map(|key| ParsedCue {
                key: key.clone(),
                text: rows[key].into(),
            })
            .collect(),
        warnings: reply.warnings.clone(),
    })
}

pub(crate) fn clean_reply(raw: &str) -> Result<String, TranslationError> {
    let mut text = raw.trim_start_matches('\u{feff}').to_owned();
    for tag in ["think", "thought"] {
        let start_tag = format!("<{tag}>");
        let end_tag = format!("</{tag}>");
        loop {
            let lower = text.to_ascii_lowercase();
            let Some(start) = lower.find(&start_tag) else {
                break;
            };
            let Some(end) = lower[start + start_tag.len()..].find(&end_tag) else {
                return Err(bad("The reply contains unfinished reasoning."));
            };
            text.replace_range(start..start + start_tag.len() + end + end_tag.len(), "");
        }
    }
    if let Some(start) = text.find("```") {
        let rest = &text[start + 3..];
        let Some(newline) = rest.find('\n') else {
            return Err(bad("The reply has an unfinished code fence."));
        };
        let rest = &rest[newline + 1..];
        let Some(end) = rest.find("```") else {
            return Err(bad("The reply has an unfinished code fence."));
        };
        text = rest[..end].to_owned();
    }
    Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
}

fn numbered(line: &str) -> Option<(usize, &str)> {
    let (prefix, rest) = line.trim().split_once('.')?;
    if prefix.is_empty() || !prefix.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((prefix.parse().ok()?, rest.trim()))
}

/// Parse and validate a whole batch. Missing/unexpected IDs do not shift cue text.
pub fn parse_reply(
    raw: &str,
    keys: &[CueKey],
    format: ReplyFormat,
) -> Result<ParsedReply, TranslationError> {
    let mut unique = BTreeSet::new();
    if keys.is_empty()
        || keys
            .iter()
            .any(|key| key.0.trim().is_empty() || !unique.insert(key))
    {
        return Err(TranslationError::new(
            TranslationErrorKind::Configuration,
            "Input cue keys must be nonempty and unique.",
        ));
    }
    let cleaned = clean_reply(raw)?;
    let mut items = Vec::<(usize, String)>::new();
    for line in cleaned.lines().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some((number, words)) = numbered(line) {
            items.push((number, words.to_owned()));
        } else if let Some((_, words)) = items.last_mut() {
            if !words.is_empty() {
                words.push(' ');
            }
            words.push_str(line);
        }
    }
    let mut warnings = Vec::new();
    if items.is_empty() && format == ReplyFormat::Browser {
        let lines: Vec<_> = cleaned
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if lines.len() == keys.len() {
            items = lines
                .into_iter()
                .enumerate()
                .map(|(i, s)| (i + 1, s.to_owned()))
                .collect();
            warnings.push(
                "The browser reply had no numbers; exact-count lines were mapped positionally."
                    .into(),
            );
        }
    }
    let mut by_number = BTreeMap::new();
    let mut duplicates = 0;
    for (number, text) in items {
        if text.trim().is_empty() {
            return Err(bad("A numbered cue has no words."));
        }
        if by_number.insert(number, text).is_some() {
            duplicates += 1;
        }
    }
    if by_number.len() != keys.len() || !by_number.keys().copied().eq(1..=keys.len()) {
        return Err(bad(
            "The reply must contain every input cue ID exactly, with no missing or unexpected IDs.",
        ));
    }
    if duplicates > 0 {
        warnings.push(format!(
            "Kept the final occurrence of {duplicates} duplicate cue IDs."
        ));
    }
    let cues = keys
        .iter()
        .zip(by_number.into_values())
        .map(|(key, text)| ParsedCue {
            key: key.clone(),
            text,
        })
        .collect();
    Ok(ParsedReply { cues, warnings })
}

/// Recover only unambiguous numbered rows from a completed browser reply.
/// Missing/empty rows remain pending; positional, foreign and duplicate IDs are unsafe.
pub(crate) fn parse_browser_partial(
    raw: &str,
    keys: &[CueKey],
) -> Result<ParsedReply, TranslationError> {
    let unique = keys.iter().collect::<BTreeSet<_>>();
    if keys.is_empty() || unique.len() != keys.len() {
        return Err(bad("Invalid input keys for browser recovery."));
    }
    let cleaned = clean_reply(raw)?;
    let mut rows = BTreeMap::<usize, String>::new();
    let mut last = None;
    for line in cleaned
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        if let Some((number, words)) = numbered(line) {
            if number == 0 || number > keys.len() || rows.contains_key(&number) {
                return Err(bad("Browser recovery requires unique known numbered IDs."));
            }
            rows.insert(number, words.into());
            last = Some(number);
        } else if let Some(number) = last {
            let words = rows.get_mut(&number).expect("numbered row exists");
            if !words.is_empty() {
                words.push(' ');
            }
            words.push_str(line);
        } else {
            return Err(bad(
                "An incomplete unnumbered reply cannot be mapped safely.",
            ));
        }
    }
    let cues = rows
        .into_iter()
        .filter(|(_, words)| !words.trim().is_empty())
        .map(|(number, text)| ParsedCue {
            key: keys[number - 1].clone(),
            text,
        })
        .collect::<Vec<_>>();
    if cues.is_empty() || cues.len() == keys.len() {
        return Err(bad("No incomplete numbered subset is available."));
    }
    let missing = keys.len() - cues.len();
    Ok(ParsedReply {
        cues,
        warnings: vec![format!(
            "Retained verified numbered browser rows; {missing} missing rows still require translation."
        )],
    })
}
