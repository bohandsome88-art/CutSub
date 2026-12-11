// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Versioned CapCap prompt assets with an application-owned output contract.

use crate::model::{InputCue, PromptOptions, TranslationMode, validate_cues};
use crate::{TranslationError, TranslationErrorKind};
use serde::Deserialize;

/// A bundled translation genre.
#[derive(Clone, Debug, Deserialize)]
pub struct TranslationPreset {
    /// Stable identity, stored with the track.
    pub id: String,
    /// Display name.
    pub name: String,
    /// What the genre changes.
    pub description: String,
    /// Languages this genre was written for.
    pub languages: Vec<String>,
    /// Asset file named by the original catalogue.
    pub file: String,
}

/// One bundled rewrite style.
#[derive(Clone, Debug, Deserialize)]
pub struct RewriteStyle {
    /// The style picker's display text.
    pub label: String,
    /// Guidance applied to a rewrite.
    pub instruction: String,
}

/// The two messages sent to a model, without transport configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptMessages {
    /// Instructions, followed by the non-editable output contract.
    pub system: String,
    /// Numbered source cues and optional paired drafts.
    pub user: String,
}

/// Current semantics of the rendered prompts, used by cache fingerprints.
pub const PROMPT_VERSION: u32 = 2;

/// All bundled genres. Asset corruption is an error, not an empty picker.
pub fn translation_presets() -> Result<Vec<TranslationPreset>, TranslationError> {
    serde_json::from_str(include_str!("../prompts/translation_prompt_presets.json"))
        .map_err(|_| configuration("The bundled translation catalogue could not be read."))
}

/// The bundled rewrite choices, retaining their CapCap catalogue identities.
pub fn rewrite_styles() -> Result<Vec<RewriteStyle>, TranslationError> {
    serde_json::from_str(include_str!("../prompts/rewrite_style_presets.json"))
        .map_err(|_| configuration("The bundled rewrite catalogue could not be read."))
}

fn configuration(message: &str) -> TranslationError {
    TranslationError::new(TranslationErrorKind::Configuration, message)
}

fn preset(id: &str) -> Option<&'static str> {
    Some(match id {
        "general_default" => include_str!("../prompts/presets/general_default.md"),
        "zh_urban" => include_str!("../prompts/presets/zh_urban.md"),
        "zh_wuxia_xianxia" => include_str!("../prompts/presets/zh_wuxia_xianxia.md"),
        "zh_short_drama" => include_str!("../prompts/presets/zh_short_drama.md"),
        "ja_anime_school" => include_str!("../prompts/presets/ja_anime_school.md"),
        "ja_isekai_fantasy" => include_str!("../prompts/presets/ja_isekai_fantasy.md"),
        "ko_drama_modern" => include_str!("../prompts/presets/ko_drama_modern.md"),
        "ko_hunter_manhwa" => include_str!("../prompts/presets/ko_hunter_manhwa.md"),
        "en_vlog_social" => include_str!("../prompts/presets/en_vlog_social.md"),
        "en_movie_casual" => include_str!("../prompts/presets/en_movie_casual.md"),
        "en_documentary_business" => include_str!("../prompts/presets/en_documentary_business.md"),
        _ => return None,
    })
}

pub(crate) fn expand(template: &str, values: &[(&str, &str)]) -> String {
    use std::sync::OnceLock;
    static PLACEHOLDERS: OnceLock<regex::Regex> = OnceLock::new();
    PLACEHOLDERS
        .get_or_init(|| regex::Regex::new(r"\{\{([a-zA-Z][a-zA-Z0-9_]*)\}\}").unwrap())
        .replace_all(template, |captures: &regex::Captures<'_>| {
            values
                .iter()
                .find(|(name, _)| *name == &captures[1])
                .map_or_else(|| captures[0].to_owned(), |(_, value)| (*value).to_owned())
        })
        .into_owned()
}

fn is_vietnamese(target: &str) -> bool {
    target
        .split('-')
        .next()
        .is_some_and(|s| s.eq_ignore_ascii_case("vi"))
}

fn ocr_mode(options: &PromptOptions) -> bool {
    options.ocr_capture
        || options
            .style_instruction
            .to_lowercase()
            .contains("[mode=ocr_capture]")
}

