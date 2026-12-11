// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors
//! The monitor, playback, the phone's throw and the preview axis.

use super::*;

impl Studio {
    // ── the monitor ──

    /// The scene identity used by both preview requests and publications.
    pub(crate) fn measurement_identity(&self) -> release_measure::FrameIdentity {
        let output_size = self.output_size();
        release_measure::FrameIdentity {
            project_epoch: crate::host::project_epoch(),
            document_revision: self.revision,
            time: f64::from(self.preview_time()),
            output_size,
            preview_size: crate::panes::monitor::MonitorPane::frame_size(
                self.monitor.quality_of(self.doc()),
                output_size,
            ),
        }
    }

    /// Cancels an in-flight sample when another stage gesture takes over.
    pub(crate) fn cancel_release_measurement(&self, reason: &str) {
        if self.measurement.borrow().enabled {
            self.measurement.borrow_mut().cancel(reason);
        }
    }

    /// Starts a measurement at callback entry, before the stage commits.
    pub(crate) fn begin_release_measurement(&mut self, started: std::time::Instant) {
        let primary = match &self.gesture {
            Gesture::StageMove { primary, .. } => primary.clone(),
            Gesture::StageScale { clip, .. }
            | Gesture::StageRotate { clip, .. }
            | Gesture::StageStretch { clip, .. }
            | Gesture::StageMask { clip, .. }
            | Gesture::TextWidth { clip, .. }
            | Gesture::TextHeight { clip, .. }
            | Gesture::Paint { clip, .. } => clip.clone(),
            _ => self.selection.first().cloned().unwrap_or_default(),
        };
        let identity = self.measurement_identity();
        self.measurement
            .borrow_mut()
            .begin(identity, primary, started);
    }

    /// Finalizes the identity after the callback commits its stage edit.
    pub(crate) fn finalize_release_measurement(&self) {
        let identity = self.measurement_identity();
        self.measurement.borrow_mut().finalize(identity);
    }

    /// Wraps the stage release boundary without changing the ordinary path
    /// when measurement is disabled.
    pub(crate) fn measured_stage_released(&mut self, started: std::time::Instant) {
        if !self.measurement.borrow().enabled {
            self.stage_released();
            return;
        }
        let primary = match &self.gesture {
            Gesture::StageMove { primary, .. } => Some(primary.clone()),
            Gesture::StageScale { clip, .. }
            | Gesture::StageRotate { clip, .. }
            | Gesture::StageStretch { clip, .. }
            | Gesture::StageMask { clip, .. }
            | Gesture::TextWidth { clip, .. }
            | Gesture::TextHeight { clip, .. }
            | Gesture::Paint { clip, .. } => Some(clip.clone()),
            _ => None,
        };
        let Some(primary) = primary else {
            self.stage_released();
            return;
        };

        let identity = self.measurement_identity();
        self.measurement
            .borrow_mut()
            .begin(identity, primary, started);
        self.stage_released();
        self.finalize_release_measurement();
    }

    /// Asks the monitor for the frame at the playhead; see
    /// `MonitorPane`.
    pub fn request_preview(&mut self) {
        self.handle(crate::panes::Msg::Monitor(
            crate::panes::monitor::MonitorMsg::Request,
        ));
    }

