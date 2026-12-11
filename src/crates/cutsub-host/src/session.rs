// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The engine-owned editing session.
//!
//! Open a project folder and the engine holds the edit: a
//! [`Document`] of the [`Model`], and the [`History`] of how it got there.
//! Every edit is a [`Command`], made as one transaction
//! ([`cutsub_doc::commands::run`]) and recorded as one step of undo. The
//! window never keeps a model of its own: it draws the snapshot
//! [`Session::document`] hands it, which costs one pointer to copy.
//!
//! # The project folder
//!
//! A project is a folder holding two files:
//!
//! - **`cutsub.json`**, the manifest: the project's name and the frame its
//!   first timeline starts with. It is what the recents list and the
//!   launch screen read, and it is written when the project is made and
//!   again whenever the name changes.
//! - **`project.cutsub`**, the document, in cutsub-doc's file format
//!   ([`cutsub_doc::file`]), saved through [`cutsub_doc::save`]: written
//!   whole beside the old one, flushed, read back, the old save kept as
//!   `.prev`, then swapped in. A folder with a manifest and no document is
//!   a project made moments ago, and opens as one empty timeline in the
//!   manifest's frame.
//!
//! Earlier project formats are refused without rewriting their files.
//!
//! # Gestures
//!
//! A knob dragged through a hundred values is one undo step. Each command
//! of the drag is applied with [`Session::apply_within`] naming the
//! gesture; the history joins each to the step before while the name and
//! its generation are the same, and [`Session::end_gesture`] starts a new
//! generation, so the next drag of the same knob is a step of its own.

use std::path::{Path, PathBuf};
use std::time::Duration;

use cutsub_doc::commands::{self, Applied, Command};
use cutsub_doc::file::Note;
use std::num::NonZeroU32;

use cutsub_doc::model::{Color, ColorSpace, Frame, ItemId, Model, ModelChanges, SequenceId};
use cutsub_doc::{Budget, Document, Entry, History, Origin};

use crate::projects;

/// The name of the document's file in a project folder.
pub const DOCUMENT: &str = "project.cutsub";

/// How long one gesture may go on and still be one step: a drag held for
/// longer than this is two steps. Long enough for any drag a person makes.
const GESTURE_SPAN: Duration = Duration::from_secs(600);

/// Who writes the edits of this process: the window and the API alike.
const ORIGIN: Origin = Origin(0);

/// What the person selected, as the history keeps it beside each step and
/// gives back on undo and redo.
pub type Selection = Vec<ItemId>;

/// What joins a command to the step before it: the gesture's name and its
/// generation.
type GestureKey = (String, u64);

/// The settings a project's manifest holds: what is not the document.
#[derive(Clone, PartialEq, Debug)]
pub struct ProjectSettings {
    /// The project's name, as the title bar and the recents list show it.
    pub name: String,
    /// The frame a project with no document yet starts its first timeline
    /// in. A document that opens brings each timeline's own frame, and
    /// those are what draws.
    pub frame: Frame,
}

/// What every edit, undo and redo returns: what the edit made, what
/// changed, and whether there is now something to undo or redo, so the
/// window's affordances are never guessing.
#[derive(Clone, Debug)]
pub struct Change {
    /// What the command made and what it would select. On undo and redo,
    /// `selection` is the selection that comes back with the step and
    /// `created` is none.
    pub applied: Applied,
    /// What changed between the document before and the one now current:
    /// what to draw and compile again. `None` when nothing changed.
    pub changes: Option<ModelChanges>,
    /// Whether there is something to undo.
    pub can_undo: bool,
    /// Whether there is something to redo.
    pub can_redo: bool,
}

/// A save captured on the thread that owns the session, to be written on
/// any thread with [`write_save`]: the folder, the name for the manifest,
/// the document as it stood, and its place in this process's write order.
#[derive(Clone, Debug)]
pub struct PendingSave {
    /// The project folder.
    pub folder: PathBuf,
    /// The project's name, for the manifest.
    pub name: String,
    /// The frame the manifest records, the showing timeline's.
    pub frame: Frame,
    /// The document to write.
    pub document: Document<Model>,
    /// Where this save stands in this process's write order: an older
    /// snapshot that reaches the disk after a newer one is skipped.
    pub ticket: projects::Ticket,
}