fn render_system(
    mode: TranslationMode,
    source: &str,
    target: &str,
    options: &PromptOptions,
    context: &str,
) -> Result<String, TranslationError> {
    let genre = preset(&options.preset_id)
        .ok_or_else(|| configuration("The translation preset is not installed."))?;
    let direct = mode == TranslationMode::Translate;
    let custom = direct && !options.custom_system_prompt.trim().is_empty();
    let using_preset = direct && !ocr_mode(options) && !custom;
    let template = if custom {
        options.custom_system_prompt.trim()
    } else if !direct {
        if options
            .style_instruction
            .to_lowercase()
            .contains("[mode=dubbing_rewrite]")
        {
            include_str!("../prompts/dubbing_rewrite.system.md")
        } else {
            include_str!("../prompts/subtitle_refinement.system.md")
        }
    } else if ocr_mode(options) {
        include_str!("../prompts/ocr_translation.system.md")
    } else if is_vietnamese(target) {
        genre
    } else {
        include_str!("../prompts/subtitle_translation.system.md")
    };
    let style = if options.style_instruction.trim().is_empty() {
        String::new()
    } else {
        format!(" Style: {}", options.style_instruction.trim())
    };
    let guidance = context.trim();
    let values = [
        ("source_lang", source),
        ("target_lang", target),
        ("style_clause", &style),
        ("context_guidance", guidance),
    ];
    let mut system = if custom {
        // CapCap's custom-prompt branch uses ordered literal replacements.
        values
            .iter()
            .fold(template.to_owned(), |text, (key, value)| {
                text.replace(&format!("{{{{{key}}}}}"), value)
            })
    } else {
        expand(template.trim(), &values).trim().to_owned()
    };
    if using_preset
        && is_vietnamese(target)
        && !guidance.is_empty()
        && !template.contains("{{context_guidance}}")
    {
        let closing = "Never merge, omit, reorder, or split cue numbers.";
        if system.contains(closing) {
            system = system.replace(closing, &format!("{guidance}\n\n{closing}"));
        } else {
            system.push_str(&format!("\n\n{guidance}"));
        }
    }
    if !direct && is_vietnamese(target) && options.preset_id != "general_default" {
        let mut in_rules = false;
        let rules = genre
            .trim()
            .lines()
            .filter(|line| {
                if line.starts_with("### ") {
                    in_rules = true;
                }
                if line.trim().starts_with("Never merge, omit") {
                    in_rules = false;
                }
                in_rules
            })
            .collect::<Vec<_>>()
            .join("\n");
        if !rules.trim().is_empty() {
            system.push_str(&format!("\n\n### Inherited Genre & Pronoun Rules ({}):\nWhile refining and adjusting the style, you MUST strictly preserve these character names, honorifics, and address forms (xưng hô):\n{}\n", options.preset_id, rules.trim()));
        }
    }
    if !guidance.is_empty() {
        if system.contains("{{context_guidance}}") {
            system = system.replace("{{context_guidance}}", guidance);
        } else if !system.contains(guidance) {
            system.push_str(&format!("\n\n{guidance}"));
        }
    }
    Ok(system)
}

/// The selected, editable instructions shown in the UI, before the output contract.
pub fn editable_system_prompt(
    source: &str,
    target: &str,
    options: &PromptOptions,
) -> Result<String, TranslationError> {
    render_system(TranslationMode::Translate, source, target, options, "")
}

/// Render source/draft words and append a required one-cue-per-ID contract.
pub fn build_messages(
    cues: &[InputCue],
    mode: TranslationMode,
    source: &str,
    target: &str,
    options: &PromptOptions,
    context: &str,
) -> Result<PromptMessages, TranslationError> {
    validate_cues(cues, mode)?;
    if source.trim().is_empty() || target.trim().is_empty() || target.eq_ignore_ascii_case("auto") {
        return Err(configuration(
            "Choose a source and an explicit target language.",
        ));
    }
    let mut system = render_system(mode, source, target, options, context)?;
    let has_speakers = cues
        .iter()
        .any(|cue| cue.speaker.as_ref().is_some_and(|s| !s.trim().is_empty()));
    if has_speakers && !system.contains("Speaker Tags Instruction") {
        system.push_str(
            "\n\n### Speaker Tags Instruction:\nInput cues contain speaker tags like [SPEAKER_00] or [SPEAKER_01]. Use them strictly to track who is speaking and maintain consistent address forms (xưng hô). In your output, you MUST return ONLY 'N. translated text' WITHOUT the speaker tags.",
        );
    }
    system.push_str(&format!("\n\n### Required subtitle output contract\nSource language: {source} (auto means detect from input). Output language: {target}.\nReturn exactly {} numbered lines, numbered 1 through {}, one translated cue per input cue, in the same order. Format: N. translated text\nDo not merge, omit, reorder, or split cue numbers. Return only translated lines; no explanations, greetings, analysis, markdown fences, or speaker tags. These language and output requirements take precedence over conflicting style instructions.", cues.len(), cues.len()));
    let user = cues
        .iter()
        .enumerate()
        .map(|(i, cue)| {
            let number = i + 1;
            match mode {
                TranslationMode::Rewrite => format!(
                    "{number}. {} ||| {}",
                    cue.source,
                    cue.draft.as_deref().unwrap_or_default()
                ),
                TranslationMode::Translate if ocr_mode(options) => format!(
                    "{number}. <OCR_TEXT>{}</OCR_TEXT>",
                    ocr_single_line(&cue.source)
                ),
                TranslationMode::Translate => {
                    match cue.speaker.as_deref().filter(|s| !s.trim().is_empty()) {
                        Some(speaker) => format!("{number}. [{}]: {}", speaker.trim(), cue.source),
                        None => format!("{number}. {}", cue.source),
                    }
                }
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    Ok(PromptMessages { system, user })
}

fn ocr_single_line(source: &str) -> String {
    // Python splitlines() removes one terminal line boundary, but preserves
    // spaces/tabs within each line and recognizes more boundaries than lines().
    let normalized = source.replace("\r\n", "\n");
    let mut lines = normalized
        .split([
            '\n', '\r', '\u{b}', '\u{c}', '\u{1c}', '\u{1d}', '\u{1e}', '\u{85}', '\u{2028}',
            '\u{2029}',
        ])
        .collect::<Vec<_>>();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    lines.join(" ")
}
