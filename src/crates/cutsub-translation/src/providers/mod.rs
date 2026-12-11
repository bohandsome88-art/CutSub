// SPDX-License-Identifier: AGPL-3.0-or-later
//! Provider protocol adapters, based on the attributed CapCap translation flows.

pub(crate) mod bing;
pub(crate) mod compatible;
pub(crate) mod google;
pub(crate) mod remote;

use crate::{TranslationError, model::InputCue};
pub(crate) const DELIMITER: &str = "\n===@@@===\n";

pub(crate) fn language(code: &str, bing: bool) -> String {
    match code.trim().to_ascii_lowercase().as_str() {
        "auto" if bing => "auto-detect".into(),
        "zh" | "zh-cn" | "zh-hans" => if bing { "zh-Hans" } else { "zh-CN" }.into(),
        "zh-tw" | "zh-hant" => if bing { "zh-Hant" } else { "zh-TW" }.into(),
        _ => code.trim().to_owned(),
    }
}
pub(crate) fn chunks(cues: &[InputCue], count: usize, chars: usize) -> Vec<&[InputCue]> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut used = 0;
    for (i, cue) in cues.iter().enumerate() {
        let len = cue.source.chars().count() + DELIMITER.chars().count();
        if i > start && (i - start >= count || used + len > chars) {
            out.push(&cues[start..i]);
            start = i;
            used = 0;
        }
        used += len;
    }
    if start < cues.len() {
        out.push(&cues[start..]);
    }
    out
}
pub(crate) fn translate_chunk(
    cues: &[InputCue],
    mut translate: impl FnMut(&str) -> Result<String, TranslationError>,
) -> Result<Vec<String>, TranslationError> {
    if cues.len() == 1 {
        return translate(&cues[0].source).map(|text| vec![text]);
    }
    // A source containing the separator cannot be reliably joined.
    if !cues.iter().any(|cue| cue.source.contains(DELIMITER.trim())) {
        let joined = cues
            .iter()
            .map(|cue| cue.source.as_str())
            .collect::<Vec<_>>()
            .join(DELIMITER);
        let reply = translate(&joined)?;
        let parts = reply
            .split(DELIMITER.trim())
            .map(|s| s.trim().to_owned())
            .collect::<Vec<_>>();
        if parts.len() == cues.len() && parts.iter().all(|p| !p.is_empty()) {
            return Ok(parts);
        }
    }
    cues.iter().map(|cue| translate(&cue.source)).collect()
}
