use std::time::Instant;

/// The identity of a preview scene.  Pixel-generation counters are not part
/// of this key: geometry edits can leave generated pixels unchanged.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FrameIdentity {
    pub project_epoch: u64,
    pub document_revision: u64,
    pub time: f64,
    pub output_size: (u32, u32),
    pub preview_size: (u32, u32),
}

/// Facts known about the frame that was assigned to the monitor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FrameObservation {
    pub identity: FrameIdentity,
    pub assigned: bool,
    pub exact: bool,
    pub moving: bool,
    pub nearest: bool,
    pub echo: bool,
    pub visible_titles_ready: bool,
}

/// A UI-only tag carried with a monitor request and its result.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FrameTag {
    pub token: u64,
    pub request: u64,
    pub observation: FrameObservation,
}

/// Whether an assigned frame is eligible to finish a release measurement.
pub(crate) fn qualifies(release: &FrameIdentity, observed: &FrameObservation) -> bool {
    release == &observed.identity
        && observed.assigned
        && observed.exact
        && !observed.moving
        && !observed.nearest
        && !observed.echo
        && observed.visible_titles_ready
}

#[derive(Clone, Debug)]
struct Pending {
    token: u64,
    before: FrameIdentity,
    expected: Option<FrameIdentity>,
    primary: String,
    started: Instant,
    changed: bool,
}

#[derive(Clone, Copy, Debug)]
struct Candidate {
    tag: FrameTag,
    publish_us: u128,
}

/// Bounded state for one release and one published/drawing scene candidate.
/// It is deliberately independent of Studio and can be shared with a
/// renderer notifier without borrowing the UI state.
pub(crate) struct Measurement {
    pub(crate) enabled: bool,
    supported: bool,
    token: u64,
    request: u64,
    pending: Option<Pending>,
    published: Option<Candidate>,
    drawing: Option<Candidate>,
}

impl Default for Measurement {
    fn default() -> Self {
        Self {
            enabled: false,
            supported: false,
            token: 0,
            request: 0,
            pending: None,
            published: None,
            drawing: None,
        }
    }
}

impl Measurement {
    /// Whether a release still awaits its qualifying rendered scene.
    #[cfg(test)]
    pub(crate) fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Opt-in through the existing measurement environment switch.
    pub(crate) fn new() -> Self {
        let mut measurement = Self::default();
        measurement.enabled = std::env::var_os("CUTSUB_MEASURE_CALLBACKS").is_some();
        measurement
    }

    /// Records whether the rendering notifier could be installed.
    pub(crate) fn installed(&mut self, supported: bool) {
        self.supported = supported;
        if self.enabled {
            log::info!("measure: release notifier supported={supported}");
        }
        if !supported {
            self.terminate("unsupported-renderer");
        }
    }

    /// Starts a release. A second release supersedes any unresolved one.
    pub(crate) fn begin(&mut self, before: FrameIdentity, primary: String, started: Instant) {
        if !self.enabled {
            return;
        }
        if !self.supported {
            log::info!(
                "measure: release terminal reason=unsupported changed=unknown primary={primary}"
            );
            return;
        }
        if self.pending.is_some() {
            self.terminate("superseded");
        }
        self.token = self.token.saturating_add(1);
        self.published = None;
        self.drawing = None;
        self.pending = Some(Pending {
            token: self.token,
            before,
            expected: None,
            primary,
            started,
            changed: false,
        });
        let primary = self
            .pending
            .as_ref()
            .map(|pending| pending.primary.clone())
            .unwrap_or_default();
        log::info!(
            "measure: release phase=start token={} epoch={} revision={} time={} output={}x{} preview={}x{} primary={}",
            self.token,
            before.project_epoch,
            before.document_revision,
            before.time,
            before.output_size.0,
            before.output_size.1,
            before.preview_size.0,
            before.preview_size.1,
            primary,
        );
    }

    /// Stores the post-commit identity. Requests made during the callback
    /// retain the token but cannot qualify until this is present.
    pub(crate) fn finalize(&mut self, expected: FrameIdentity) {
        let Some(pending) = self.pending.as_mut() else {
            return;
        };
        pending.changed = expected.document_revision != pending.before.document_revision;
        pending.expected = Some(expected);
        log::info!(
            "measure: release phase=finalized token={} class={} epoch={} revision={} time={} output={}x{} preview={}x{} primary={}",
            pending.token,
            if pending.changed { "changed" } else { "no-op" },
            expected.project_epoch,
            expected.document_revision,
            expected.time,
            expected.output_size.0,
            expected.output_size.1,
            expected.preview_size.0,
            expected.preview_size.1,
            pending.primary,
        );
    }