/// One open project: its folder, its settings, its document and its undo
/// history.
pub struct Session {
    /// The project folder.
    path: String,
    /// The manifest's settings; the name may change under a save.
    settings: ProjectSettings,
    /// The document and its steps.
    history: History<Model, Command, Selection, GestureKey>,
    /// What the open set aside or put right, for the window to say.
    notes: Vec<Note>,
    /// The links to retired effects the open rewrote, old package and new.
    upgraded: Vec<(String, String)>,
    /// What the window has selected, kept with the next step.
    selection: Selection,
    /// The generation of every gesture; [`Session::end_gesture`] moves it
    /// on.
    gesture: u64,
}

impl Session {
    /// Opens a project folder as the editing session.
    ///
    /// A folder with a manifest and no document opens as an empty
    /// project: one timeline in `settings.frame`, one Video lane. A document
    /// that is there opens through [`cutsub_doc::save::open`] (a save left
    /// waiting beside it is taken up first); what it sets aside or puts
    /// right is in [`Session::notes`]. A document that cannot be read or an
    /// unsupported earlier project is an error: answering with an empty
    /// project would let the next save replace the edit.
    pub fn open(path: &str, settings: ProjectSettings) -> Result<Session, String> {
        let root = Path::new(path);
        let file = document_path(root);
        let (document, notes) = if file.is_file() || cutsub_doc::save::pending(&file).is_some() {
            // The file as this open found it, kept before any save of this
            // run can replace it.
            if file.is_file()
                && let Err(error) = projects::copy_atomic(&file, &opened_copy_path(root))
            {
                log::warn!(
                    "project: keeping a copy of the document as opened failed: {error}; it opens all the same"
                );
            }
            let opened = cutsub_doc::save::open(&file).map_err(|error| error.to_string())?;
            (opened.document, opened.notes)
        } else {
            if projects::has_edit_files(root)? {
                return Err(format!(
                    "{path} has an unsupported edit or recovery file; its files were left as they were"
                ));
            }
            match projects::read_document(path)? {
                Some(manifest) if !projects::is_settings_only(&manifest) => {
                    return Err(format!(
                        "{path} has an unsupported project manifest; its files were left as they were"
                    ));
                }
                // A manifest and no document: a project made moments ago.
                Some(_) | None => (fresh(&settings.frame)?, Vec::new()),
            }
        };
        if !notes.is_empty() {
            log::warn!(
                "project: opened with {} parts set aside or put right, kept in the file",
                notes.len()
            );
            for note in &notes {
                log::warn!("project: {note}");
            }
        }
        let (document, upgraded) = upgrade_links(document);
        let document = commands::normalize_tracks(&document).map_err(|error| error.to_string())?;
        Ok(Session {
            path: path.to_owned(),
            settings,
            history: History::new(document, Budget::default()),
            notes,
            upgraded,
            selection: Vec::new(),
            gesture: 0,
        })
    }

    /// Opens the project a [`projects::ProjectInfo`] describes.
    pub fn open_info(info: &projects::ProjectInfo) -> Result<Session, String> {
        Session::open(&info.path, settings_of(info)?)
    }

    /// What this open set aside or put right, in plain words: parts a later
    /// build wrote, parts a damaged file broke, a save that had been left
    /// waiting. Empty for most documents.
    pub fn notes(&self) -> &[Note] {
        &self.notes
    }

    /// The links to retired effects this open read as links to the
    /// effects that stand in for them, old package and new. Empty when the
    /// document named none; the change is the document's once it is saved.
    pub fn upgraded(&self) -> &[(String, String)] {
        &self.upgraded
    }

    /// The project folder.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The project's name.
    pub fn name(&self) -> &str {
        &self.settings.name
    }

    /// The sequence showing, if the document has one.
    pub fn showing(&self) -> Option<SequenceId> {
        self.history.current().view.showing
    }

