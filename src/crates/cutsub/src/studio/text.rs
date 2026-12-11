// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors
//! Fonts, and the styled words of a title.

use super::*;

impl Studio {
    /// Changes the scope after committing any edit made with the old scope.
    pub fn set_text_style_scope(&mut self, whole_lane: bool) {
        self.flush_commit();
        self.text_lane_scope = whole_lane;
        self.words = None;
    }

    /// Records the lanes at edit time, before selection or scope can change.
    pub(super) fn remember_text_style_lanes(&mut self, ids: &[String]) {
        if !self.text_lane_scope {
            return;
        }
        let lanes: Vec<_> = ids
            .iter()
            .filter_map(|id| {
                let lane = self.clip(id)?.lane;
                doc_view::lane(self.doc(), lane)?.captions.as_ref()?;
                Some(lane)
            })
            .collect();
        for lane in lanes {
            if !self.commit_style_lanes.contains(&lane) {
                self.commit_style_lanes.push(lane);
            }
        }
    }

    /// Gives existing titles a preset's typography, as one distinct undo step.
    pub fn apply_text_preset(&mut self, preset: &str) {
        self.flush_commit();
        if self.session.is_none() {
            return;
        }
        let ids: Vec<ItemId> = self
            .style_targets()
            .iter()
            .filter_map(|id| doc_view::parse(id))
            .collect();
        if ids.is_empty() {
            return;
        }
        let Some(preset) = self.text_presets.iter().find(|held| held.id == preset) else {
            return;
        };
        let style = preset.style.clone();
        let font = text_style_ops::preset_font(
            &style.font_family,
            preset.font.is_some(),
            presets::install_font(&self.host.dirs, preset),
            self.doc()
                .fonts
                .iter()
                .map(|font| (font.family.clone(), font.path.clone()))
                .chain(self.installed_fonts.iter().cloned()),
        );
        let Ok(font) = font else {
            self.notify(&t("textPanel.presetFontUnavailable"), true);
            return;
        };
        let mut commands =
            text_style_ops::preset_commands(self.committed(), &ids, &style, self.text_lane_scope);
        if let Some((family, path)) = &font
            && !self.doc().fonts.iter().any(|font| font.family == *family)
        {
            commands.insert(
                0,
                Command::AddFont {
                    family: family.clone(),
                    path: path.clone(),
                },
            );
        }
        self.words = None;
        if !commands.is_empty() {
            self.apply(Command::Batch { commands });
            if let Some(font) = font
                && self.doc().fonts.iter().any(|held| held.family == font.0)
                && !self.installed_fonts.contains(&font)
            {
                self.installed_fonts.push(font);
            }
        }
    }

    // ── fonts ──

    /// The families a title can be set in, in the order the picker shows
    /// them: the bundled face; then the user's own - the project's fonts
    /// and the app's installed ones, once each, in alphabetical order; then
    /// the system's, likewise, less any already listed.
    pub fn font_families(&self) -> Vec<String> {
        let mut out = vec![cutsub_text::BUNDLED_FAMILY.to_owned()];
        let mut own: Vec<String> = self
            .installed_fonts
            .iter()
            .map(|(family, _)| family.clone())
            .chain(self.doc().fonts.iter().map(|font| font.family.clone()))
            .filter(|family| !family.is_empty())
            .collect();
        own.sort_by_cached_key(|family| family.to_lowercase());
        own.dedup();
        let mut held: std::collections::HashSet<String> = out
            .iter()
            .map(|family| family.to_ascii_lowercase())
            .collect();
        for family in own.into_iter().chain(self.system_fonts.iter().cloned()) {
            if held.insert(family.to_ascii_lowercase()) {
                out.push(family);
            }
        }
        out
    }

