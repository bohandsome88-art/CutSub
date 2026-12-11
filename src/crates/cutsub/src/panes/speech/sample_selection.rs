// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Concat contributors

//! The initial cloning sample follows the selected audible media even
//! before a provider exposing the sample picker has been chosen.

pub(crate) fn selected_row<T: PartialEq>(
    mut media: impl Iterator<Item = T>,
    selected: Option<T>,
) -> usize {
    selected
        .and_then(|id| media.position(|candidate| candidate == id))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::selected_row;

    #[test]
    fn a_selected_recording_keeps_its_row_before_a_cloning_provider_is_opened() {
        assert_eq!(
            selected_row(["first", "selected", "last"].into_iter(), Some("selected")),
            1
        );
    }

    #[test]
    fn a_missing_or_non_audio_selection_uses_the_first_recording() {
        assert_eq!(selected_row(["first", "last"].into_iter(), None), 0);
        assert_eq!(selected_row(["first", "last"].into_iter(), Some("gone")), 0);
        assert_eq!(selected_row(std::iter::empty::<&str>(), Some("gone")), 0);
    }

    #[test]
    fn the_default_follows_media_order_instead_of_the_hidden_picker_rows() {
        assert_eq!(
            selected_row(["last", "first", "selected"].into_iter(), Some("selected")),
            2
        );
    }
}
