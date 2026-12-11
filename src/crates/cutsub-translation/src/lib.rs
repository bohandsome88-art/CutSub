// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Text-only subtitle translation, independent of the editor and its clock.

pub mod context;
pub mod errors;
pub mod model;
pub mod orchestrator;
pub mod parser;
pub mod planner;
pub mod prompt;
pub mod provider;
pub mod providers;
pub mod transport;

pub use errors::{TranslationError, TranslationErrorKind};
pub use orchestrator::TranslationService;

/// Paired browser transport for Gemini Web and ChatGPT Web.
pub mod browser;