    /// What [`Studio::font_families`] is made of, hashed: the same number
    /// for the same list, without building it.
    pub(super) fn fonts_fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.installed_fonts.hash(&mut hasher);
        for font in &self.doc().fonts {
            font.family.hash(&mut hasher);
        }
        self.system_fonts.hash(&mut hasher);
        hasher.finish()
    }

    /// The machine's families have been read; see `system_fonts`.
    pub fn system_fonts_known(&mut self, families: Vec<String>) {
        self.system_fonts = families;
    }

    /// Font files the user picked: each is copied to the app's own folder,
    /// so it is there next session and for every project, and registered
    /// on this project; the selected title is set in the first of them.
    pub fn import_fonts(&mut self, paths: Vec<std::path::PathBuf>) {
        log::debug!("fonts: importing {} file(s)", paths.len());
        let mut first: Option<String> = None;
        for path in paths {
            let families = cutsub_text::families_in(&path);
            let file_name = crate::studio::file_name_of(&path.to_string_lossy());
            if families.is_empty() {
                log::warn!(
                    "fonts: {file_name} was picked as a font and holds none; it is not imported"
                );
                self.notify(&tf("studio.notAFont", &[&path.display()]), true);
                continue;
            }
            let Some(installed) = presets::install_font_file(&self.host.dirs, &path) else {
                log::warn!(
                    "fonts: {file_name} could not be copied into CutSub's fonts; it is not imported"
                );
                self.notify(&tf("studio.notAFont", &[&path.display()]), true);
                continue;
            };
            log::info!("fonts: imported {file_name} · {}", families.join(", "));
            let file = installed.to_string_lossy().into_owned();
            for family in families {
                if !self.installed_fonts.iter().any(|(held, _)| *held == family) {
                    self.installed_fonts.push((family.clone(), file.clone()));
                }
                self.ensure_font(&family);
                first.get_or_insert(family);
            }
        }
        if let Some(family) = first {
            self.notify(&tf("studio.fontImported", &[&family]), false);
            if self.sole_selection().is_some() {
                self.clip_set_text(ClipTextField::FontFamily, &family);
                self.clip_commit();
            }
        }
    }

    /// Registers the file behind one of the app's installed families on the
    /// project, once, so the painter - which reads a project's fonts and
    /// the system's, and nothing else - finds it. Nothing for a family the
    /// project already carries, or one that is not the app's to register.
    pub(super) fn ensure_font(&mut self, family: &str) {
        let family = family.trim().trim_matches('"');
        let carried =
            self.session.is_some() && self.doc().fonts.iter().any(|font| font.family == family);
        if carried {
            return;
        }
        let Some((_, path)) = self.installed_fonts.iter().find(|(held, _)| held == family) else {
            return;
        };
        let (family, path) = (family.to_owned(), path.clone());
        self.apply(Command::AddFont { family, path });
    }

    pub fn clip_set_colour(&mut self, field: ClipTextField, value: slint::Color) {
        if field == ClipTextField::Color
            && let Some((id, start, end)) = self.styled_words()
        {
            let mut opaque = doc_view::from_slint(value);
            opaque.a = 255;
            let patch = cutsub_doc::commands::RunStyle {
                color: Some(opaque),
                ..Default::default()
            };
            self.style_words(&id, start, end, &patch);
            return;
        }
        // Whole-title colour follows the text inspector's explicit scope.
        let ids = self.style_targets();
        if ids.is_empty() {
            return;
        }
        self.commit_targets = ids.clone();
        self.begin_echo();
        self.remember_text_style_lanes(&ids);
        match field {
            ClipTextField::StrokeColor => self.commit_style_colours[0] = true,
            ClipTextField::Background => self.commit_style_colours[1] = true,
            _ => {}
        }
        let colour = doc_view::from_slint(value);
        for id in ids {
            self.echo_edit(&id, |clip| {
                let Some(text) = doc_view::title_mut(clip) else {
                    return;
                };
                match field {
                    // The fill is the words' own colour; its strength is
                    // the title's opacity.
                    ClipTextField::Color => text.color = model::Color { a: 255, ..colour },
                    ClipTextField::StrokeColor => text.stroke_color = colour,
                    // A plate seen through entirely is no plate.
                    ClipTextField::Background => text.plate = (colour.a > 0).then_some(colour),
                    _ => {}
                }
            });
        }
    }

    /// One of a shape's colours from the Shape section: 0 the fill, 1 the
    /// blend's second colour, 2 the outline - a line's own colour - and 3
    /// the shadow. Each keeps its alpha.
    pub fn clip_shape_colour(&mut self, which: i32, value: slint::Color) {
        let ids = self.edit_targets();
        if ids.is_empty() {
            return;
        }
        self.commit_targets = ids.clone();
        self.begin_echo();
        let colour = doc_view::from_slint(value);
        for id in ids {
            self.echo_edit(&id, |clip| {
                let Some(shape) = doc_view::shape_mut(clip) else {
                    return;
                };
                match which {
                    0 => shape.fill = Some(colour),
                    1 => {
                        shape
                            .gradient
                            .get_or_insert(model::Gradient {
                                color: colour,
                                angle: 0.0,
                                radial: false,
                            })
                            .color = colour;
                    }
                    2 => shape.stroke = Some(colour),
                    3 => {
                        shape
                            .shadow
                            .get_or_insert(model::ShapeShadow {
                                color: colour,
                                angle: 90.0,
                                distance: 0.01,
                                blur: 0.02,
                            })
                            .color = colour;
                    }
                    _ => {}
                }
            });
        }
    }

    // ── styled words ──
    //
    // A title is one look, and over it some of its words can wear their
    // own: drag over them in the Text tab's box and the colour, B/I/U/S
    // and size go on those words alone, the way After Effects recolours
    // a dragged-over word. They are runs on the title's style, kept
    // with the words as they are typed.

    /// The text box's selection, from the box: where its anchor and its
    /// cursor are, as bytes into its words. A selection with nothing in it
    /// - a caret - styles the whole title again.
    pub fn select_words(&mut self, anchor: i32, cursor: i32) {
        if self.text_lane_scope {
            self.words = None;
            return;
        }
        let Some(id) = self.sole_selection() else {
            self.words = None;
            return;
        };
        let Some(content) = self
            .clip(&id)
            .and_then(doc_view::title)
            .map(|text| text.content.clone())
        else {
            self.words = None;
            return;
        };
        let (anchor, cursor) = (char_at(&content, anchor), char_at(&content, cursor));
        let (start, end) = (anchor.min(cursor), anchor.max(cursor));
        self.words = (start < end).then_some((id, start, end));
    }

    /// The selected words the styling controls are aimed at, while there
    /// are some on the title still selected alone: (clip, start, end) in
    /// characters, clamped to its words.
    pub(super) fn styled_words(&self) -> Option<(String, usize, usize)> {
        if self.text_lane_scope {
            return None;
        }
        let (id, start, end) = self.words.as_ref()?;
        if self.sole_selection().as_deref() != Some(id.as_str()) {
            return None;
        }
        if self.clip(id).is_none_or(|clip| self.lane_locked(clip.lane)) {
            return None;
        }
        let text = doc_view::title(self.clip(id)?)?;
        let count = doc_view::char_count(text);
        let (start, end) = ((*start).min(count), (*end).min(count));
        (start < end).then(|| (id.clone(), start, end))
    }

    /// What a typography control means for some words: the override it
    /// lays on them, or none for a control that is the whole title's -
    /// its outline, its box, its alignment. A size is kept relative to the
    /// title's, so the words stay bigger by as much when the title grows.
    pub(super) fn word_patch(
        &self,
        id: &str,
        field: ClipField,
        value: f64,
    ) -> Option<cutsub_doc::commands::RunStyle> {
        let mut patch = cutsub_doc::commands::RunStyle::default();
        match field {
            ClipField::FontSize => {
                let size = doc_view::title(self.clip(id)?)?.font_size.max(0.005);
                patch.font_scale = Some(value.clamp(0.01, 0.5) / size);
            }
            ClipField::FontWeight => patch.font_weight = Some(value.clamp(100.0, 900.0)),
            ClipField::Italic => patch.italic = Some(value != 0.0),
            ClipField::Underline => patch.underline = Some(value != 0.0),
            ClipField::Strikethrough => patch.strikethrough = Some(value != 0.0),
            _ => return None,
        }
        Some(patch)
    }

    /// Lays `patch` over the characters `start..end` of a title, on the
    /// echo, for the inspector's commit to land as one step.
    pub(super) fn style_words(
        &mut self,
        id: &str,
        start: usize,
        end: usize,
        patch: &cutsub_doc::commands::RunStyle,
    ) {
        self.commit_targets = vec![id.to_owned()];
        self.begin_echo();
        self.echo_edit(id, |clip| {
            if let Some(text) = doc_view::title_mut(clip) {
                text.runs =
                    doc_view::restyle_runs(&text.runs, start as u32, end as u32, Some(patch));
            }
        });
    }

    /// The selected words back in the title's own look.
    pub fn reset_words(&mut self) {
        let Some((id, start, end)) = self.styled_words() else {
            return;
        };
        self.commit_targets = vec![id.clone()];
        self.begin_echo();
        self.echo_edit(&id, |clip| {
            if let Some(text) = doc_view::title_mut(clip) {
                text.runs = doc_view::restyle_runs(&text.runs, start as u32, end as u32, None);
            }
        });
        self.clip_commit();
    }

    /// The selected title's look becomes the one new titles start from,
    /// and the one generated captions are set in: its family, weight,
    /// colours, stroke, shadow and background, never its words. Kept in
    /// the preferences, so it outlives the project.
    /// https://github.com/jub0t/Concat/issues/224
    pub fn use_title_style_for_new(&mut self) {
        let Some(mut style) = self
            .edit_targets()
            .first()
            .and_then(|id| self.clip(id))
            .and_then(doc_view::title)
            .cloned()
        else {
            return;
        };
        // The words are this title's own, and so are the looks of some of
        // them: a run says nothing about another title's words.
        style.content.clear();
        style.runs.clear();
        self.prefs.title_look = Some(crate::prefs::TitleLook::from_title(&style));
        self.prefs.save(&self.host.dirs);
        self.notify(&t("textPanel.newTitlesUseThisStyle"), false);
    }

    /// The inspector's gesture is over: what differs between the echo and
    /// the session becomes commands, as one batch.
    /// An inspector control changed something on the echo and wants it
    /// committed. Held, not applied: a knob commits on every move, and the
    /// command, the mix and the publish happen once the moves pause. The
    /// monitor follows the echo in the meantime.
    pub fn clip_commit(&mut self) {
        self.commit_pending = true;
        self.request_preview();
        self.commit_timer.start(
            slint::TimerMode::SingleShot,
            std::time::Duration::from_millis(120),
            || {
                crate::host::Shell::with(|shell, app| {
                    shell.studio.borrow_mut().flush_commit();
                    shell.studio.borrow().publish(&app, &shell.models);
                });
            },
        );
    }

    /// Lands the held commit now, if there is one. Called before anything
    /// that would drop the echo it lives on - a command from elsewhere, an
    /// undo, a gesture on the lanes or the stage.
    pub fn flush_commit(&mut self) {
        if !self.commit_pending {
            return;
        }
        self.commit_pending = false;
        self.commit_timer.stop();
        self.commit_now();
    }

    pub(super) fn commit_now(&mut self) {
        // The clips the echo was written for, whatever is selected now; see
        // `commit_targets`. The selection is the fallback for a commit asked
        // for with nothing written, which has nothing to land anyway.
        let mut ids = std::mem::take(&mut self.commit_targets);
        let style_lanes = std::mem::take(&mut self.commit_style_lanes);
        let style_colours = std::mem::take(&mut self.commit_style_colours);
        if ids.is_empty() {
            ids = self.sole_selection().into_iter().collect();
        }
        let Some(echo) = self.echo.take() else {
            return;
        };
        let mut commands = inspector_edit_commands(
            self.committed(),
            &echo,
            &ids,
            &style_lanes,
            style_colours,
            self.prefs.magnetic(),
        );
        if commands.is_empty() {
            return;
        }
        // One undo step per gesture, not per pointer move: a commit that
        // changes the same things on the same clips as the last, within a
        // moment of it, folds into the last one's step. The editor does the
        // folding; this decides when a pause is long enough to be a new
        // gesture on the same knob.
        let key = format!("{}:{}", ids.join("+"), commit_key(&commands));
        let now = std::time::Instant::now();
        let continues = self
            .last_commit
            .as_ref()
            .is_some_and(|(last, at)| *last == key && now.duration_since(*at).as_millis() < 900);
        if !continues && let Some(session) = self.session.as_mut() {
            session.end_gesture();
        }
        let command = match commands.len() {
            1 => commands.remove(0),
            _ => Command::Batch { commands },
        };
        self.apply_within(&key, command);
        self.last_commit = Some((key, now));
    }
}

