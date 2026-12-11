// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Job snapshots validate identity and keep credentials outside persistence.

use cutsub_translation::model::{
    CueKey, InputCue, ProviderId, ProviderProfile, TranslationMode, TranslationRequest,
};

fn request() -> TranslationRequest {
    TranslationRequest::new(
        "job-1",
        vec![InputCue {
            key: CueKey::from("c1"),
            source: "Hello".into(),
            draft: None,
            speaker: Some("A".into()),
        }],
        "auto",
        "vi",
        ProviderProfile::new("google", ProviderId::GoogleWeb),
    )
}

#[test]
fn valid_request_round_trips_with_stable_keys_and_auto_language() {
    let input = request();
    input.validate().unwrap();
    let encoded = serde_json::to_string(&input).unwrap();
    let decoded: TranslationRequest = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, input);
    assert_eq!(decoded.source_language, "auto");
    assert_eq!(decoded.cues[0].key.0, "c1");
}

#[test]
fn duplicate_empty_keys_empty_sources_and_auto_target_are_refused() {
    let mut input = request();
    input.cues.push(input.cues[0].clone());
    assert!(input.validate().is_err());
    let mut input = request();
    input.cues[0].key.0.clear();
    assert!(input.validate().is_err());
    let mut input = request();
    input.cues[0].source = " \n ".into();
    assert!(input.validate().is_err());
    let mut input = request();
    input.target_language = "auto".into();
    assert!(input.validate().is_err());
    let mut input = request();
    input.cues.clear();
    assert!(input.validate().is_err());
}

#[test]
fn rewrite_requires_all_drafts_and_workers_are_bounded() {
    let mut input = request();
    input.mode = TranslationMode::Rewrite;
    assert!(input.validate().is_err());
    input.cues[0].draft = Some("Xin chào".into());
    input.validate().unwrap();
    for workers in [0, 5] {
        input.limits.workers = workers;
        assert!(input.validate().is_err());
    }
}

#[test]
fn serialized_profile_only_carries_a_secret_reference_and_rejects_raw_keys() {
    let mut profile = ProviderProfile::new("cloud", ProviderId::OpenAi);
    profile.secret_ref = Some("os-store:cloud".into());
    let value = serde_json::to_value(&profile).unwrap();
    assert_eq!(value["secret_ref"], "os-store:cloud");
    assert!(value.get("api_key").is_none());
    let mut unsafe_value = value;
    unsafe_value["api_key"] = "do-not-save".into();
    assert!(serde_json::from_value::<ProviderProfile>(unsafe_value).is_err());
}
