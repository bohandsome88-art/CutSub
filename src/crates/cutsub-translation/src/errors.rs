// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Failures shared by validation, the provider layer and the host.

use crate::model::ProviderId;
use serde::{Deserialize, Serialize};
use std::fmt;

/// Why a translation could not be completed. Cancellation is never fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranslationErrorKind {
    /// Missing or inconsistent request configuration.
    Configuration,
    /// A provider rejected the credentials.
    Authentication,
    /// A provider exhausted a rate or account limit.
    Quota,
    /// A request could not reach the service.
    Network,
    /// A request did not finish before its deadline.
    Timeout,
    /// The reply does not cover the input cues faithfully by ID.
    InvalidOutput,
    /// The person stopped the job.
    Cancelled,
    /// The selected service does not provide this operation.
    Unavailable,
    /// The source was edited while the job ran.
    StaleSource,
}

/// A safe description of a failure. Transports must redact secrets before making it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationError {
    /// The machine-readable reason.
    pub kind: TranslationErrorKind,
    /// Which provider failed, if a provider was involved.
    pub provider: Option<ProviderId>,
    /// A description fit for display; never a raw request or credential.
    pub message: String,
}

impl TranslationError {
    /// A failure before any provider was contacted.
    pub fn new(kind: TranslationErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            provider: None,
            message: message.into(),
        }
    }
}

impl fmt::Display for TranslationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TranslationError {}
