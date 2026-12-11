slint::include_modules!();

#[cfg(test)]
mod ui {
    pub use super::TranslationRow;
}
#[cfg(test)]
#[path = "../../../../src/panes/translation_preview.rs"]
mod translation_preview;

#[cfg(test)]
mod tests {
    use super::*;
    use i_slint_backend_testing::{ElementHandle, ElementQuery};
    use slint::platform::{Key, PointerEventButton, WindowEvent};
    use slint::{ComponentHandle, LogicalPosition, SharedString};

    fn fixture(height: f32) -> WordsHarness {
        i_slint_backend_testing::init_no_event_loop();
        let ui = WordsHarness::new().unwrap();
        ui.set_editor_height(height);
        ui.set_value(long_text().into());
        ui.show().unwrap();
        ui.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        settle();
        ui
    }

    fn long_text() -> String {
        (0..100)
            .map(|n| format!("Line {n:03}: context and translation rules.\n"))
            .collect::<String>()
            + "LAST LINE"
    }

    fn settle() {
        slint::platform::update_timers_and_animations();
    }

    fn find(ui: &impl ComponentHandle, id: &str) -> ElementHandle {
        ElementQuery::from_root(ui)
            .match_id(id)
            .find_first()
            .unwrap_or_else(|| panic!("missing UI element {id}"))
    }

    fn key(ui: &impl ComponentHandle, text: impl Into<SharedString>) {
        let text = text.into();
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
        settle();
    }

