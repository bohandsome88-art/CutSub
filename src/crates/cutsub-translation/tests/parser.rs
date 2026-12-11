// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Provider replies must cover stable cue keys without shifting words.

use cutsub_translation::TranslationErrorKind;
use cutsub_translation::model::CueKey;
use cutsub_translation::parser::{ReplyFormat, parse_reply};

fn keys() -> Vec<CueKey> {
    ["cue-10", "cue-2", "cue-7"].map(CueKey::from).to_vec()
}

#[test]
fn parser_keeps_key_order_when_numbered_reply_arrives_out_of_order() {
    let result = parse_reply("3. Ba\n1. Một\n2. Hai", &keys(), ReplyFormat::Numbered).unwrap();
    assert_eq!(
        result
            .cues
            .iter()
            .map(|c| (c.key.0.as_str(), c.text.as_str()))
            .collect::<Vec<_>>(),
        [("cue-10", "Một"), ("cue-2", "Hai"), ("cue-7", "Ba")]
    );
}

#[test]
fn parser_rejects_missing_id_instead_of_shifting_a_later_cue() {
    let error = parse_reply("1. Một\n3. Ba", &keys(), ReplyFormat::Numbered).unwrap_err();
    assert_eq!(error.kind, TranslationErrorKind::InvalidOutput);
}

#[test]
fn unexpected_id_and_whitespace_only_cues_are_rejected() {
    for raw in ["1. One\n2. Two\n4. Four", "1. One\n2.   \n3. Three", ""] {
        assert!(
            parse_reply(raw, &keys(), ReplyFormat::Numbered).is_err(),
            "{raw:?}"
        );
    }
}

#[test]
fn duplicate_id_keeps_last_occurrence_and_reports_a_warning() {
    let result = parse_reply(
        "1. Old\n2. Two\n1. New\n3. Three",
        &keys(),
        ReplyFormat::Numbered,
    )
    .unwrap();
    assert_eq!(result.cues[0].text, "New");
    assert_eq!(result.warnings.len(), 1);
}

#[test]
fn fenced_output_cjk_emoji_and_wrapped_lines_keep_their_text() {
    let result = parse_reply(
        include_str!("fixtures/numbered-unicode.txt"),
        &keys(),
        ReplyFormat::Numbered,
    )
    .unwrap();
    assert_eq!(
        result
            .cues
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>(),
        ["你好 👋", "Xin chào thế giới", "日本語です。"]
    );
}

#[test]
fn hidden_reasoning_is_not_inserted_into_a_caption() {
    let raw = "<think>1. This is reasoning\n2. Wrong\n3. Wrong</think>\n1. One\n2. Two\n3. Three";
    let result = parse_reply(raw, &keys(), ReplyFormat::Numbered).unwrap();
    assert_eq!(result.cues[0].text, "One");
    assert_eq!(result.cues[2].text, "Three");
}

#[test]
fn unterminated_reasoning_and_unterminated_fences_are_rejected() {
    for raw in [
        "<think>1. One\n2. Two\n3. Three",
        "```text\n1. One\n2. Two\n3. Three",
    ] {
        assert!(parse_reply(raw, &keys(), ReplyFormat::Numbered).is_err());
    }
}

#[test]
fn plain_lines_are_only_accepted_for_an_explicit_browser_reply() {
    let raw = "Một\nHai\nBa";
    assert!(parse_reply(raw, &keys(), ReplyFormat::Numbered).is_err());
    let result = parse_reply(raw, &keys(), ReplyFormat::Browser).unwrap();
    assert_eq!(result.cues[2].text, "Ba");
    assert!(!result.warnings.is_empty());
}

#[test]
fn browser_plain_reply_still_requires_exact_count() {
    assert!(parse_reply("One\nTwo", &keys(), ReplyFormat::Browser).is_err());
}

#[test]
fn duplicate_or_empty_input_keys_are_rejected() {
    for invalid in [
        vec![CueKey::from("x"), CueKey::from("x")],
        vec![CueKey::from("")],
        vec![],
    ] {
        assert!(parse_reply("1. One\n2. Two", &invalid, ReplyFormat::Numbered).is_err());
    }
}

#[test]
fn narration_outside_a_fenced_response_is_not_a_caption() {
    let raw = "Here is the translation:\n```text\n1. One\n2. Two\n3. Three\n```\nHope that helps!";
    let result = parse_reply(raw, &keys(), ReplyFormat::Numbered).unwrap();
    assert_eq!(result.cues[2].text, "Three");
}