    /// The frame of the sequence showing: what the monitor and an export
    /// draw. The manifest's when the document has no sequence.
    pub fn frame(&self) -> Frame {
        let document = self.history.current();
        document
            .view
            .showing
            .and_then(|showing| document.sequences.get(showing))
            .map_or_else(
                || self.settings.frame.clone(),
                |sequence| sequence.frame.clone(),
            )
    }

    /// The document as it stands: a snapshot, one pointer to copy, that
    /// later edits never change.
    pub fn document(&self) -> Document<Model> {
        self.history.current().clone()
    }

    /// Whether there is something to undo.
    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    /// Whether there is something to redo.
    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    /// The label of the step undo would take back, for the menu.
    pub fn undo_label(&self) -> Option<&str> {
        self.history.next_undo().map(|step| step.label())
    }

    /// The label of the step redo would make again.
    pub fn redo_label(&self) -> Option<&str> {
        self.history.next_redo().map(|step| step.label())
    }

    /// Tells the session what is selected, so that the next step keeps it
    /// and undo gives it back.
    pub fn set_selection(&mut self, items: Selection) {
        self.selection = items;
    }

    /// Applies one command as a step of its own.
    ///
    /// A command that changes nothing makes no step and answers with
    /// `changes: None`. A command the model's rules refuse leaves the
    /// document as it was and answers with why, in plain words.
    pub fn apply(&mut self, command: &Command) -> Result<Change, String> {
        self.apply_within(None, command)
    }

    /// Applies one command as a move of `gesture`: while the name is the
    /// same and [`Session::end_gesture`] has not been called, each command
    /// is joined to the step before, so a drag is one undo step. `None` is
    /// a step of its own.
    pub fn apply_within(
        &mut self,
        gesture: Option<&str>,
        command: &Command,
    ) -> Result<Change, String> {
        let outcome = commands::run(self.history.current(), command, ORIGIN)
            .map_err(|error| error.to_string())?;
        let Some(commit) = outcome.commit else {
            return Ok(self.change(outcome.applied, None));
        };
        let changes = commit.changes().clone();
        let after = outcome
            .applied
            .selection
            .clone()
            .unwrap_or_else(|| self.selection.clone());
        let mut entry = Entry::new(vec![command.clone()], self.selection.clone(), after.clone());
        if let Some(name) = gesture {
            entry = entry.coalescing((name.to_owned(), self.gesture), GESTURE_SPAN);
        }
        self.history
            .record(commit, entry)
            .map_err(|error| error.to_string())?;
        self.selection = after;
        Ok(self.change(outcome.applied, Some(changes)))
    }

    fn change(&self, applied: Applied, changes: Option<ModelChanges>) -> Change {
        Change {
            applied,
            changes,
            can_undo: self.history.can_undo(),
            can_redo: self.history.can_redo(),
        }
    }

    fn restored(&mut self, restored: cutsub_doc::Restored<Model, Selection>) -> Change {
        self.selection.clone_from(&restored.selection);
        let applied = Applied {
            selection: Some(restored.selection),
            ..Applied::default()
        };
        self.change(applied, Some(restored.changes))
    }

    /// Ends the gesture in progress: the next command naming it starts a
    /// new undo step.
    pub fn end_gesture(&mut self) {
        self.gesture = self.gesture.wrapping_add(1);
    }

    /// Steps the history back one step. `None` when there is nothing to
    /// undo.
    pub fn undo(&mut self) -> Option<Change> {
        let restored = self.history.undo()?;
        Some(self.restored(restored))
    }

    /// Steps the history forward one step. `None` when there is nothing to
    /// redo.
    pub fn redo(&mut self) -> Option<Change> {
        let restored = self.history.redo()?;
        Some(self.restored(restored))
    }

