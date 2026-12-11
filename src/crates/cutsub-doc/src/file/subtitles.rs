// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Optional subtitle records use the same residual-preserving codec as the model.

use super::form::{Form, field, seal};
use super::input::{Cx, R, record};
use super::json::Node;
use super::out::Out;
use crate::model::{
    Residual, SubtitleCueMeta, SubtitleRole, SubtitleSourceSnapshot, SubtitleTrackMeta,
    TranslationProvenance,
};

impl Form for SubtitleRole {
    fn put<'d>(&'d self, out: &mut Out<'d>) {
        out.string(match self {
            Self::Original => "original",
            Self::Primary => "primary",
            Self::Secondary => "secondary",
            Self::Unknown(value) => value,
        });
    }
    fn get(node: &Node<'_>, cx: &mut Cx) -> R<Self> {
        Ok(match String::get(node, cx)?.as_str() {
            "original" => Self::Original,
            "primary" => Self::Primary,
            "secondary" => Self::Secondary,
            other => Self::Unknown(other.to_owned()),
        })
    }
}

impl<T: Form> Form for Box<T> {
    fn put<'d>(&'d self, out: &mut Out<'d>) {
        self.as_ref().put(out);
    }
    fn get(node: &Node<'_>, cx: &mut Cx) -> R<Self> {
        T::get(node, cx).map(Box::new)
    }
}

// Every record has its own residual; unknown children are never discarded by serde.
macro_rules! subtitle_record {
    ($ty:ty, $($name:ident),+ $(,)?) => {
        impl Form for $ty {
            fn put<'d>(&'d self, out: &mut Out<'d>) {
                let base = Self::default();
                let mut rec = out.record(&self.residual);
                $(field(out, &mut rec.obj, stringify!($name), &self.$name, &base.$name);)+
                out.end(rec);
            }
            fn get(node: &Node<'_>, cx: &mut Cx) -> R<Self> {
                let mut value = Self::default();
                let (own, derived) = record(node, cx, |key, node, cx| {
                    match key {
                        $(stringify!($name) => value.$name = Form::get(node, cx)?,)+
                        _ => return Ok(false),
                    }
                    Ok(true)
                })?;
                value.residual = Residual { fields: own, derived: None };
                seal(&mut value, derived, cx, |v| &mut v.residual);
                Ok(value)
            }
        }
    };
}

subtitle_record!(
    SubtitleTrackMeta,
    group_key,
    role,
    language,
    source_language,
    source_group,
    preset_id,
    custom_prompt,
    context_rules,
    source_signature,
    stale
);
subtitle_record!(
    TranslationProvenance,
    provider,
    model,
    profile_id,
    prompt_version,
    request_fingerprint,
    warnings,
    applied_text,
    applied_start,
    applied_len,
    applied_offset
);
subtitle_record!(
    SubtitleCueMeta,
    cue_key,
    original_text,
    source_language,
    speaker,
    source_item,
    source_snapshot,
    provenance,
    stale
);
subtitle_record!(
    SubtitleSourceSnapshot,
    text,
    start,
    len,
    offset,
    cue_key,
    original_text,
    speaker,
    language
);