    /// Tags a request belonging to the current release.
    pub(crate) fn request(&mut self, mut observation: FrameObservation) -> Option<FrameTag> {
        if !self.enabled || !self.supported {
            return None;
        }
        let pending = self.pending.as_mut()?;
        self.request = self.request.saturating_add(1);
        observation.assigned = false;
        observation.exact = false;
        let tag = FrameTag {
            token: pending.token,
            request: self.request,
            observation,
        };
        Some(tag)
    }

    /// Marks the result assigned to the monitor. A failed result belonging to
    /// the current token terminates that release explicitly.
    pub(crate) fn assigned(
        &mut self,
        tag: Option<FrameTag>,
        success: bool,
        exact: bool,
    ) -> Option<FrameTag> {
        let tag = tag?;
        let Some(pending) = self.pending.as_ref() else {
            return None;
        };
        if pending.token != tag.token {
            return None;
        }
        if !success {
            self.terminate("assignment-failed");
            return None;
        }
        let mut tag = tag;
        tag.observation.assigned = true;
        tag.observation.exact = exact;
        Some(tag)
    }

    /// Publishes the current frame candidate. Every publication invalidates
    /// the previous candidate, including a publication with no tag.
    pub(crate) fn publish(
        &mut self,
        tag: Option<FrameTag>,
        current: FrameIdentity,
        scene_valid: bool,
    ) {
        self.published = None;
        self.drawing = None;
        let Some(pending) = self.pending.as_ref() else {
            return;
        };
        let Some(expected) = pending.expected else {
            return;
        };
        let pending_token = pending.token;
        let pending_changed = pending.changed;
        let pending_primary = pending.primary.clone();
        let pending_started = pending.started;
        if expected != current {
            self.terminate("scene-changed");
            return;
        }
        if !scene_valid {
            self.terminate("scene-invalid");
            return;
        }
        let Some(tag) = tag else {
            return;
        };
        if tag.token != pending_token {
            return;
        }
        if !qualifies(&expected, &tag.observation) || tag.observation.identity != current {
            return;
        }
        let publish_us = pending_started.elapsed().as_micros();
        self.published = Some(Candidate { tag, publish_us });
        log::info!(
            "measure: release title-cache-ready token={} ready=true",
            pending_token,
        );
        log::info!(
            "measure: release phase=published token={} class={} publish_us={} primary={}",
            pending_token,
            if pending_changed { "changed" } else { "no-op" },
            publish_us,
            pending_primary,
        );
    }

    /// Captures the candidate for the render currently in progress.
    pub(crate) fn before_render(&mut self) {
        self.drawing = self.published.take();
    }

    /// Completes a release only when the captured candidate is still current.
    pub(crate) fn after_render(&mut self) {
        let Some(candidate) = self.drawing.take() else {
            return;
        };
        let Some(pending) = self.pending.as_ref() else {
            return;
        };
        if candidate.tag.token != pending.token || pending.expected.is_none() {
            return;
        }
        let elapsed_us = pending.started.elapsed().as_micros();
        let class = if pending.changed { "changed" } else { "no-op" };
        let token = pending.token;
        let primary = pending.primary.clone();
        let expected = pending.expected.expect("checked above");
        log::info!(
            "measure: release phase=rendered token={} class={} elapsed_us={} publish_us={} primary={} epoch={} revision={} time={} output={}x{} preview={}x{}",
            token,
            class,
            elapsed_us,
            candidate.publish_us,
            primary,
            expected.project_epoch,
            expected.document_revision,
            expected.time,
            expected.output_size.0,
            expected.output_size.1,
            expected.preview_size.0,
            expected.preview_size.1,
        );
        self.terminate("rendered");
    }

    /// Explicitly terminates the current release and all candidates.
    pub(crate) fn cancel(&mut self, reason: &str) {
        self.terminate(reason);
    }

    fn terminate(&mut self, reason: &str) {
        self.published = None;
        self.drawing = None;
        if let Some(pending) = self.pending.take() {
            log::info!(
                "measure: release phase=terminal reason={} token={} class={} elapsed_us={} primary={}",
                reason,
                pending.token,
                if pending.changed { "changed" } else { "no-op" },
                pending.started.elapsed().as_micros(),
                pending.primary,
            );
        }
    }
}

