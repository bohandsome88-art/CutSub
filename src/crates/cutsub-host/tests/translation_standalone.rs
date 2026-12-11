//! Standalone browser translation regression checks.
use cutsub_host::translation::settings::{TranslationSettings, controls};
use cutsub_translation::model::{ProviderId, ProviderProfile};
#[test]
fn standalone_choices_include_both_browser_providers_and_no_legacy_servers() {
    let s = TranslationSettings::default();
    let ids = s
        .profiles
        .profiles()
        .iter()
        .map(|p| p.provider)
        .collect::<Vec<_>>();
    assert_eq!(ids.len(), 6);
    for p in [ProviderId::BrowserGemini, ProviderId::BrowserChatGpt] {
        assert!(ids.contains(&p));
        assert!(controls(p).available && controls(p).prompt && controls(p).analysis);
    }
    for p in [ProviderId::Ollama, ProviderId::Remote] {
        assert!(!ids.contains(&p));
        assert!(!controls(p).available);
    }
}
#[test]
fn saved_legacy_profiles_are_pruned_without_losing_custom_api_configuration() {
    let mut s = TranslationSettings::default();
    s.profiles
        .upsert(ProviderProfile::new("Old Ollama", ProviderId::Ollama))
        .unwrap();
    s.profiles
        .upsert(ProviderProfile::new("Old Remote", ProviderId::Remote))
        .unwrap();
    let mut custom = ProviderProfile::new("My API", ProviderId::OpenAi);
    custom.model = Some("my-model".into());
    s.profiles.upsert(custom).unwrap();
    s.selected_profile = "Old Remote".into();
    s.normalize_standalone();
    assert_eq!(s.selected().unwrap().provider, ProviderId::GoogleWeb);
    assert_eq!(
        s.profiles.get("My API").unwrap().model.as_deref(),
        Some("my-model")
    );
    assert!(
        s.profiles
            .profiles()
            .iter()
            .all(|p| !matches!(p.provider, ProviderId::Ollama | ProviderId::Remote))
    );
    s.restore_profiles();
    assert!(
        s.profiles
            .profiles()
            .iter()
            .all(|p| !matches!(p.provider, ProviderId::Ollama | ProviderId::Remote))
    );
}