    /// Takes a new name, if there is one, and captures what a save must
    /// write. The disk write is [`write_save`]'s, so it can happen off the
    /// thread that owns the session; [`Session::save`] does both.
    pub fn prepare_save(&mut self, name: Option<&str>) -> PendingSave {
        if let Some(name) = name {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                self.settings.name = trimmed.to_owned();
            }
        }
        PendingSave {
            folder: PathBuf::from(&self.path),
            name: self.settings.name.clone(),
            frame: self.frame(),
            document: self.document(),
            ticket: projects::ticket(),
        }
    }

    /// Writes the document, and the manifest with the name, to the project
    /// folder.
    pub fn save(&mut self, name: Option<&str>) -> Result<(), String> {
        let pending = self.prepare_save(name);
        write_save(&pending)
    }

    /// The sequence showing, flattened into what the renderer draws: what
    /// export and the monitor consume. See [`cutsub_export::flatten`].
    pub fn flattened_clips(&self) -> Vec<cutsub_export::ExportClip> {
        let document = self.history.current();
        match document.view.showing {
            Some(sequence) => {
                cutsub_export::flatten::clips(document, sequence, Some(Path::new(&self.path)))
            }
            None => Vec::new(),
        }
    }
}

/// Writes a save captured by [`Session::prepare_save`]: the document
/// through [`cutsub_doc::save::save_document`], then the manifest. A
/// snapshot older than one already written is skipped.
pub fn write_save(pending: &PendingSave) -> Result<(), String> {
    projects::save_document_ordered(
        &pending.folder,
        &document_path(&pending.folder),
        &pending.name,
        &pending.frame,
        &pending.document,
        pending.ticket,
    )
    .map(|_| ())
}

/// Where the copy of the document as it was last opened is kept, beside
/// it: what the person can go back to whatever this run's saves did.
pub fn opened_copy_path(root: &Path) -> PathBuf {
    root.join("project.opened.cutsub")
}

/// The settings a recents entry or a manifest gives.
pub fn settings_of(info: &projects::ProjectInfo) -> Result<ProjectSettings, String> {
    let rate = cutsub_doc::Rate::new(
        u32::try_from(info.rate_num).unwrap_or(0),
        u32::try_from(info.rate_den).unwrap_or(0),
    )
    .map_err(|error| format!("{} has no frame rate it can play at: {error}", info.path))?;
    let (Some(width), Some(height)) = (NonZeroU32::new(info.width), NonZeroU32::new(info.height))
    else {
        return Err(format!("{} has a frame with no size", info.path));
    };
    let [r, g, b, a] = info.canvas;
    Ok(ProjectSettings {
        name: info.name.clone(),
        frame: Frame {
            width,
            height,
            rate,
            canvas: Color { r, g, b, a },
            color: ColorSpace::Sdr,
        },
    })
}

/// The document of a project with none yet: one timeline in `frame`,
/// with its lanes, showing.
fn fresh(frame: &Frame) -> Result<Document<Model>, String> {
    let empty = Document::<Model>::new();
    let made =
        commands::run(&empty, &Command::AddTimeline, ORIGIN).map_err(|error| error.to_string())?;
    let mut document = made.commit.map_or(empty, |commit| commit.into_document());
    if let Some(sequence) = document.view.showing {
        let framed = commands::run(
            &document,
            &Command::SetTimelineVideo {
                sequence,
                frame: frame.clone(),
            },
            ORIGIN,
        )
        .map_err(|error| error.to_string())?;
        if let Some(commit) = framed.commit {
            document = commit.into_document();
        }
    }
    Ok(document)
}