    /// What the monitor draws at the playhead: the document flattened with
    /// its titles, plus the frame's own additions - a look being shown, a
    /// cutout being painted - and the frame they are drawn to. None without
    /// a project.
    pub fn preview_clips(
        &mut self,
    ) -> Option<(std::sync::Arc<Vec<cutsub_export::ExportClip>>, model::Frame)> {
        let Some(session) = self.session.as_ref() else {
            self.preview_titles_ready = false;
            return None;
        };
        // A library file on the monitor: its clip alone, flattened once.
        if let Some(source) = self.source.as_ref() {
            self.preview_titles_ready = true;
            return Some((std::sync::Arc::clone(&source.clips), session.frame()));
        }
        // The echo when there is one: a picture being dragged on the stage
        // is drawn where the pointer has it, not where the document last
        // had it. Same flattening the session does for itself, project
        // folder included: that is what names a cutout's masks, and
        // without it the monitor would show every cutout as shot.
        let project_dir = std::path::PathBuf::from(session.path());
        let (width, height) = self.output_size();
        // The flattening is the document's, not the frame's: kept between
        // frames of an unchanged document and handed over by pointer, so
        // playback and scrubbing neither flatten nor plan again. A gesture
        // in flight - the echo - is not the document, and flattens fresh.
        let cached = self.echo.is_none()
            && self
                .flat
                .as_ref()
                .is_some_and(|(at, w, h, _)| *at == self.revision && *w == width && *h == height);
        let mut paint_request = None;
        let clips = if cached {
            // A cached flattening is retained only after every title key was
            // available for its snapshot.
            self.preview_titles_ready = true;
            std::sync::Arc::clone(&self.flat.as_ref().expect("checked").3)
        } else {
            let mut clips = doc_view::flattened(self.doc(), Some(&project_dir));
            // Titles, painted to pictures and rejoined; see cutsub-host's
            // titles. Always at the output's own size, whatever the
            // monitor's quality: a title is painted once, the monitor
            // scales it like any picture, and Quarter, Half and Full share
            // one painting - where each quality, and each change in flight,
            // painted every caption again at its own size. Held in memory
            // as its words alone, and handed to the monitor once each.
            let ready = self.host.titles.ready_live_at(
                self.doc(),
                width,
                height,
                f64::from(self.preview_time()),
            );
            let complete = ready.missing.is_empty();
            self.preview_titles_ready = ready.visible_missing.is_empty();
            if std::env::var_os("CUTSUB_MEASURE_CALLBACKS").is_some() {
                let scope = (crate::host::project_epoch(), ready.generation);
                if self
                    .title_measurement
                    .as_ref()
                    .is_none_or(|(observed, _, _)| *observed != scope)
                {
                    self.title_measurement = Some((scope, std::time::Instant::now(), false));
                    log::info!(
                        "measure: titles-state epoch={} generation={} width={width} height={height} clips={} missing={} visible_missing={}",
                        scope.0,
                        scope.1,
                        ready.clips.len(),
                        ready.missing.len(),
                        ready.visible_missing.len()
                    );
                }
                let (_, began, reported) = self.title_measurement.as_mut().expect("observed");
                if complete && !*reported {
                    let elapsed = began.elapsed();
                    let mut ids: Vec<_> = ready
                        .clips
                        .iter()
                        .map(|title| title.clip_id.to_string())
                        .collect();
                    ids.sort_unstable();
                    log::info!(
                        "measure: observed-generation-to-all-ready epoch={} generation={} width={width} height={height} clips={} missing=0 visible_missing=0 elapsed_us={} ids={}",
                        scope.0,
                        scope.1,
                        ready.clips.len(),
                        elapsed.as_micros(),
                        ids.join(",")
                    );
                    *reported = true;
                }
            }
            for title in ready.clips {
                self.title_blocks
                    .insert(title.clip_id.to_string(), (title.block, title.offset));
                if let Some(held) = title.held {
                    self.host
                        .monitor
                        .hold_sparse(std::path::Path::new(&title.clip.path), held);
                }
                clips.push(title.clip);
            }
            paint_request = Some((ready.generation, ready.visible_missing, ready.missing));
            let clips = std::sync::Arc::new(clips);
            // Kept only once every title is in it, so the frame after the
            // painter is done flattens again and finds them.
            if self.echo.is_none() && complete {
                self.flat = Some((self.revision, width, height, std::sync::Arc::clone(&clips)));
            }
            clips
        };
        // The frame's own additions - a look being shown, a cutout being
        // painted - go on a copy, so the kept list stays the document's.
        let mut own: Option<Vec<cutsub_export::ExportClip>> = None;
        // The look being shown before it is laid down goes into this
        // frame only, as the layer it would be: over every track, the
        // whole way along, at full strength. The timeline is as it was.
        if let Some(filter_id) = self.audition.clone() {
            let effects = vec![cutsub_effects::AppliedFilter::new(filter_id)];
            let track = clips
                .iter()
                .map(|flat| flat.track)
                .max()
                .map_or(0, |top| top + 1);
            own.get_or_insert_with(|| (*clips).clone())
                .push(cutsub_export::ExportClip {
                    muted: true,
                    volume: 0.0,
                    effects,
                    has_audio: Some(false),
                    ..cutsub_export::ExportClip::blank(
                        cutsub_export::ClipKind::Layer,
                        0.0,
                        f64::from(self.duration()).max(1.0),
                        track,
                    )
                });
        }
        // While the brushes are out, the clip being painted is drawn with
        // its cutout tinted over the whole picture rather than cut, so a
        // stroke shows what it grabbed against what it left.
        if self.painting
            && let Some(target) = self.paint_target()
            && let Some(media) = doc_view::media_of(self.doc(), target)
        {
            let (path, start) = (media.path.clone(), doc_view::start_s(target));
            if let Some(flat) = own
                .get_or_insert_with(|| (*clips).clone())
                .iter_mut()
                .find(|flat| flat.path == path && (flat.start - start).abs() < 1e-6)
            {
                flat.highlighted = true;
            }
        }
        let clips = own.map(std::sync::Arc::new).unwrap_or(clips);
        let settings = session.frame();
        if let Some((generation, visible, missing)) = paint_request {
            self.paint_titles(width, height, generation, &visible, &missing);
        }
        Some((clips, settings))
    }