impl Drop for Measurement {
    fn drop(&mut self) {
        if self.pending.is_some() {
            self.terminate("unresolved-drop");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FrameIdentity, FrameObservation, FrameTag, Measurement, qualifies};
    use std::time::Instant;

    fn frame() -> FrameObservation {
        FrameObservation {
            identity: FrameIdentity {
                project_epoch: 4,
                document_revision: 9,
                time: 12.5,
                output_size: (1080, 1920),
                preview_size: (540, 960),
            },
            assigned: true,
            exact: true,
            moving: false,
            nearest: false,
            echo: false,
            visible_titles_ready: true,
        }
    }

    #[test]
    fn geometry_only_release_matches_the_post_release_document_revision() {
        let request = frame();
        let release = request.identity;

        assert!(qualifies(&release, &request));
    }

    #[test]
    fn an_old_or_different_scene_cannot_complete_the_release() {
        let release = frame().identity;
        for change in [
            |frame: &mut FrameObservation| frame.identity.project_epoch += 1,
            |frame: &mut FrameObservation| frame.identity.document_revision -= 1,
            |frame: &mut FrameObservation| frame.identity.time += 1.0,
            |frame: &mut FrameObservation| frame.identity.output_size.0 += 2,
            |frame: &mut FrameObservation| frame.identity.preview_size.1 += 2,
        ] {
            let mut observed = frame();
            change(&mut observed);
            assert!(!qualifies(&release, &observed));
        }
    }

    #[test]
    fn fallback_or_nonexact_frames_cannot_complete_the_release() {
        for change in [
            |frame: &mut FrameObservation| frame.assigned = false,
            |frame: &mut FrameObservation| frame.exact = false,
            |frame: &mut FrameObservation| frame.moving = true,
            |frame: &mut FrameObservation| frame.nearest = true,
            |frame: &mut FrameObservation| frame.echo = true,
            |frame: &mut FrameObservation| frame.visible_titles_ready = false,
        ] {
            let mut observed = frame();
            change(&mut observed);
            assert!(!qualifies(&observed.identity, &observed));
        }
    }

    fn measurement() -> Measurement {
        let mut measurement = Measurement::default();
        measurement.enabled = true;
        measurement.installed(true);
        measurement
    }

    fn begin(measurement: &mut Measurement) {
        let expected = frame().identity;
        let mut before = expected;
        before.document_revision -= 1;
        measurement.begin(before, "c255".into(), Instant::now());
        measurement.finalize(expected);
    }

    fn assigned(measurement: &mut Measurement) -> FrameTag {
        let tag = measurement.request(frame());
        measurement
            .assigned(tag, true, true)
            .expect("assigned request")
    }

    fn render(measurement: &mut Measurement) {
        measurement.before_render();
        measurement.after_render();
    }

    #[test]
    #[ignore = "emits synthetic state-machine events for the log parser; not GUI timing"]
    fn emit_synthetic_release_batch() {
        cutsub_host::logs::open_console(None).unwrap();
        let mut measurement = measurement();
        for _ in 0..105 {
            begin(&mut measurement);
            let tag = assigned(&mut measurement);
            measurement.publish(Some(tag), frame().identity, true);
            render(&mut measurement);
            assert!(!measurement.is_pending());
        }
    }

    #[test]
    fn measurement_is_disabled_until_opted_in() {
        let mut measurement = Measurement::default();
        measurement.installed(true);
        begin(&mut measurement);
        assert!(measurement.request(frame()).is_none());
        assert!(measurement.pending.is_none());
    }

    #[test]
    fn a_request_during_release_can_render_only_after_finalization() {
        let mut measurement = measurement();
        let mut before = frame().identity;
        before.document_revision -= 1;
        measurement.begin(before, "c255".into(), Instant::now());
        let tag = assigned(&mut measurement);
        measurement.publish(Some(tag), frame().identity, true);
        render(&mut measurement);
        assert!(measurement.pending.is_some());

        measurement.finalize(frame().identity);
        measurement.publish(Some(tag), frame().identity, true);
        measurement.after_render();
        assert!(
            measurement.pending.is_some(),
            "an AfterRendering alone is insufficient"
        );
        render(&mut measurement);
        assert!(measurement.pending.is_none());
    }

    #[test]
    fn a_noop_waits_for_its_own_post_release_request_and_render() {
        let mut measurement = measurement();
        assert!(measurement.request(frame()).is_none());
        measurement.begin(frame().identity, "c255".into(), Instant::now());
        measurement.finalize(frame().identity);
        measurement.publish(None, frame().identity, true);
        render(&mut measurement);
        assert!(measurement.pending.is_some());

        let tag = assigned(&mut measurement);
        measurement.publish(Some(tag), frame().identity, true);
        assert!(measurement.pending.is_some(), "publishing is not rendering");
        render(&mut measurement);
        assert!(measurement.pending.is_none());
    }

    #[test]
    fn every_replacement_publication_invalidates_the_drawing_candidate() {
        let mut measurement = measurement();
        begin(&mut measurement);
        let tag = assigned(&mut measurement);
        measurement.publish(Some(tag), frame().identity, true);
        measurement.before_render();
        measurement.publish(None, frame().identity, true);
        measurement.after_render();
        assert!(measurement.pending.is_some());

        let replacement = assigned(&mut measurement);
        assert!(replacement.request > tag.request);
        measurement.publish(Some(replacement), frame().identity, true);
        render(&mut measurement);
        assert!(measurement.pending.is_none());
    }

    #[test]
    fn queuing_another_request_does_not_hide_the_first_correct_render() {
        let mut measurement = measurement();
        begin(&mut measurement);
        let first = assigned(&mut measurement);
        let _next = measurement.request(frame());
        measurement.publish(Some(first), frame().identity, true);
        measurement.before_render();
        let _another = measurement.request(frame());
        measurement.after_render();
        assert!(measurement.pending.is_none());
    }

    #[test]
    fn a_new_release_rejects_an_old_drawing_frame_and_old_assignment_failure() {
        let mut measurement = measurement();
        begin(&mut measurement);
        let old = assigned(&mut measurement);
        measurement.publish(Some(old), frame().identity, true);
        measurement.before_render();
        begin(&mut measurement);
        measurement.after_render();
        measurement.publish(Some(old), frame().identity, true);
        render(&mut measurement);
        assert!(measurement.pending.is_some());
        assert!(measurement.assigned(Some(old), false, false).is_none());
        assert!(measurement.pending.is_some());

        let new = assigned(&mut measurement);
        assert!(new.token > old.token);
        assert!(new.request > old.request);
        measurement.publish(Some(new), frame().identity, true);
        render(&mut measurement);
        assert!(measurement.pending.is_none());
    }

    #[test]
    fn changing_the_current_scene_cancels_the_release() {
        for change in [
            |identity: &mut FrameIdentity| identity.project_epoch += 1,
            |identity: &mut FrameIdentity| identity.document_revision += 1,
            |identity: &mut FrameIdentity| identity.time += 1.0,
            |identity: &mut FrameIdentity| identity.output_size.0 += 2,
            |identity: &mut FrameIdentity| identity.preview_size.1 += 2,
        ] {
            let mut measurement = measurement();
            begin(&mut measurement);
            let tag = assigned(&mut measurement);
            measurement.publish(Some(tag), frame().identity, true);
            measurement.before_render();
            let mut current = frame().identity;
            change(&mut current);
            measurement.publish(Some(tag), current, true);
            measurement.after_render();
            assert!(measurement.pending.is_none());
            assert!(measurement.published.is_none());
            assert!(measurement.drawing.is_none());
        }
    }

    #[test]
    fn a_failed_assignment_or_invalid_scene_cancels_instead_of_sampling() {
        let mut measurement = measurement();
        begin(&mut measurement);
        let tag = measurement.request(frame());
        assert!(measurement.assigned(tag, false, true).is_none());
        assert!(measurement.pending.is_none());

        begin(&mut measurement);
        let tag = assigned(&mut measurement);
        measurement.publish(Some(tag), frame().identity, false);
        render(&mut measurement);
        assert!(measurement.pending.is_none());
        assert!(measurement.published.is_none());
    }

    #[test]
    fn a_nonexact_or_fallback_request_cannot_sample() {
        for change in [
            |observed: &mut FrameObservation| observed.exact = false,
            |observed: &mut FrameObservation| observed.moving = true,
            |observed: &mut FrameObservation| observed.nearest = true,
            |observed: &mut FrameObservation| observed.echo = true,
            |observed: &mut FrameObservation| observed.visible_titles_ready = false,
        ] {
            let mut measurement = measurement();
            begin(&mut measurement);
            let mut observed = frame();
            change(&mut observed);
            let tag = measurement.request(observed);
            let tag = measurement.assigned(tag, true, observed.exact);
            measurement.publish(tag, frame().identity, true);
            render(&mut measurement);
            assert!(measurement.pending.is_some());
        }
    }

    #[test]
    fn unsupported_rendering_and_explicit_cancellation_leave_no_candidate() {
        let mut measurement = measurement();
        measurement.installed(false);
        begin(&mut measurement);
        assert!(measurement.pending.is_none());
        assert!(measurement.request(frame()).is_none());

        measurement.installed(true);
        begin(&mut measurement);
        let tag = assigned(&mut measurement);
        measurement.publish(Some(tag), frame().identity, true);
        measurement.before_render();
        measurement.cancel("new-gesture");
        measurement.after_render();
        assert!(measurement.pending.is_none());
        assert!(measurement.published.is_none());
        assert!(measurement.drawing.is_none());
    }
}