    fn control(ui: &WordsHarness, text: impl Into<SharedString>) {
        ui.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Control.into(),
        });
        key(ui, text);
        ui.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Control.into(),
        });
        settle();
    }

    fn click(ui: &impl ComponentHandle, x: f32, y: f32) {
        let position = LogicalPosition::new(x, y);
        ui.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        ui.window().dispatch_event(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        });
        ui.window().dispatch_event(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        });
        settle();
    }

    fn wheel(ui: &WordsHarness, delta: f32) {
        ui.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(100.0, 50.0),
            delta_x: 0.0,
            delta_y: delta,
        });
        settle();
    }

    fn drag_from_thumb(ui: &impl ComponentHandle, grab: &ElementHandle) {
        let p = grab.absolute_position();
        let s = grab.size();
        let start = LogicalPosition::new(p.x + s.width / 2.0, p.y + 8.0);
        ui.window()
            .dispatch_event(WindowEvent::PointerMoved { position: start });
        ui.window().dispatch_event(WindowEvent::PointerPressed {
            position: start,
            button: PointerEventButton::Left,
        });
        for step in 1..=20 {
            i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(16));
            ui.window().dispatch_event(WindowEvent::PointerMoved {
                position: LogicalPosition::new(
                    start.x,
                    start.y + (s.height - 9.0) * step as f32 / 20.0,
                ),
            });
        }
        ui.window().dispatch_event(WindowEvent::PointerReleased {
            position: LogicalPosition::new(start.x, p.y + s.height - 1.0),
            button: PointerEventButton::Left,
        });
        settle();
    }

    #[test]
    fn full_preview_stays_190_pixels_high_and_scrolls_many_cues() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = PreviewSurfaceHarness::new().unwrap();
        let mut data = TranslationData::default();
        data.ready = true;
        data.rows = std::rc::Rc::new(slint::VecModel::from(
            (0..30)
                .map(|n| TranslationRow {
                    key: format!("cue-{n}").into(),
                    job_id: "job-1".into(),
                    source: format!("Original {n}").into(),
                    target: format!("Translation {n}").into(),
                    provider: "".into(),
                })
                .collect::<Vec<_>>(),
        ))
        .into();
        ui.global::<Translation>().set_data(data);
        ui.show().unwrap();
        settle();
        let viewport = find(&ui, "PreviewSurfaceHarness::preview-scroll");
        assert!(
            (viewport.size().height - 190.0).abs() < 1.0,
            "the complete preview must stay at 190px, got {}",
            viewport.size().height
        );
        let first = ElementQuery::from_root(&ui)
            .match_type_name("Words")
            .find_first()
            .unwrap();
        let before = first.absolute_position().y;
        let p = viewport.absolute_position();
        ui.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(p.x + 2.0, p.y + 100.0),
            delta_x: 0.0,
            delta_y: -100_000.0,
        });
        settle();
        assert!(
            first.absolute_position().y < before - 100.0,
            "the whole preview must scroll to later cues"
        );
        assert!((viewport.size().height - 190.0).abs() < 1.0);
    }

    #[test]
    fn preview_fields_match_prompt_name_height_and_keep_long_text_scrollable() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = PreviewRowsHarness::new().unwrap();
        let mut data = TranslationData::default();
        data.ready = true;
        data.rows = std::rc::Rc::new(slint::VecModel::from(vec![TranslationRow {
            key: "cue-1".into(),
            job_id: "job-1".into(),
            source: long_text().into(),
            target: long_text().into(),
            provider: "".into(),
        }]))
        .into();
        ui.global::<Translation>().set_data(data);
        ui.show().unwrap();
        settle();
        let field_height = find(&ui, "PreviewRowsHarness::prompt-name").size().height;
        let editors = ElementQuery::from_root(&ui)
            .match_type_name("Words")
            .find_all();
        assert_eq!(editors.len(), 2);
        for editor in editors {
            assert!(
                (editor.size().height - field_height).abs() < 1.0,
                "preview field {} must match prompt-name field {}",
                editor.size().height,
                field_height
            );
            let input = ElementQuery::from_root(&ui)
                .match_id("Words::input")
                .find_all()
                .into_iter()
                .find(|input| {
                    (input.absolute_position().x - editor.absolute_position().x - 8.0).abs() < 1.0
                })
                .expect("editor input");
            let before = input.absolute_position().y;
            let p = editor.absolute_position();
            ui.window().dispatch_event(WindowEvent::PointerScrolled {
                position: LogicalPosition::new(p.x + 30.0, p.y + 14.0),
                delta_x: 0.0,
                delta_y: -100_000.0,
            });
            settle();
            assert!(
                input.absolute_position().y < before - 100.0,
                "compact preview must still scroll to long text"
            );
        }
    }
    #[test]
    fn preview_keystrokes_keep_focus_and_caret_across_row_publications() {
        use slint::Model;
        i_slint_backend_testing::init_no_event_loop();
        let ui = PreviewRowsHarness::new().unwrap();
        let mut rows = vec![TranslationRow {
            key: "cue-1".into(),
            job_id: "job-1".into(),
            source: "Original".into(),
            target: "AB".into(),
            provider: "".into(),
        }];
        let mut data = TranslationData::default();
        data.ready = true;
        data.rows = translation_preview::publish_rows(data.rows, rows.clone());
        ui.global::<Translation>().set_data(data);
        let edits = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let captured = edits.clone();
        ui.global::<Translation>().on_edit(move |name, value| {
            captured
                .borrow_mut()
                .push((name.to_string(), value.to_string()));
        });
        ui.show().unwrap();
        ui.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        settle();
        let inputs = ElementQuery::from_root(&ui)
            .match_id("Words::input")
            .find_all();
        assert_eq!(inputs.len(), 2);
        let p = inputs[1].absolute_position();
        click(&ui, p.x + 10.0, p.y + 10.0);
        key(&ui, Key::End);
        key(&ui, Key::LeftArrow);
        for text in ["X", "Y"] {
            key(&ui, text);
            let (_, value) = edits
                .borrow()
                .last()
                .cloned()
                .expect("edit must reach host");
            rows[0].target = value.into();
            let mut data = ui.global::<Translation>().get_data();
            data.rows = translation_preview::publish_rows(data.rows, rows.clone());
            ui.global::<Translation>().set_data(data);
            settle();
        }
        assert_eq!(
            *edits.borrow(),
            vec![
                ("preview-target:job-1:cue-1".into(), "AXB".into()),
                ("preview-target:job-1:cue-1".into(), "AXYB".into()),
            ],
            "publishing edited rows must preserve focus and the insertion point"
        );
        assert_eq!(
            ui.global::<Translation>()
                .get_data()
                .rows
                .row_data(0)
                .unwrap()
                .target,
            "AXYB"
        );
        let mut data = ui.global::<Translation>().get_data();
        rows[0].job_id = "job-2".into();
        rows[0].target = "Fresh job".into();
        data.rows = translation_preview::publish_rows(data.rows, rows);
        ui.global::<Translation>().set_data(data);
        settle();
        let inputs = ElementQuery::from_root(&ui)
            .match_id("Words::input")
            .find_all();
        assert_eq!(inputs[1].accessible_value().as_deref(), Some("Fresh job"));
    }

    #[test]
    fn wheel_reaches_last_line_in_both_editor_sizes() {
        let ui = fixture(80.0);
        for height in [80.0, 190.0] {
            ui.set_editor_height(height);
            settle();
            let input = find(&ui, "Words::input");
            let top = input.absolute_position().y;
            wheel(&ui, -100_000.0);
            let end = input.absolute_position().y + input.size().height;
            assert!(
                input.absolute_position().y < top - 100.0,
                "wheel must move long editor content"
            );
            assert!(
                end <= 20.0 + height - 6.0 + 1.0,
                "last line must fit inside the editor: {end}"
            );
            assert_eq!(
                ui.get_outer_y(),
                0.0,
                "inner scroll must consume the wheel while it can move"
            );
            wheel(&ui, 100_000.0);
            assert!((input.absolute_position().y - 26.0).abs() < 1.0);
        }
    }

    #[test]
    fn scrollbar_drag_reaches_end_without_editing_or_taking_focus() {
        let ui = fixture(80.0);
        click(&ui, 40.0, 35.0);
        let input = find(&ui, "Words::input");
        let top = input.absolute_position().y;
        let grab = ElementQuery::from_root(&ui)
            .match_type_name("ThinScrollbar")
            .match_descendants()
            .match_inherits("TouchArea")
            .find_first()
            .expect("long editor needs a draggable scrollbar");
        let p = grab.absolute_position();
        let s = grab.size();
        drag_from_thumb(&ui, &grab);
        assert!(
            input.absolute_position().y < top - 100.0,
            "drag must move editor: grab={p:?}/{s:?}, input={:?}/{:?}, outer={}",
            input.absolute_position(),
            input.size(),
            ui.get_outer_y()
        );
        assert!((input.absolute_position().y + input.size().height - 94.0).abs() < 1.0);
        assert_eq!(ui.get_edit_count(), 0);
        key(&ui, "X");
        assert_eq!(
            ui.get_edit_count(),
            1,
            "scrollbar drag must preserve the input focus"
        );
    }

    #[test]
    fn keyboard_end_and_typing_keep_the_last_line_visible() {
        let ui = fixture(80.0);
        click(&ui, 40.0, 35.0);
        control(&ui, Key::End);
        key(&ui, "X");
        assert!(ui.get_last_edit().ends_with("LAST LINEX"));
        let input = find(&ui, "Words::input");
        let bottom = input.absolute_position().y + input.size().height;
        assert!(
            input.absolute_position().y < 0.0 && bottom <= 95.0,
            "caret's final line must remain visible: {bottom}"
        );
        control(&ui, Key::Home);
        assert!(
            (input.absolute_position().y - 26.0).abs() < 1.0,
            "moving the caret home restores the first line"
        );
    }

    #[test]
    fn read_only_content_still_scrolls_and_rejects_typing() {
        let ui = fixture(80.0);
        ui.set_read_only(true);
        click(&ui, 40.0, 35.0);
        key(&ui, "X");
        let input = find(&ui, "Words::input");
        wheel(&ui, -100_000.0);
        assert_eq!(
            ui.get_outer_y(),
            0.0,
            "read-only editor must consume its own scroll"
        );
        assert!(
            input.absolute_position().y < 0.0,
            "running/read-only content must remain scrollable"
        );
        assert_eq!(input.accessible_value().unwrap(), long_text());
        assert_eq!(ui.get_edit_count(), 0);
    }

    #[test]
    fn focused_draft_survives_model_refresh_then_resynchronizes_on_blur() {
        let ui = fixture(80.0);
        click(&ui, 40.0, 35.0);
        control(&ui, Key::End);
        key(&ui, "X");
        ui.set_value("Updated externally".into());
        settle();
        let input = find(&ui, "Words::input");
        assert!(input.accessible_value().unwrap().ends_with("LAST LINEX"));
        key(&ui, "Y");
        assert!(
            ui.get_last_edit().ends_with("LAST LINEXY"),
            "refresh must preserve draft/caret/focus"
        );
        click(&ui, 425.0, 30.0);
        assert_eq!(input.accessible_value().unwrap(), "Updated externally");
        assert!(
            (input.absolute_position().y - 26.0).abs() < 1.0,
            "short external content must not remain below the viewport"
        );
        ui.set_value("Second external update".into());
        settle();
        assert_eq!(input.accessible_value().unwrap(), "Second external update");
    }

    #[test]
    fn short_content_allows_outer_dialog_to_scroll() {
        let ui = fixture(80.0);
        ui.set_value("Short rules".into());
        settle();
        wheel(&ui, -100.0);
        assert!(
            ui.get_outer_y() < 0.0,
            "nonoverflowing editor must pass wheel to its parent dialog"
        );
        assert_eq!(ui.get_edit_count(), 0);
    }

    #[test]
    fn wrapped_paragraph_has_a_scrollable_height() {
        let ui = fixture(80.0);
        ui.set_value(
            ("A long context paragraph with no explicit line breaks. ".repeat(100) + "END").into(),
        );
        settle();
        let input = find(&ui, "Words::input");
        wheel(&ui, -100_000.0);
        assert!(
            input.size().height > 500.0,
            "wrapped lines must contribute to the scroll content height"
        );
        assert!((input.absolute_position().y + input.size().height - 94.0).abs() < 1.0);
        assert_eq!(ui.get_outer_y(), 0.0);
    }

    #[test]
    fn actual_modal_allows_scrollbar_drag_and_retains_outer_wheel_scroll() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = ModalWordsHarness::new().unwrap();
        ui.set_value(long_text().into());
        ui.show().unwrap();
        ui.window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        settle();
        let input = find(&ui, "Words::input");
        let top = input.absolute_position().y;
        let grab = find(&ui, "ThinScrollbar::grab");
        let bottom = grab.absolute_position().y + grab.size().height;
        drag_from_thumb(&ui, &grab);
        assert!(
            input.absolute_position().y < top - 100.0,
            "the actual modal must not intercept its child's scrollbar drag"
        );
        assert!((input.absolute_position().y + input.size().height - bottom).abs() < 1.0);

        let modal_body = find(&ui, "Modal::scroller");
        let p = modal_body.absolute_position();
        let s = modal_body.size();
        let input_before = input.absolute_position().y;
        ui.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(p.x + 10.0, p.y + s.height - 5.0),
            delta_x: 0.0,
            delta_y: -100.0,
        });
        settle();
        assert!(
            input.absolute_position().y < input_before - 50.0,
            "disabling mouse drag panning must retain outer dialog wheel scrolling"
        );
    }
}
