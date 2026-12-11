// SPDX-License-Identifier: AGPL-3.0-or-later
//! Preserve editable preview instances while publishing updates for the same cues.
use crate::ui::TranslationRow;
use slint::{Model, ModelRc, VecModel};
use std::rc::Rc;

pub(super) fn publish_rows(
    current: ModelRc<TranslationRow>,
    rows: Vec<TranslationRow>,
) -> ModelRc<TranslationRow> {
    if let Some(model) = current.as_any().downcast_ref::<VecModel<TranslationRow>>()
        && model.row_count() == rows.len()
        && rows.iter().enumerate().all(|(index, row)| {
            model
                .row_data(index)
                .is_some_and(|old| old.job_id == row.job_id && old.key == row.key)
        })
    {
        // Replacing the model resets the repeater, destroying focus and caret.
        // Notify only changed rows; a new job or cue order gets fresh editors.
        for (index, row) in rows.into_iter().enumerate() {
            if model.row_data(index).as_ref() != Some(&row) {
                model.set_row_data(index, row);
            }
        }
        current
    } else {
        Rc::new(VecModel::from(rows)).into()
    }
}