/// The document with every link to a retired effect read as a link to the
/// effect that stands in for it (its `[[replaces]]`), knobs carried over,
/// and the pairs of package ids that changed, each once. Made as the
/// document's starting point, not as a step of undo; a rewrite the
/// model's rules refuse is left out and the document opens as it was.
pub(crate) fn upgrade_links(document: Document<Model>) -> (Document<Model>, Vec<(String, String)>) {
    use cutsub_doc::model::{Content, Effect};
    let catalogue = cutsub_effects::Catalogue::builtin();
    let mut upgraded: Vec<(String, String)> = Vec::new();
    let mut upgrade = |effect: &mut Effect| -> bool {
        // Keys travel at their ticks, written as numbers and read back.
        let mut link = cutsub_export::flatten::link_of(effect, |at| at.get() as f64);
        let old = link.id.clone();
        if !catalogue.upgrade(&mut link) {
            return false;
        }
        if old != link.id && !upgraded.contains(&(old.clone(), link.id.clone())) {
            upgraded.push((old, link.id.clone()));
        }
        effect.package = link.id;
        effect.enabled = link.enabled;
        effect.params = link
            .params
            .iter()
            .map(|(name, value)| (name.clone(), cutsub_doc::model::Param::fixed(Some(*value))))
            .collect();
        for (name, keys) in link.keys {
            let param = effect
                .params
                .entry(name)
                .or_insert_with(|| cutsub_doc::model::Param::fixed(None));
            param.keys = keys
                .into_iter()
                .map(|key| cutsub_doc::model::Key {
                    at: cutsub_doc::Tick::new(key.at.round() as i64),
                    value: key.value,
                    ease: cutsub_doc::model::Ease::Bezier {
                        x1: key.ease.x1,
                        y1: key.ease.y1,
                        x2: key.ease.x2,
                        y2: key.ease.y2,
                    },
                })
                .collect();
        }
        true
    };
    let mut changed = Vec::new();
    for (id, item) in document.items.iter() {
        let mut item = item.as_ref().clone();
        let mut any = false;
        let chains = item.effects.iter_mut().chain(item.filters.iter_mut());
        for effect in chains.filter_map(cutsub_doc::model::Entry::known_mut) {
            any |= upgrade(effect);
        }
        if let Content::Transition(effect) = &mut item.content {
            any |= upgrade(effect);
        }
        if let Some(cut_in) = &mut item.cut_in {
            any |= upgrade(&mut cut_in.effect);
        }
        if any {
            changed.push((id, item));
        }
    }
    if changed.is_empty() {
        return (document, upgraded);
    }
    let mut draft = document.begin("Upgrade effects", ORIGIN);
    for (id, item) in changed {
        if draft.items.replace(id, item).is_err() {
            return (document, Vec::new());
        }
    }
    match draft.commit() {
        Ok(commit) => (commit.into_document(), upgraded),
        Err(error) => {
            log::warn!(
                "project: the retired effects could not be read as their stand-ins: {error}"
            );
            (document, Vec::new())
        }
    }
}

/// The document's file in the project folder `root`.
pub fn document_path(root: &Path) -> PathBuf {
    root.join(DOCUMENT)
}