    /// One sequential painter for the frame in view and one for the rest.
    fn paint_titles(
        &mut self,
        width: u32,
        height: u32,
        generation: u64,
        visible: &[u64],
        missing: &[u64],
    ) {
        use cutsub_host::jobs::{sched, scheduler};
        let epoch = crate::host::project_epoch();
        let requests = self.title_jobs.plan(epoch, generation, visible, missing);
        for (lane, request) in requests.into_iter().enumerate() {
            let Some(request) = request else {
                continue;
            };
            if request.keys.is_empty() {
                if let Some(ticket) = self.title_tickets[lane].take() {
                    ticket.cancel();
                }
                continue;
            }
            let titles = Arc::clone(&self.host.titles);
            let project = Doc::clone(self.doc());
            let id = request.id;
            let began = std::time::Instant::now();
            let measure = std::env::var_os("CUTSUB_MEASURE_CALLBACKS").is_some();
            let job = sched::Job::infallible(
                if lane == 0 {
                    sched::Lane::Foreground
                } else {
                    sched::Lane::Background
                },
                move |ctx| {
                    let work_began = measure.then(std::time::Instant::now);
                    if measure {
                        log::info!(
                            "measure: title-worker phase=start lane={lane} epoch={epoch} generation={generation} request={id} job={} requested={}",
                            ctx.id().get(),
                            request.keys.len()
                        );
                    }
                    let painted =
                        titles.paint_live_keys(&project, width, height, &request.keys, &|| {
                            ctx.is_cancelled()
                        });
                    if let Some(work_began) = work_began {
                        log::info!(
                            "measure: title-worker phase=end lane={lane} epoch={epoch} generation={generation} request={id} job={} requested={} painted={} unpainted={} cancelled={} work_us={}",
                            ctx.id().get(),
                            request.keys.len(),
                            painted.len(),
                            request.keys.len().saturating_sub(painted.len()),
                            ctx.is_cancelled(),
                            work_began.elapsed().as_micros()
                        );
                    }
                    (ctx.id().get(), painted)
                },
            )
            .owner(sched::Owner(epoch))
            .key(
                if lane == 0 {
                    "preview-titles-foreground"
                } else {
                    "preview-titles-background"
                },
                sched::Coalesce::Replace,
            )
            .label(if lane == 0 {
                "preview visible titles"
            } else {
                "preview remaining titles"
            });
            let ticket = scheduler().submit_then(job, move |outcome| {
                if measure {
                    let status = match &outcome {
                        sched::Outcome::Done(_) => "done",
                        sched::Outcome::Cancelled(_) => "cancelled",
                        sched::Outcome::Panicked(_) => "panicked",
                        sched::Outcome::Refused(_) => "refused",
                        _ => "failed",
                    };
                    log::info!(
                        "measure: title-worker phase=outcome lane={lane} epoch={epoch} generation={generation} request={id} status={status}"
                    );
                }
                crate::host::on_ui_in_project(epoch, move |studio, _, _| {
                    if let sched::Outcome::Done((job_id, _)) = &outcome {
                        if studio.title_tickets[lane]
                            .as_ref()
                            .is_none_or(|ticket| ticket.id().get() != *job_id)
                        {
                            return;
                        }
                    }
                    let consumed = !matches!(outcome, sched::Outcome::Cancelled(_));
                    let (current_width, current_height) = studio.output_size();
                    let current = studio.host.titles.ready_live_at(
                        studio.doc(),
                        current_width,
                        current_height,
                        f64::from(studio.preview_time()),
                    );
                    if !studio.title_jobs.finish_current(
                        lane,
                        id,
                        (crate::host::project_epoch(), current.generation),
                        consumed,
                    ) {
                        return;
                    }
                    studio.title_tickets[lane] = None;
                    match outcome {
                        sched::Outcome::Done((_, painted)) => {
                            studio.host.titles.accept_live(painted)
                        }
                        sched::Outcome::Panicked(message) => {
                            log::warn!("preview titles: {message}")
                        }
                        sched::Outcome::Refused(why) => log::warn!("preview titles: {why}"),
                        _ => {}
                    }
                    if std::env::var_os("CUTSUB_MEASURE_CALLBACKS").is_some() {
                        log::info!("measure: titles lane={} generation={generation} request={id} elapsed_us={}",
                            if lane == 0 { "foreground" } else { "background" }, began.elapsed().as_micros());
                    }
                    studio.flat = None;
                    studio.request_preview();
                });
            });
            self.title_tickets[lane] = Some(ticket);
        }
    }

