//! Persistable UI settings are separate from transcript language and credentials.
use cutsub_host::translation::settings::*;
use cutsub_translation::{model::*, prompt::build_messages};

#[test]
fn capcap_context_choices_are_independent_and_persisted() {
    let mut settings = TranslationSettings::default();
    assert!(settings.auto_analyze && settings.review_before_translation);
    for (analyze, review, expected_analyze, expected_review) in [
        (true, true, true, true),
        (true, false, true, false),
        (false, true, false, false),
        (false, false, false, false),
    ] {
        settings.auto_analyze = analyze;
        settings.review_before_translation = review;
        let restored: TranslationSettings =
            serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        let context = restored.context_options(true, "");
        assert_eq!(context.auto_analyze, expected_analyze);
        assert_eq!(context.review_before_translation, expected_review);
        assert_eq!(
            context.approved_rules,
            if analyze { None } else { Some(String::new()) }
        );
    }
    settings.auto_analyze = true;
    settings.review_before_translation = true;
    let unsupported = settings.context_options(false, "private rules");
    assert!(!unsupported.auto_analyze && !unsupported.review_before_translation);
    assert_eq!(unsupported.approved_rules, Some(String::new()));
    let old: TranslationSettings = serde_json::from_str("{}").unwrap();
    assert!(old.auto_analyze && old.review_before_translation);
}

#[test]
fn translation_restore_profiles_recovers_deleted_providers_and_empty_library() {
    let mut settings = TranslationSettings::default();
    let mut custom = ProviderProfile::new("My API", ProviderId::OpenAi);
    custom.model = Some("my-model".into());
    settings.profiles.upsert(custom).unwrap();
    settings.profiles.remove("OpenAI");
    settings.restore_profiles();
    assert_eq!(
        settings.profiles.get("OpenAI").unwrap().provider,
        ProviderId::OpenAi
    );
    assert_eq!(
        settings.profiles.get("My API").unwrap().model.as_deref(),
        Some("my-model")
    );
    let ids = settings
        .profiles
        .profiles()
        .iter()
        .map(|p| p.id.clone())
        .collect::<Vec<_>>();
    for id in ids {
        settings.profiles.remove(&id);
    }
    settings.restore_profiles();
    assert_eq!(settings.selected().unwrap().provider, ProviderId::GoogleWeb);
    assert_eq!(settings.profiles.profiles().len(), 6);
}

#[test]
fn bundled_web_profiles_use_translate_names_and_migrate_legacy_names() {
    let settings = TranslationSettings::default();
    assert_eq!(settings.selected_profile, "Google Translate");
    assert_eq!(
        settings.profiles.get("Google Translate").unwrap().provider,
        ProviderId::GoogleWeb
    );
    assert_eq!(
        settings.profiles.get("Bing Translate").unwrap().provider,
        ProviderId::BingWeb
    );
    assert!(settings.profiles.get("Google Web").is_none());
    assert!(settings.profiles.get("Bing Web").is_none());

    let mut legacy = settings.clone();
    legacy.profiles.remove("Google Translate");
    legacy.profiles.remove("Bing Translate");
    legacy
        .profiles
        .upsert(ProviderProfile::new("Google Web", ProviderId::GoogleWeb))
        .unwrap();
    legacy
        .profiles
        .upsert(ProviderProfile::new("Bing Web", ProviderId::BingWeb))
        .unwrap();
    legacy.selected_profile = "Google Web".into();
    legacy.normalize_standalone();
    assert!(legacy.profiles.get("Google Web").is_none());
    assert!(legacy.profiles.get("Bing Web").is_none());
    assert!(legacy.profiles.get("Google Translate").is_some());
    assert!(legacy.profiles.get("Bing Translate").is_some());
    assert_eq!(legacy.selected_profile, "Google Translate");
}

#[test]
fn legacy_profile_name_collisions_preserve_both_saved_configurations_and_selection() {
    for (old_id, new_id, provider) in [
        ("Google Web", "Google Translate", ProviderId::GoogleWeb),
        ("Bing Web", "Bing Translate", ProviderId::BingWeb),
    ] {
        let mut settings = TranslationSettings::default();
        let existing = ProviderProfile::new(new_id, ProviderId::OpenAi);
        settings.profiles.upsert(existing.clone()).unwrap();
        let mut legacy = ProviderProfile::new(old_id, provider);
        legacy.base_url = Some("https://example.invalid/custom".into());
        legacy.model = Some("saved-model".into());
        legacy.secret_ref = Some("opaque-saved-reference".into());
        settings.profiles.upsert(legacy.clone()).unwrap();
        settings
            .profiles
            .upsert(ProviderProfile::new(format!("{new_id} (2)"), provider))
            .unwrap();
        settings.selected_profile = old_id.into();
        let count = settings.profiles.profiles().len();
        settings.normalize_standalone();
        assert_eq!(
            settings.profiles.profiles().len(),
            count,
            "collision must preserve both configurations"
        );
        assert_eq!(settings.profiles.get(new_id), Some(&existing));
        assert_eq!(settings.selected_profile, format!("{new_id} (3)"));
        legacy.id = format!("{new_id} (3)");
        assert_eq!(settings.selected(), Some(&legacy));
        assert!(settings.profiles.get(old_id).is_none());
        let once = serde_json::to_value(&settings).unwrap();
        settings.normalize_standalone();
        assert_eq!(
            serde_json::to_value(&settings).unwrap(),
            once,
            "migration must be idempotent"
        );
    }
}