/// The document of the project folder `root`, read for a look and not
/// for editing (the launch screen's poster and length): `None` when the
/// folder has no document yet. Nothing is written, a save left waiting
/// included.
pub fn read_document(root: &Path) -> Result<Option<Document<Model>>, String> {
    let file = document_path(root);
    let bytes = match std::fs::read(&file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("could not read {}: {error}", file.display())),
    };
    cutsub_doc::file::read(&bytes)
        .map(|opened| Some(opened.document))
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cutsub_doc::commands::LaneFlag;

    fn made(scratch: &Path) -> projects::ProjectInfo {
        projects::create(
            &scratch.to_string_lossy(),
            "Fresh",
            1280,
            720,
            25,
            1,
            [0, 0, 0, 255],
        )
        .expect("creates")
    }

    fn a_lane(session: &Session) -> cutsub_doc::model::LaneId {
        let document = session.document();
        let showing = session.showing().expect("a timeline shows");
        let lane = document.lanes.index().of(showing).next();
        lane.expect("a lane").0
    }

    #[test]
    fn a_fresh_project_opens_as_one_timeline_in_its_frame_and_saves_and_reopens() {
        let scratch = tempfile::tempdir().expect("scratch");
        let info = made(scratch.path());
        let mut session = Session::open_info(&info).expect("opens the manifest alone");
        assert!(!session.can_undo());
        assert_eq!(session.frame().width.get(), 1280);
        assert_eq!(session.frame().rate.num(), 25);
        assert_eq!(session.document().lanes.len(), 1);
        assert_eq!(
            session.document().lanes.get(a_lane(&session)).unwrap().kind,
            cutsub_doc::model::LaneKind::Video
        );
        let change = session
            .apply(&Command::AddTrack { bottom: false })
            .expect("adds a lane");
        assert!(change.can_undo && change.changes.is_some());
        assert!(change.applied.created.is_some());
        session.save(Some("Renamed")).expect("saves");
        assert!(document_path(Path::new(&info.path)).is_file());

        let reopened = Session::open_info(&projects::open(&info.path).expect("reads the manifest"))
            .expect("reopens");
        assert_eq!(reopened.name(), "Renamed", "the manifest took the new name");
        assert!(reopened.notes().is_empty());
        let stored = read_document(Path::new(&info.path)).unwrap().unwrap();
        assert!(
            stored.same_content(&session.document()),
            "saving preserves the captured edit"
        );
        let organized = commands::normalize_tracks(&session.document()).unwrap();
        assert!(reopened.document().same_content(&organized));
        assert_eq!(
            reopened.document().lanes.len(),
            1,
            "opening removes the unused extra row"
        );
        assert!(
            !reopened.can_undo(),
            "history is the session's, not the file's"
        );
    }

    #[test]
    fn keeping_the_opened_document_does_not_overwrite_a_hard_link_target() {
        let scratch = tempfile::tempdir().expect("scratch");
        let info = made(scratch.path());
        let mut session = Session::open_info(&info).expect("opens new project");
        session.save(None).expect("saves document");
        drop(session);

        let target = scratch.path().join("outside.txt");
        std::fs::write(&target, b"keep me").expect("outside file");
        let backup = opened_copy_path(Path::new(&info.path));
        std::fs::hard_link(&target, &backup).expect("backup hard link");

        let _reopened = Session::open_info(&info).expect("reopens");
        assert_eq!(std::fs::read(&target).expect("outside file"), b"keep me");
        assert_eq!(
            std::fs::read(&backup).expect("opened backup"),
            std::fs::read(document_path(Path::new(&info.path))).expect("document")
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_opened_document_copy_keeps_private_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let scratch = tempfile::tempdir().expect("scratch");
        let info = made(scratch.path());
        let root = Path::new(&info.path);
        let mut session = Session::open_info(&info).expect("opens new project");
        session.save(None).expect("saves document");
        drop(session);
        std::fs::set_permissions(document_path(root), std::fs::Permissions::from_mode(0o600))
            .expect("private source");

        let _reopened = Session::open_info(&info).expect("reopens");
        assert_eq!(
            std::fs::metadata(opened_copy_path(root))
                .expect("backup metadata")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    #[test]
    fn keeping_the_opened_document_does_not_follow_a_symlink() {
        let scratch = tempfile::tempdir().expect("scratch");
        let info = made(scratch.path());
        let mut session = Session::open_info(&info).expect("opens new project");
        session.save(None).expect("saves document");
        drop(session);

        let target = scratch.path().join("outside.txt");
        std::fs::write(&target, b"keep me").expect("target");
        let backup = opened_copy_path(Path::new(&info.path));
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&target, &backup);
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(&target, &backup);
        if let Err(error) = linked {
            if error.raw_os_error() == Some(1314)
                || matches!(
                    error.kind(),
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::Unsupported
                )
            {
                eprintln!("UNVERIFIED symlink test (fixture unavailable): {error}");
                return;
            }
            panic!("create symlink: {error}");
        }

        let _reopened = Session::open_info(&info).expect("reopens");
        assert_eq!(
            std::fs::read(&target).expect("target unchanged"),
            b"keep me"
        );
        assert!(
            !std::fs::symlink_metadata(&backup)
                .expect("backup file")
                .file_type()
                .is_symlink(),
            "the backup replaces the symlink itself"
        );
    }

    #[test]
    fn a_current_waiting_document_is_adopted_and_keeps_the_previous_edit() {
        let scratch = tempfile::tempdir().expect("scratch");
        let info = made(scratch.path());
        let root = Path::new(&info.path);
        let mut session = Session::open_info(&info).expect("opens new project");
        session.save(None).expect("saves original document");
        let before = std::fs::read(root.join(DOCUMENT)).expect("original bytes");
        let sequence = session.showing().expect("a timeline");
        session
            .apply(&Command::RenameTimeline {
                sequence,
                name: "Waiting edit".into(),
            })
            .expect("changes the edit");
        let waiting = session.document();
        std::fs::write(
            root.join("project.cutsub.new"),
            cutsub_doc::file::write(&waiting),
        )
        .expect("leaves a checked save waiting");

        let reopened = Session::open_info(&info).expect("adopts the waiting save");

        assert!(reopened.document().same_content(&waiting));
        assert_eq!(
            std::fs::read(root.join("project.cutsub.prev")).unwrap(),
            before
        );
        assert!(!root.join("project.cutsub.new").exists());
    }

    #[test]
    fn legacy_document_filenames_are_rejected_without_rewriting_the_folder() {
        for suffix in ["", ".new", ".prev", ".saving-123"] {
            let scratch = tempfile::tempdir().expect("scratch");
            let info = made(scratch.path());
            let root = Path::new(&info.path);
            let mut original = Session::open_info(&info).unwrap();
            let sequence = original.showing().unwrap();
            original
                .apply(&Command::RenameTimeline {
                    sequence,
                    name: "Kept edit".into(),
                })
                .unwrap();
            let expected = original.document();
            let legacy = root.join(format!("project.concat{suffix}"));
            let text = cutsub_doc::file::write(&expected);
            std::fs::write(&legacy, &text).unwrap();
            let before: std::collections::BTreeSet<_> = std::fs::read_dir(root)
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();

            assert!(Session::open_info(&info).is_err(), "project.concat{suffix}");
            assert_eq!(std::fs::read_to_string(&legacy).unwrap(), text);
            let after: std::collections::BTreeSet<_> = std::fs::read_dir(root)
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            assert_eq!(after, before, "an unsupported edit must not be rewritten");
            assert!(!root.join(DOCUMENT).exists());
        }
    }

    #[test]
    fn concat_effect_links_are_left_unchanged() {
        use cutsub_doc::model::{Content, Ease, Effect, Entry, Item, Key, Param, Raw};
        use cutsub_doc::{Tick, TickLen};

        let scratch = tempfile::tempdir().unwrap();
        let session = Session::open_info(&made(scratch.path())).unwrap();
        let mut draft = session.document().begin("Legacy effect", Origin(0));
        let mut effect = Effect::new(draft.mint().unwrap(), "concat.glow");
        effect.enabled = false;
        effect.params.insert(
            "amount".into(),
            Param {
                value: None,
                keys: vec![Key {
                    at: Tick::new(5),
                    value: 35.0,
                    ease: Ease::Unknown(Raw::from("\"future-easing\"")),
                }],
            },
        );
        let expected = effect.clone();
        let item_id = draft.mint().unwrap();
        let mut item = Item::new(
            a_lane(&session),
            Tick::ZERO,
            TickLen::new(50).unwrap(),
            Content::Layer,
        );
        item.effects.push(Entry::Known(effect));
        draft.items.insert(item_id, item).unwrap();
        let document = draft.commit().unwrap().into_document();

        let (upgraded, renamed) = upgrade_links(document);
        let item = upgraded.items.get(item_id).unwrap();
        assert_eq!(item.effects[0].known().unwrap(), &expected);
        assert!(renamed.is_empty());
        let (again, renamed) = upgrade_links(upgraded.clone());
        assert!(again.same_content(&upgraded));
        assert!(renamed.is_empty());
    }

    #[test]
    fn legacy_mixed_tracks_open_separately_without_changing_clip_clocks_or_the_saved_file() {
        use cutsub_doc::model::{
            Content, Item, LaneKind, Media, MediaCut, MediaKind, ShapeStyle, Title,
        };
        use cutsub_doc::{Tick, TickLen};
        let scratch = tempfile::tempdir().unwrap();
        let info = made(scratch.path());
        let session = Session::open_info(&info).unwrap();
        let lane = a_lane(&session);
        let document = session.document();
        let mut draft = document.begin("Legacy mixed fixture", Origin(0));
        draft
            .lanes
            .update(lane, |row| {
                row.kind = LaneKind::Legacy;
                row.visible = false;
                row.muted = true;
            })
            .unwrap();
        let media = draft.mint().unwrap();
        draft
            .media
            .insert(
                media,
                Media {
                    kind: MediaKind::Image,
                    ..Media::default()
                },
            )
            .unwrap();
        let mut clips = Vec::new();
        for (n, content) in [
            Content::Media(MediaCut::whole(media)),
            Content::SoundLayer,
            Content::Title(Title::default()),
            Content::Shape(ShapeStyle::default()),
        ]
        .into_iter()
        .enumerate()
        {
            let id = draft.mint().unwrap();
            let item = Item::new(
                lane,
                Tick::new(n as i64 * 100),
                TickLen::new(50).unwrap(),
                content,
            );
            draft.items.insert(id, item.clone()).unwrap();
            clips.push((id, item));
        }
        let legacy = draft.commit().unwrap().into_document();
        let bytes = cutsub_doc::file::write(&legacy);
        let file = document_path(Path::new(&info.path));
        std::fs::write(&file, &bytes).unwrap();
        let mut opened = Session::open_info(&info).unwrap();
        let after = opened.document();
        let order: Vec<_> = after
            .lanes
            .index()
            .of(after.view.showing.unwrap())
            .map(|(id, _)| after.lanes.get(id).unwrap().kind.clone())
            .collect();
        assert_eq!(
            order,
            [
                LaneKind::Audio,
                LaneKind::Video,
                LaneKind::Text,
                LaneKind::Overlay
            ]
        );
        for (id, before) in &clips {
            let item = after.items.get(*id).unwrap();
            let mut expected = before.clone();
            expected.lane = item.lane;
            assert_eq!(**item, expected);
            let row = after.lanes.get(item.lane).unwrap();
            assert!(row.muted && !row.visible);
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap(), bytes);
        assert!(!opened.can_undo());
        assert!(
            commands::normalize_tracks(&after)
                .unwrap()
                .same_content(&after)
        );
        opened.save(None).unwrap();
        let again = Session::open_info(&info).unwrap();
        assert!(again.document().same_content(&after));
    }

    #[test]
    fn undo_and_redo_step_through_edits_and_say_what_changed() {
        let scratch = tempfile::tempdir().expect("scratch");
        let mut session = Session::open_info(&made(scratch.path())).expect("opens");
        let before = session.document();
        session
            .apply(&Command::AddTrack { bottom: true })
            .expect("adds");
        let undone = session.undo().expect("undoes");
        assert!(!undone.can_undo && undone.can_redo);
        assert!(session.document().same_content(&before));
        let redone = session.redo().expect("redoes");
        assert!(redone.can_undo && !redone.can_redo);
        assert!(session.undo().is_some() && session.undo().is_none());
    }

    #[test]
    fn a_gesture_is_one_step_until_it_ends() {
        let scratch = tempfile::tempdir().expect("scratch");
        let mut session = Session::open_info(&made(scratch.path())).expect("opens");
        let lane = a_lane(&session);
        for value in [true, false, true] {
            session
                .apply_within(
                    Some("mute"),
                    &Command::SetTrackFlag {
                        lane,
                        flag: LaneFlag::Muted,
                        value,
                    },
                )
                .expect("mutes");
        }
        session.end_gesture();
        session
            .apply_within(
                Some("mute"),
                &Command::SetTrackFlag {
                    lane,
                    flag: LaneFlag::Muted,
                    value: false,
                },
            )
            .expect("unmutes");
        assert!(session.undo().is_some(), "the second gesture");
        assert!(session.undo().is_some(), "the first, whole");
        assert!(session.undo().is_none());
    }

    #[test]
    fn a_command_that_changes_nothing_is_no_step() {
        let scratch = tempfile::tempdir().expect("scratch");
        let mut session = Session::open_info(&made(scratch.path())).expect("opens");
        let lane = a_lane(&session);
        let change = session
            .apply(&Command::SetTrackFlag {
                lane,
                flag: LaneFlag::Visible,
                value: true,
            })
            .expect("applies");
        assert!(change.changes.is_none() && !change.can_undo);
    }

    #[test]
    fn a_damaged_document_is_refused_rather_than_replaced() {
        let scratch = tempfile::tempdir().expect("scratch");
        let info = made(scratch.path());
        let file = document_path(Path::new(&info.path));
        std::fs::write(&file, br#"{"cutsub-project":1,"items":{"#).expect("writes");
        assert!(Session::open_info(&info).is_err());
        assert_eq!(
            std::fs::read(&file).expect("reads"),
            br#"{"cutsub-project":1,"items":{"#
        );
    }
}