    // ── playback ──

    pub fn play_toggle(&mut self) {
        self.stop_glide();
        // A voiceover take owns the transport while it runs: Space, the
        // monitor's button and the keymap's play pause or resume the take
        // and the picture together, never the picture alone.
        if let Some(msg) = self.voiceover.on_play() {
            self.handle(crate::panes::Msg::Voiceover(msg));
            return;
        }
        // The monitor's play button and Space play what it shows.
        if self.source.is_some() {
            self.source_toggle();
            return;
        }
        if self.playing {
            self.pause();
            return;
        }
        if self.session.is_none() {
            return;
        }
        // Playing from the tail would sit there doing nothing, so the
        // button rewinds first - what every editor does.
        if self.playhead >= self.duration() {
            self.playhead = 0.0;
        }
        // The transport owns the monitor from here; a frame from under a
        // pointer that happens to be over the lanes must not stay on it.
        self.end_hover();
        self.playing = true;
        crate::start_watch::playback_drawing(true);
        log::debug!("playback: playing from {:.3}s", self.playhead);
        self.host.playback.play(f64::from(self.playhead));
        self.wake_meters();
        // The clock is the audio device's. This looks at it far more often
        // than any timeline's frame rate and acts only when the frame under
        // it changes, so each frame is asked for within a few milliseconds of
        // its time instead of whenever a fixed 30 Hz beat next comes round -
        // which at 24, 25 or 60 fps is unevenly late, and reads as judder.
        let mut shown: Option<i64> = None;
        self.transport.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(8),
            move || {
                crate::host::Shell::with(|shell, app| {
                    {
                        let mut studio = shell.studio.borrow_mut();
                        let end = studio.duration();
                        let position = studio.host.playback.position_now() as f32;
                        let fps = doc_view::rate(studio.doc());
                        let frame = (f64::from(position) * fps + 1e-6).floor() as i64;
                        if position < end && shown == Some(frame) {
                            return;
                        }
                        shown = Some(frame);
                        studio.playhead = position.min(end);
                        // The view follows: a playhead that runs off the
                        // right edge, or sits off the left, pages the lanes
                        // to it, the way every editor keeps the cut in view.
                        // A phone's lanes glide instead, the playhead held
                        // at their middle.
                        if studio.lanes.centred {
                            let playhead = studio.playhead;
                            studio.lanes.recentre(playhead);
                        } else if let Some((low, high)) = studio.lanes.published_span() {
                            let screen = (high - low) / 3.0;
                            let left = studio.lanes.scroll_left;
                            if screen > 0.0
                                && (studio.playhead > left + screen * 0.95
                                    || studio.playhead < left)
                            {
                                studio.lanes.scroll_left =
                                    (studio.playhead - screen * 0.05).max(0.0);
                            }
                        }
                        if position >= end {
                            studio.pause();
                        } else {
                            studio.request_preview();
                        }
                    }
                    shell.studio.borrow().publish_playback(&app, &shell.models);
                });
            },
        );
    }

    pub fn pause(&mut self) {
        // The picture stopped from anywhere - a seek, a step, an edit -
        // stops the take with it. The panel's own pause comes through here
        // with the pane taken out of the studio, so it is not sent back.
        let at_end = self.playhead >= self.duration();
        if let Some(msg) = self.voiceover.on_pause(at_end) {
            self.handle(crate::panes::Msg::Voiceover(msg));
            return;
        }
        if self.playing {
            log::debug!("playback: paused at {:.3}s", self.playhead);
        }
        let was_playing = self.playing;
        self.playing = false;
        self.transport.stop();
        if was_playing {
            crate::start_watch::playback_drawing(false);
        }
        self.host.playback.pause();
        // The textures playback streamed through are let go once it stops.
        if was_playing {
            self.host.monitor.shrink();
        }
    }

    /// Moves the playhead, the transport with it, and asks for the frame.
    /// Never before zero; past the end of the content only when Settings
    /// lets it, which is the default, so the ruler can be clicked beyond the
    /// last clip and something placed at the playhead there.
    pub fn seek(&mut self, seconds: f32) {
        // The playhead belongs to a voiceover take until it stops: moved
        // under it, the words would land away from the frames they were
        // spoken to.
        if let Some(first) = self.voiceover.on_seek() {
            if first {
                self.notify(&t("voiceover.playheadHeld"), false);
            }
            return;
        }
        // The timeline was clicked: it has the monitor back.
        self.close_source();
        self.playhead = seconds.max(0.0);
        if self.prefs.playhead_stops_at_end {
            self.playhead = self.playhead.min(self.duration().max(0.0));
        }
        // A phone's lanes move under a playhead held at their middle.
        self.lanes.recentre(self.playhead);
        self.host.playback.seek(f64::from(self.playhead));
        self.request_preview();
    }

    // ── the phone's throw ──

    /// A finger landed on the phone's lanes, or two began a pinch: a glide
    /// still running stops where it is, the way a list does under a
    /// thumb, and the scrubs from here are the new gesture's samples.
    pub fn finger_held(&mut self) {
        self.stop_glide();
        self.coast.tracker.clear();
        self.coast.tracking = true;
    }

    /// A scrub: the playhead goes to `seconds`, and while a finger is on
    /// the phone's lanes, where it went is a sample of how fast they move.
    pub fn scrub(&mut self, seconds: f32) {
        self.seek(seconds.max(0.0));
        if self.coast.tracking {
            let at = self.coast.clock();
            self.coast.tracker.push(at, f64::from(self.playhead));
        }
    }

    /// The finger that dragged the phone's lanes along the cut has let go:
    /// they carry on at its speed and run down, scrubbing as they go.
    /// Nothing while playing - the transport owns the playhead then - and
    /// nothing for a finger that stopped before it lifted.
    pub fn finger_lifted(&mut self) {
        let tracking = std::mem::replace(&mut self.coast.tracking, false);
        if !tracking || self.playing || !self.lanes.centred {
            return;
        }
        // Thrown in pixels, so the friction and the thresholds mean the
        // same at every zoom; each step goes back to seconds at the zoom
        // of the moment.
        let per_pixel = f64::from(self.lanes.seconds_per_pixel.max(1e-6));
        let speed = self.coast.tracker.velocity(self.coast.clock()) / per_pixel;
        let Some(glide) = crate::panes::glide::Glide::thrown(speed) else {
            return;
        };
        let limit = self.duration().max(self.playhead);
        self.coast.glide = Some((glide, std::time::Instant::now(), limit));
        // A beat a frame, only while it moves: nothing is drawn for a glide
        // that is not running.
        self.glide_beat.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(16),
            || {
                crate::host::Shell::with(|shell, app| {
                    shell.studio.borrow_mut().glide_step();
                    shell.studio.borrow_mut().refresh_art();
                    shell.studio.borrow().publish_lanes(&app, &shell.models);
                });
            },
        );
    }

    /// One beat of a glide: as far as it has run since the last, never
    /// before the start of the cut or past `limit`, and the end of it
    /// when it has slowed to nothing or reached either.
    fn glide_step(&mut self) {
        let Some((mut glide, since, limit)) = self.coast.glide else {
            self.glide_beat.stop();
            return;
        };
        let (moved, going) = glide.step(since.elapsed().as_secs_f64());
        let per_pixel = f64::from(self.lanes.seconds_per_pixel);
        let wanted = f64::from(self.playhead) + moved * per_pixel;
        let limit = f64::from(limit);
        let reached = wanted <= 0.0 || wanted >= limit;
        self.seek(wanted.clamp(0.0, limit) as f32);
        if going && !reached {
            self.coast.glide = Some((glide, since, limit as f32));
        } else {
            self.stop_glide();
        }
    }

    /// Ends a glide, if one is running.
    pub fn stop_glide(&mut self) {
        self.coast.glide = None;
        self.glide_beat.stop();
    }

    // ── the preview axis ──

    /// The instant the monitor shows: the pointer's while it crosses the
    /// lanes with the preview axis on, else the playhead's.
    pub fn preview_time(&self) -> f32 {
        if let Some(source) = self.source.as_ref() {
            return source.time as f32;
        }
        self.hover.unwrap_or(self.playhead)
    }

    /// The pointer is over the lanes at `seconds`. Nothing while playing -
    /// the transport owns the monitor then - and nothing with the axis off.
    pub fn hover(&mut self, seconds: f32) {
        if !self.prefs.preview_axis || self.playing {
            return;
        }
        let seconds = seconds.max(0.0);
        if self.hover == Some(seconds) {
            return;
        }
        self.hover = Some(seconds);
        if self.prefs.preview_axis_audio {
            // A burst of the sound under the pointer: the engine plays from
            // there and is stopped a beat later, then put back where the
            // playhead is, so the next Play starts where the cut says.
            self.host.playback.play(f64::from(seconds));
            let playhead = f64::from(self.playhead);
            self.hover_hush.start(
                slint::TimerMode::SingleShot,
                std::time::Duration::from_millis(120),
                move || {
                    crate::host::Shell::with(|shell, _| {
                        let studio = shell.studio.borrow();
                        if !studio.playing {
                            studio.host.playback.pause();
                            studio.host.playback.seek(playhead);
                        }
                    });
                },
            );
        }
        self.request_preview();
    }

    /// The pointer left the lanes, or the axis went off: the monitor is the
    /// playhead's again.
    pub fn end_hover(&mut self) {
        if self.hover.take().is_some() {
            self.request_preview();
        }
    }
}
