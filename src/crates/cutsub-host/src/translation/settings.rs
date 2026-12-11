// SPDX-License-Identifier: AGPL-3.0-or-later
//! Persistable translation choices; credentials and project context stay elsewhere.

use super::profiles::ProfileLibrary;
use cutsub_translation::model::{ContextOptions, PromptOptions, ProviderId, ProviderProfile};
use serde::{Deserialize, Serialize};

/// Controls implemented by the currently available native adapter.
#[derive(Clone, Copy, Debug)]
pub struct Controls {
    /// The provider can be selected before the browser bridge exists.
    pub available: bool,
    /// Custom prompts and genre choices apply.
    pub prompt: bool,
    /// Native reviewable context analysis is implemented.
    pub analysis: bool,
    /// A model must be chosen explicitly.
    pub model: bool,
    /// A session credential can be supplied.
    pub credentials: bool,
    /// A custom endpoint can be configured.
    pub endpoint: bool,
}
/// Capability-driven UI, never inferred from a model name.
pub fn controls(provider: ProviderId) -> Controls {
    let ai = matches!(provider, ProviderId::OpenAi | ProviderId::GoogleAiStudio);
    Controls {
        available: !matches!(provider, ProviderId::Ollama | ProviderId::Remote),
        prompt: ai
            || matches!(
                provider,
                ProviderId::BrowserGemini | ProviderId::BrowserChatGpt
            ),
        analysis: ai
            || matches!(
                provider,
                ProviderId::BrowserGemini | ProviderId::BrowserChatGpt
            ),
        model: ai,
        credentials: matches!(provider, ProviderId::OpenAi | ProviderId::GoogleAiStudio),
        endpoint: ai,
    }
}
/// Named user-authored prompt choices, without context or credentials.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NamedPrompt {
    /// Stable picker identity.
    pub id: String,
    /// User-visible name.
    pub name: String,
    /// Captured prompt choices; output contract still belongs to the core.
    pub options: PromptOptions,
}
/// Global reusable configuration; independent from STT's language preferences.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct TranslationSettings {
    /// Reusable validated profiles, with opaque credential references only.
    pub profiles: ProfileLibrary,
    /// Active profile identity.
    pub selected_profile: String,
    /// Translation target, never the transcript recognition language.
    pub target_language: String,
    /// User-named reusable prompts.
    pub named_presets: Vec<NamedPrompt>,
    /// Catalog migration version; missing in pre-standalone settings.
    #[serde(default)]
    pub provider_catalog_version: u8,
    /// Analyze dialogue and pronouns before translating with an AI provider.
    pub auto_analyze: bool,
    /// Pause for character/address-rule review after automatic analysis.
    pub review_before_translation: bool,
}
impl Default for TranslationSettings {
    fn default() -> Self {
        let mut profiles = ProfileLibrary::default();
        for (id, provider) in [
            ("Google Translate", ProviderId::GoogleWeb),
            ("Bing Translate", ProviderId::BingWeb),
            ("OpenAI", ProviderId::OpenAi),
            ("Google AI Studio", ProviderId::GoogleAiStudio),
            ("Gemini Web", ProviderId::BrowserGemini),
            ("ChatGPT Web", ProviderId::BrowserChatGpt),
        ] {
            profiles
                .upsert(ProviderProfile::new(id, provider))
                .expect("valid bundled profile");
        }
        Self {
            profiles,
            selected_profile: "Google Translate".into(),
            target_language: "vi".into(),
            named_presets: vec![],
            provider_catalog_version: 1,
            auto_analyze: true,
            review_before_translation: true,
        }
    }
}
impl TranslationSettings {
    /// Capture the two independent context choices for the selected capability.
    pub fn context_options(&self, available: bool, rules: &str) -> ContextOptions {
        let analyze = available && self.auto_analyze;
        ContextOptions {
            auto_analyze: analyze,
            review_before_translation: analyze && self.review_before_translation,
            approved_rules: if analyze {
                None
            } else {
                Some(if available {
                    rules.into()
                } else {
                    String::new()
                })
            },
        }
    }
    /// Remove retired server profiles and migrate the browser catalog once.
    pub fn normalize_standalone(&mut self) {
        self.rename_legacy_profile("Google Web", "Google Translate");
        self.rename_legacy_profile("Bing Web", "Bing Translate");
        let retired = self
            .profiles
            .profiles()
            .iter()
            .filter(|p| matches!(p.provider, ProviderId::Ollama | ProviderId::Remote))
            .map(|p| p.id.clone())
            .collect::<Vec<_>>();
        for id in retired {
            self.profiles.remove(&id);
        }
        if self.provider_catalog_version == 0 {
            for p in Self::default().profiles.profiles() {
                if matches!(
                    p.provider,
                    ProviderId::BrowserGemini | ProviderId::BrowserChatGpt
                ) && self.profiles.get(&p.id).is_none()
                {
                    self.profiles
                        .upsert(p.clone())
                        .expect("valid browser profile");
                }
            }
            self.provider_catalog_version = 1;
        }
        if self.profiles.profiles().is_empty() {
            self.profiles = Self::default().profiles;
        }
        if self.selected().is_none() {
            self.selected_profile = self
                .profiles
                .get("Google Translate")
                .or_else(|| self.profiles.profiles().first())
                .expect("nonempty profiles")
                .id
                .clone();
        }
    }

