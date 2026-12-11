//! Shared cloud speech preferences and progress labels.
use crate::doc_view;
use crate::i18n::t;
use cutsub_doc::model::{Item, Model, SequenceId};

/// Coalesces worker bursts into one pending window callback, keeping only the newest value.
#[derive(Default)]
pub(super) struct ProgressInbox {
    state: std::sync::Mutex<(Option<cutsub_speech::capcut::Progress>, bool)>,
}
impl ProgressInbox {
    /// True only when the caller must queue a delivery; later offers replace its value.
    pub(super) fn offer(&self, progress: cutsub_speech::capcut::Progress) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.0 = Some(progress);
        if state.1 {
            false
        } else {
            state.1 = true;
            true
        }
    }
    /// Starts a delivery and lets the next burst schedule one new callback.
    pub(super) fn take(&self) -> Option<cutsub_speech::capcut::Progress> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.1 = false;
        state.0.take()
    }
}

/// The exact timeline and optional source clip a cloud result was prepared for.
#[derive(Clone)]
pub struct Snapshot {
    sequence: SequenceId,
    clips: Vec<(String, Item, Option<String>)>,
}
impl Snapshot {
    pub fn capture(doc: &Model, clip: Option<&str>) -> Option<Self> {
        clip.map_or_else(
            || Self::capture_many(doc, &[]),
            |clip| Self::capture_many(doc, &[clip]),
        )
    }

    pub fn capture_many(doc: &Model, clips: &[&str]) -> Option<Self> {
        let sequence = doc_view::showing(doc)?;
        let clips = clips
            .iter()
            .map(|id| {
                let item = doc_view::item_by(doc, id)?;
                Some((
                    (*id).to_owned(),
                    item.clone(),
                    doc_view::media_of(doc, item).map(|media| media.path.clone()),
                ))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self { sequence, clips })
    }
    pub fn is_current(&self, doc: &Model) -> bool {
        doc_view::showing(doc) == Some(self.sequence)
            && self.clips.iter().all(|(id, original, path)| {
                doc_view::item_by(doc, id).is_some_and(|item| {
                    item == original
                        && doc_view::media_of(doc, item).map(|media| &media.path) == path.as_ref()
                })
            })
    }
}

/// A missing local model has no row; it must never implicitly select cloud.
pub fn model_row(
    local_count: usize,
    local_row: usize,
    cloud: bool,
    backend: cutsub_speech::capcut::Backend,
) -> i32 {
    if cloud {
        (local_count + usize::from(backend == cutsub_speech::capcut::Backend::Pc)) as i32
    } else if local_row < local_count {
        local_row as i32
    } else {
        -1
    }
}

pub fn stage(stage: &str) -> String {
    match stage {
        "preparing" => t("capcut.preparing"),
        "uploading" => t("capcut.uploading"),
        "submitting" => t("capcut.submitting"),
        "polling" => t("capcut.waiting"),
        "downloading" => t("capcut.downloading"),
        "converting" => t("capcut.converting"),
        "completed" => t("capcut.completed"),
        _ => t("capcut.processing"),
    }
}

#[cfg(test)]
mod tests {
    use super::Snapshot;
    use crate::doc_view::{self, bench::Bench};
    use cutsub_doc::commands::{Command, Edge};
    use cutsub_doc::model::MediaKind;

    #[test]
    fn a_subtitle_progress_burst_queues_only_one_ui_callback_and_keeps_the_latest() {
        let inbox = super::ProgressInbox::default();
        let mut queued = 0;
        for completed in 0..=228 {
            for stage in ["submitting", "downloading", "converting"] {
                queued += usize::from(inbox.offer(cutsub_speech::capcut::Progress {
                    stage: stage.into(),
                    completed,
                    total: 228,
                }));
            }
        }
        assert_eq!(queued, 1, "worker progress must not flood the window queue");
        let latest = inbox.take().unwrap();
        assert_eq!(
            (latest.stage.as_str(), latest.completed, latest.total),
            ("converting", 228, 228)
        );
        assert!(inbox.take().is_none());
        assert!(inbox.offer(cutsub_speech::capcut::Progress {
            stage: "completed".into(),
            completed: 228,
            total: 228
        }));
        assert_eq!(inbox.take().unwrap().stage, "completed");
    }

    #[test]
    fn concurrent_batch_workers_share_one_pending_progress_delivery() {
        let inbox = std::sync::Arc::new(super::ProgressInbox::default());
        let queued = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..30 {
                let inbox = inbox.clone();
                let queued = &queued;
                scope.spawn(move || {
                    for completed in 0..100 {
                        if inbox.offer(cutsub_speech::capcut::Progress {
                            stage: "polling".into(),
                            completed,
                            total: 100,
                        }) {
                            queued.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        }
                    }
                });
            }
        });
        assert_eq!(queued.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(inbox.take().is_some());
    }

    #[test]
    fn capcut_is_not_selected_implicitly_when_no_local_model_is_installed() {
        use cutsub_speech::capcut::Backend;
        assert_eq!(super::model_row(0, 0, false, Backend::Web), -1);
        assert_eq!(super::model_row(0, 0, true, Backend::Web), 0);
        assert_eq!(super::model_row(2, 1, false, Backend::Web), 1);
        assert_eq!(super::model_row(2, 0, true, Backend::Pc), 3);
    }

    #[test]
    fn capcut_result_requires_the_original_timeline_even_with_an_unchanged_clip() {
        let mut bench = Bench::new();
        let media = bench.add_media("voice.wav", MediaKind::Audio, 10.0);
        let clip = bench.add_clip(media, bench.main_lane(), 0.0).to_string();
        let stt = Snapshot::capture(bench.doc(), Some(&clip)).unwrap();
        let narration = Snapshot::capture(bench.doc(), None).unwrap();
        assert!(stt.is_current(bench.doc()));
        assert!(narration.is_current(bench.doc()));
        let second = bench
            .apply(&Command::AddTimeline)
            .created
            .unwrap()
            .typed()
            .unwrap();
        bench.apply(&Command::SelectTimeline { sequence: second });
        assert!(!stt.is_current(bench.doc()));
        assert!(!narration.is_current(bench.doc()));
    }

    #[test]
    fn capcut_result_rejects_a_trimmed_or_deleted_source_clip() {
        let mut bench = Bench::new();
        let media = bench.add_media("voice.wav", MediaKind::Audio, 10.0);
        let clip = bench.add_clip(media, bench.main_lane(), 0.0);
        let snapshot = Snapshot::capture(bench.doc(), Some(&clip.to_string())).unwrap();
        bench.apply(&Command::TrimClip {
            item: clip,
            edge: Edge::Tail,
            delta: doc_view::dur(-1.0),
            ripple: false,
        });
        assert!(!snapshot.is_current(bench.doc()));
        bench.apply(&Command::RemoveClips {
            items: vec![clip],
            ripple: false,
        });
        assert!(!snapshot.is_current(bench.doc()));
    }
}
