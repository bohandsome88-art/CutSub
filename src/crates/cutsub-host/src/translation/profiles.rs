// SPDX-License-Identifier: AGPL-3.0-or-later
//! Profiles are safe to persist; their credential references require a new session.

use cutsub_translation::{
    TranslationError, TranslationErrorKind, model::ProviderProfile, transport::endpoint,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// User profiles with validated endpoints and unique stable identities.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(try_from = "StoredProfiles")]
pub struct ProfileLibrary {
    profiles: Vec<ProviderProfile>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredProfiles {
    profiles: Vec<ProviderProfile>,
}
impl TryFrom<StoredProfiles> for ProfileLibrary {
    type Error = String;
    fn try_from(stored: StoredProfiles) -> Result<Self, String> {
        let mut identities = BTreeSet::new();
        for profile in &stored.profiles {
            validate(profile).map_err(|error| error.to_string())?;
            if !identities.insert(&profile.id) {
                return Err("Translation profile identities must be unique.".into());
            }
        }
        Ok(Self {
            profiles: stored.profiles,
        })
    }
}
impl ProfileLibrary {
    /// Read an immutable profile; jobs clone it as their configuration snapshot.
    pub fn get(&self, id: &str) -> Option<&ProviderProfile> {
        self.profiles.iter().find(|profile| profile.id == id)
    }
    /// Add a profile or replace only the profile with the same ID.
    pub fn upsert(&mut self, profile: ProviderProfile) -> Result<(), TranslationError> {
        validate(&profile)?;
        if let Some(existing) = self
            .profiles
            .iter_mut()
            .find(|entry| entry.id == profile.id)
        {
            *existing = profile;
        } else {
            self.profiles.push(profile);
        }
        Ok(())
    }
    /// Remove the configuration; callers also remove its session credential.
    pub fn remove(&mut self, id: &str) {
        self.profiles.retain(|profile| profile.id != id);
    }
    /// The available configurations, without their credentials.
    pub fn profiles(&self) -> &[ProviderProfile] {
        &self.profiles
    }
}
fn validate(profile: &ProviderProfile) -> Result<(), TranslationError> {
    if profile.id.trim().is_empty() {
        return Err(TranslationError::new(
            TranslationErrorKind::Configuration,
            "A profile needs an identity.",
        ));
    }
    if let Some(url) = &profile.base_url {
        endpoint(url)?;
    }
    Ok(())
}