#[test]
fn translation_web_translation_hides_prompt_but_browser_ai_supports_it() {
    for id in [ProviderId::GoogleWeb, ProviderId::BingWeb] {
        let c = controls(id);
        assert!(!c.prompt && !c.analysis && !c.model && !c.credentials);
        assert!(c.available);
    }
    for id in [
        ProviderId::OpenAi,
        ProviderId::GoogleAiStudio,
        ProviderId::OpenAi,
    ] {
        assert!(controls(id).prompt && controls(id).analysis && controls(id).model);
    }
    assert!(controls(ProviderId::BrowserChatGpt).available);
    assert!(controls(ProviderId::BrowserGemini).available);
}
#[test]
fn translation_named_prompt_presets_create_select_delete_and_expand_placeholders() {
    let mut settings = TranslationSettings::default();
    let options = PromptOptions {
        custom_system_prompt: "Translate {{source_lang}} to {{target_lang}}. {{context_guidance}}"
            .into(),
        ..PromptOptions::default()
    };
    let id = settings.save_named("My translation", options).unwrap();
    let selected = settings.named(&id).unwrap();
    assert_eq!(selected.name, "My translation");
    let messages = build_messages(
        &[InputCue {
            key: CueKey::from("a"),
            source: "Hello".into(),
            draft: None,
            speaker: None,
        }],
        TranslationMode::Translate,
        "en",
        "ja",
        &selected.options,
        "RULES",
    )
    .unwrap();
    assert!(messages.system.contains("Translate en to ja. RULES"));
    settings.remove_named(&id);
    assert!(settings.named(&id).is_none());
}
#[test]
fn translation_named_preset_update_keeps_identity_and_rejects_empty_name() {
    let mut s = TranslationSettings::default();
    let id = s.save_named("Work", PromptOptions::default()).unwrap();
    let updated = PromptOptions {
        custom_system_prompt: "Changed".into(),
        ..PromptOptions::default()
    };
    assert_eq!(s.save_named("Work", updated).unwrap(), id);
    assert_eq!(s.named_presets.len(), 1);
    assert_eq!(
        s.named(&id).unwrap().options.custom_system_prompt,
        "Changed"
    );
    assert!(s.save_named(" ", PromptOptions::default()).is_err());
}
#[test]
fn translation_settings_round_trip_profiles_target_and_named_prompts() {
    let mut s = TranslationSettings {
        target_language: "ja".into(),
        ..TranslationSettings::default()
    };
    let mut profile = ProviderProfile::new("custom-endpoint", ProviderId::OpenAi);
    profile.model = Some("chosen-model".into());
    profile.base_url = Some("https://api.example/v1".into());
    profile.secret_ref = Some("session:custom".into());
    s.profiles.upsert(profile).unwrap();
    s.selected_profile = "custom-endpoint".into();
    s.save_named("Work", PromptOptions::default()).unwrap();
    let encoded = serde_json::to_string(&s).unwrap();
    let back: TranslationSettings = serde_json::from_str(&encoded).unwrap();
    assert_eq!(
        back.selected().unwrap().model.as_deref(),
        Some("chosen-model")
    );
    assert_eq!(back.target_language, "ja");
    assert_eq!(back.named_presets.len(), 1);
    assert!(!encoded.contains("api_key"));
    assert!(!encoded.contains("caption_language"));
}
#[test]
fn translation_settings_defaults_are_usable_without_network_discovery() {
    let s = TranslationSettings::default();
    assert_eq!(s.selected().unwrap().provider, ProviderId::GoogleWeb);
    assert!(
        s.profiles
            .profiles()
            .iter()
            .any(|p| p.provider == ProviderId::OpenAi)
    );
    assert!(
        s.profiles
            .profiles()
            .iter()
            .all(|p| !matches!(p.provider, ProviderId::Ollama | ProviderId::Remote))
    );
}
