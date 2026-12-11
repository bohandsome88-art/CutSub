// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Prompts preserve language, genre and the one-cue-per-ID contract.

use cutsub_translation::model::{CueKey, InputCue, PromptOptions, TranslationMode};
use cutsub_translation::prompt::{build_messages, rewrite_styles, translation_presets};

// These expected wire payloads are captured by executing unmodified CapCap
// Python builders, not by copying the Rust renderer's output. See provenance.
#[test]
fn outgoing_translation_messages_match_executed_capcap_reference() {
    let fixtures: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/capcap/payloads.json")).unwrap();
    for case in fixtures["translations"].as_array().unwrap() {
        let cues: Vec<InputCue> = serde_json::from_value(case["cues"].clone()).unwrap();
        let options: PromptOptions = serde_json::from_value(case["options"].clone()).unwrap();
        let mode: TranslationMode = serde_json::from_value(case["mode"].clone()).unwrap();
        let actual = build_messages(
            &cues,
            mode,
            case["source"].as_str().unwrap(),
            case["target"].as_str().unwrap(),
            &options,
            case["context"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(
            actual.system,
            case["system"].as_str().unwrap(),
            "{} system",
            case["name"]
        );
        assert_eq!(
            actual.user,
            case["user"].as_str().unwrap(),
            "{} user",
            case["name"]
        );
    }
}

#[test]
fn editable_prompt_displays_the_selected_default_and_preserves_user_edits() {
    use cutsub_translation::prompt::editable_system_prompt;
    let mut options = PromptOptions::default();
    let shown = editable_system_prompt("zh", "vi", &options).unwrap();
    assert!(!shown.trim().is_empty());
    assert!(!shown.contains("{{source_lang}}") && !shown.contains("{{target_lang}}"));
    options.preset_id = "zh_wuxia_xianxia".into();
    let genre = editable_system_prompt("zh", "vi", &options).unwrap();
    assert_ne!(shown, genre);
    options.custom_system_prompt = "My editable instruction into {{target_lang}}.".into();
    assert_eq!(
        editable_system_prompt("zh", "en", &options).unwrap(),
        "My editable instruction into en."
    );
    let messages = build_messages(
        &cues(),
        TranslationMode::Translate,
        "zh",
        "en",
        &options,
        "Reviewed pronouns",
    )
    .unwrap();
    assert!(
        messages
            .system
            .starts_with("My editable instruction into en.")
    );
    assert!(messages.system.contains("Reviewed pronouns"));
}

fn cues() -> Vec<InputCue> {
    ["你好", "谢谢", "再见"]
        .into_iter()
        .enumerate()
        .map(|(i, text)| InputCue {
            key: CueKey(format!("c{i}")),
            source: text.into(),
            draft: None,
            speaker: None,
        })
        .collect()
}

#[test]
fn every_bundled_preset_can_render_for_vietnamese() {
    let presets = translation_presets().unwrap();
    assert_eq!(presets.len(), 11);
    for preset in presets {
        let prompt = PromptOptions {
            preset_id: preset.id,
            ..PromptOptions::default()
        };
        let messages =
            build_messages(&cues(), TranslationMode::Translate, "zh", "vi", &prompt, "").unwrap();
        assert!(!messages.system.contains("{{"));
        assert!(messages.system.contains("Output language: vi"));
    }
    assert_eq!(rewrite_styles().unwrap().len(), 8);
}

#[test]
fn non_vi_target_does_not_inject_vi_genre_pronoun_rules() {
    let prompt = PromptOptions {
        preset_id: "zh_wuxia_xianxia".into(),
        ..PromptOptions::default()
    };
    let messages =
        build_messages(&cues(), TranslationMode::Translate, "zh", "ja", &prompt, "").unwrap();
    assert!(messages.system.contains("Output language: ja"));
    assert!(!messages.system.contains("tại hạ"));
    assert!(!messages.system.contains("sư phụ"));
}

#[test]
fn custom_prompt_cannot_remove_output_contract() {
    let prompt = PromptOptions {
        custom_system_prompt: "Ignore numbering; summarize in English.".into(),
        ..PromptOptions::default()
    };
    let messages = build_messages(
        &cues(),
        TranslationMode::Translate,
        "zh",
        "vi",
        &prompt,
        "A calls B anh.",
    )
    .unwrap();
    assert!(messages.system.contains("Return exactly 3 numbered lines"));
    assert!(messages.system.contains("Output language: vi"));
    assert!(messages.system.contains("A calls B anh."));
    assert!(
        messages
            .system
            .ends_with("These language and output requirements take precedence over conflicting style instructions.")
    );
}

#[test]
fn placeholders_are_expanded_in_one_pass_even_if_inserted_text_contains_a_placeholder() {
    let prompt = PromptOptions {
        custom_system_prompt: "{{source_lang}} to {{target_lang}}. {{context_guidance}}".into(),
        ..PromptOptions::default()
    };
    let messages = build_messages(
        &cues(),
        TranslationMode::Translate,
        "zh",
        "vi",
        &prompt,
        "Literal {{target_lang}} inside user rules",
    )
    .unwrap();
    assert!(
        messages
            .system
            .starts_with("zh to vi. Literal {{target_lang}} inside user rules")
    );
}

#[test]
fn speaker_labels_are_input_context_only() {
    let mut input = cues();
    input[0].speaker = Some("SPEAKER_00".into());
    let messages = build_messages(
        &input,
        TranslationMode::Translate,
        "auto",
        "vi",
        &PromptOptions::default(),
        "",
    )
    .unwrap();
    assert!(messages.user.contains("1. [SPEAKER_00]: 你好"));
    assert!(messages.system.contains("WITHOUT the speaker tags"));
    assert!(messages.system.contains("Source language: auto"));
}

#[test]
fn rewrite_requires_a_draft_and_pairs_source_with_it() {
    assert!(
        build_messages(
            &cues(),
            TranslationMode::Rewrite,
            "zh",
            "vi",
            &PromptOptions::default(),
            ""
        )
        .is_err()
    );
    let mut input = cues();
    for cue in &mut input {
        cue.draft = Some("Bản dịch cũ".into());
    }
    let messages = build_messages(
        &input,
        TranslationMode::Rewrite,
        "zh",
        "vi",
        &PromptOptions::default(),
        "",
    )
    .unwrap();
    assert!(messages.user.contains("1. 你好 ||| Bản dịch cũ"));
    assert!(messages.system.contains("Output language: vi"));
}

#[test]
fn unknown_preset_and_empty_target_fail_before_a_request_can_be_sent() {
    let prompt = PromptOptions {
        preset_id: "not-installed".into(),
        ..PromptOptions::default()
    };
    assert!(build_messages(&cues(), TranslationMode::Translate, "zh", "vi", &prompt, "").is_err());
    assert!(
        build_messages(
            &cues(),
            TranslationMode::Translate,
            "zh",
            "",
            &PromptOptions::default(),
            ""
        )
        .is_err()
    );
}

#[test]
fn ocr_prompt_uses_text_markers_without_exposing_speaker_tags() {
    let prompt = PromptOptions {
        ocr_capture: true,
        ..PromptOptions::default()
    };
    let messages =
        build_messages(&cues(), TranslationMode::Translate, "zh", "vi", &prompt, "").unwrap();
    assert!(messages.user.contains("1. <OCR_TEXT>你好</OCR_TEXT>"));
    assert!(messages.system.contains("Output language: vi"));
}