fn inspector_edit_commands(
    committed: &Doc,
    echo: &Doc,
    ids: &[String],
    style_lanes: &[LaneId],
    style_colours: [bool; 2],
    magnetic: bool,
) -> Vec<Command> {
    let mut commands = Vec::new();
    for id in ids {
        let Some(item) = doc_view::parse::<ItemId>(id) else {
            continue;
        };
        let (Some(after), Some(before)) =
            (doc_view::item(echo, item), doc_view::item(committed, item))
        else {
            continue;
        };
        commands.extend(clip_edit_commands(item, before, after, magnetic));
    }
    let item_ids: Vec<ItemId> = ids.iter().filter_map(|id| doc_view::parse(id)).collect();
    commands.extend(text_style_ops::default_commands(
        committed,
        echo,
        &item_ids,
        style_lanes,
        style_colours,
    ));
    commands
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc_view::bench::Bench;
    use cutsub_doc::{Budget, History, Origin, commands, file};

    #[test]
    fn caption_typography_commit_preserves_each_cues_geometry_and_one_undo_step() {
        for font in [true, false] {
            let mut bench = Bench::new();
            let lane: LaneId = bench
                .apply(&Command::PlaceCaptions {
                    cues: ["First words", "Later words"]
                        .into_iter()
                        .enumerate()
                        .map(|(i, words)| commands::Cue {
                            start: doc_view::tick(i as f64 * 3.0),
                            len: doc_view::len(2.0),
                            words: words.into(),
                        })
                        .collect(),
                    look: model::CaptionLook {
                        offset_y: 0.35,
                        ..Default::default()
                    },
                    lane: None,
                })
                .created
                .unwrap()
                .typed()
                .unwrap();
            let ids: Vec<_> = doc_view::on_lane(bench.doc(), lane)
                .map(|(id, _)| id)
                .collect();
            let mut draft = bench.document.begin("Move and resize captions", Origin(0));
            for (i, id) in ids.iter().enumerate() {
                draft
                    .items
                    .update(*id, |item| {
                        item.picture.offset_y.value = 0.145 + i as f64 * 0.01;
                        item.picture.offset_y.keys =
                            vec![model::Key::linear(doc_view::tick(1.0), -0.2)];
                        item.picture.offset_x.value = 0.1;
                        item.picture.scale.value = 0.72;
                        item.picture.rotation.value = 7.0;
                        let title = doc_view::title_mut(item).unwrap();
                        title.max_width = 0.69 + i as f64 * 0.1;
                        title.max_height = 0.215;
                    })
                    .unwrap();
            }
            bench.document = draft.commit().unwrap().into_document();
            let before = bench.document.clone();
            let mut echo = bench.doc().clone();
            for id in &ids {
                echo.items
                    .update(*id, |item| {
                        let title = doc_view::title_mut(item).unwrap();
                        if font {
                            title.font_family = "Archivo Black".into();
                        } else {
                            title.font_size = 0.06;
                        }
                    })
                    .unwrap();
            }
            let command = Command::Batch {
                commands: inspector_edit_commands(
                    bench.doc(),
                    &echo,
                    &ids.iter().map(ToString::to_string).collect::<Vec<_>>(),
                    &[lane],
                    [false; 2],
                    false,
                ),
            };
            let mut history: History<Doc, Command, ()> =
                History::new(before.clone(), Budget::default());
            let commit = commands::run(history.current(), &command, Origin(0))
                .unwrap()
                .commit
                .unwrap();
            history
                .record(commit, cutsub_doc::Entry::new(vec![command], (), ()))
                .unwrap();
            let after = history.current().clone();
            assert_eq!(
                after.tables().items,
                echo.items,
                "typography preserves exact cue geometry, words and animation"
            );
            let defaults = doc_view::lane(after.tables(), lane)
                .unwrap()
                .captions
                .as_ref()
                .unwrap();
            if font {
                assert_eq!(defaults.title.font_family, "Archivo Black");
            } else {
                assert_eq!(defaults.title.font_size, 0.06);
            }
            assert_eq!(
                defaults.offset_y, 0.35,
                "future-caption placement is unchanged"
            );
            assert_eq!(history.undo_len(), 1);
            assert!(history.undo().unwrap().document.same_content(&before));
            assert!(!history.can_undo());
            assert!(history.redo().unwrap().document.same_content(&after));
            let reopened = file::read(file::write(history.current()).as_bytes()).unwrap();
            assert_eq!(reopened.document.tables(), after.tables());
        }
    }
}
