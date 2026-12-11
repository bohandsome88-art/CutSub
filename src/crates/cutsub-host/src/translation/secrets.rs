// SPDX-License-Identifier: AGPL-3.0-or-later
//! Memory-only credentials until a verified operating-system key store is added.

use cutsub_translation::{
    TranslationError, TranslationErrorKind,
    transport::{Secret, SecretStore},
};
use std::{collections::BTreeMap, fmt, sync::Mutex};

/// Credentials for this application session. No serialization or filesystem writes.
#[derive(Default)]
pub struct SessionSecrets {
    entries: Mutex<BTreeMap<String, Secret>>,
}
impl SessionSecrets {
    /// Add or replace a credential under an opaque profile reference.
    pub fn insert(
        &self,
        reference: impl Into<String>,
        secret: Secret,
    ) -> Result<(), TranslationError> {
        let reference = reference.into();
        if reference.trim().is_empty() || secret.expose().is_empty() {
            return Err(unavailable());
        }
        self.entries
            .lock()
            .map_err(|_| unavailable())?
            .insert(reference, secret);
        Ok(())
    }
    /// Forget a credential when its profile is removed or disconnected.
    pub fn remove(&self, reference: &str) -> Result<(), TranslationError> {
        self.entries
            .lock()
            .map_err(|_| unavailable())?
            .remove(reference);
        Ok(())
    }
    /// Forget all credentials when the session ends.
    pub fn clear(&self) -> Result<(), TranslationError> {
        self.entries.lock().map_err(|_| unavailable())?.clear();
        Ok(())
    }
}
impl SecretStore for SessionSecrets {
    fn get(&self, reference: &str) -> Result<Option<Secret>, TranslationError> {
        Ok(self
            .entries
            .lock()
            .map_err(|_| unavailable())?
            .get(reference)
            .cloned())
    }
}
impl fmt::Debug for SessionSecrets {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("SessionSecrets([redacted])")
    }
}
fn unavailable() -> TranslationError {
    TranslationError::new(
        TranslationErrorKind::Configuration,
        "The session credential store is unavailable.",
    )
}