    /// Recover bundled provider choices without overwriting saved configurations.
    pub fn restore_profiles(&mut self) {
        self.normalize_standalone();
        for profile in Self::default().profiles.profiles() {
            if self.profiles.get(&profile.id).is_none() {
                self.profiles
                    .upsert(profile.clone())
                    .expect("valid bundled profile");
            }
        }
        if self.selected().is_none() {
            self.selected_profile = "Google Translate".into();
        }
    }

    fn rename_legacy_profile(&mut self, old_id: &str, new_id: &str) {
        let Some(profile) = self.profiles.get(old_id).cloned() else {
            return;
        };
        let mut migrated_id = new_id.to_owned();
        let mut suffix = 2;
        while self.profiles.get(&migrated_id).is_some() {
            migrated_id = format!("{new_id} ({suffix})");
            suffix += 1;
        }
        let mut renamed = profile;
        renamed.id = migrated_id.clone();
        self.profiles
            .upsert(renamed)
            .expect("valid migrated browser profile");
        self.profiles.remove(old_id);
        if self.selected_profile == old_id {
            self.selected_profile = migrated_id;
        }
    }
    /// Read the selected profile without contacting any endpoint.
    pub fn selected(&self) -> Option<&ProviderProfile> {
        self.profiles.get(&self.selected_profile)
    }
    /// Create or explicitly update a user-named preset, retaining its identity.
    pub fn save_named(&mut self, name: &str, options: PromptOptions) -> Result<String, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("Name the prompt preset first.".into());
        }
        if let Some(existing) = self.named_presets.iter_mut().find(|p| p.name == name) {
            existing.options = options;
            return Ok(existing.id.clone());
        }
        let mut number = self.named_presets.len() + 1;
        while self
            .named_presets
            .iter()
            .any(|p| p.id == format!("custom:{number}"))
        {
            number += 1;
        }
        let id = format!("custom:{number}");
        self.named_presets.push(NamedPrompt {
            id: id.clone(),
            name: name.into(),
            options,
        });
        Ok(id)
    }
    /// Read a named preset; bundled genres are a separate immutable catalogue.
    pub fn named(&self, id: &str) -> Option<&NamedPrompt> {
        self.named_presets.iter().find(|p| p.id == id)
    }
    /// Delete only the chosen user preset.
    pub fn remove_named(&mut self, id: &str) {
        self.named_presets.retain(|p| p.id != id);
    }
}
