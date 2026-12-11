use super::api::{self, HttpRequest};
use super::{Audio, Client, Progress, check_cancel, media, signing, voices};
use cutsub_core::Halt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::BTreeMap, path::Path};

#[derive(Clone, Debug, Serialize, Deserialize)]
/// Text blocks in service order, independent of the local integer voice IDs.
pub struct TtsRequest {
    /// Nonempty text blocks to synthesize.
    pub texts: Vec<String>,
    /// Stable `capcut:` catalog identity.
    pub voice_id: String,
    /// Finite voice rate from 0.5 through 2.0.
    pub speed: f32,
    /// Open CutSub project receiving finalized audio.
    pub project: String,
}
impl TtsRequest {
    /// Refuse missing text, unknown voices and invalid rates before networking.
    pub fn validate(&self) -> Result<(), String> {
        if self.texts.is_empty() || self.texts.iter().any(|s| s.trim().is_empty()) {
            return Err("CapCut: enter text to read".into());
        }
        if self
            .texts
            .iter()
            .any(|text| !super::has_speakable_text(text))
        {
            return Err(super::INVALID_TTS_TEXT_ERROR.into());
        }
        if !self.speed.is_finite() || !(0.5..=2.0).contains(&self.speed) {
            return Err("CapCut voice speed must be between 0.5 and 2.0".into());
        }
        if !voices()?.iter().any(|v| v.id == self.voice_id) {
            return Err("CapCut voice is missing from the catalog; select a voice again".into());
        }
        Ok(())
    }
}

enum BatchEvent {
    Progress(usize, Progress),
    Finished(usize, Result<Vec<Audio>, Halt>),
}

impl Client {
    /// Split the selected subtitles into bounded concurrent tasks and publish in source order.
    pub fn synthesize(
        &self,
        request: &TtsRequest,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Vec<Audio>, Halt> {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
            mpsc,
        };
        request.validate()?;
        check_cancel(&self.cancel)?;
        if !cutsub_host::projects::is_project(Path::new(&request.project)) {
            return Err("CapCut narration needs an open CutSub project".into());
        }
        let voice = voices()?
            .iter()
            .find(|v| v.id == request.voice_id)
            .ok_or("CapCut voice is unavailable")?;
        let directory = Path::new(&request.project).join("audio");
        std::fs::create_dir_all(&directory).map_err(|_| "Cannot create project audio folder")?;
        let temp = tempfile::tempdir_in(&directory)
            .map_err(|_| "Cannot create CapCut temporary audio folder")?;
        let batches: Vec<_> = request.texts.chunks(self.tts_batch_size).collect();
        let next = AtomicUsize::new(0);
        // An internal failure stops sibling batches without cancelling an unrelated job.
        let stopped = Arc::new(AtomicBool::new(false));
        let total = request.texts.len();
        let staged = std::thread::scope(|scope| {
            let (tx, rx) = mpsc::channel();
            for _ in 0..self.tts_workers.min(batches.len()) {
                let tx = tx.clone();
                let next = &next;
                let batches = &batches;
                let path = temp.path();
                let external_cancel = Arc::clone(&self.cancel);
                let client = Client {
                    cancel: Arc::clone(&stopped),
                    ..self.clone()
                };
                scope.spawn(move || {
                    loop {
                        if external_cancel.load(Ordering::Relaxed) {
                            client.cancel.store(true, Ordering::Relaxed);
                        }
                        if check_cancel(&client.cancel).is_err() {
                            break;
                        }
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(texts) = batches.get(index) else {
                            break;
                        };
                        let result = client.synthesize_batch(
                            texts,
                            voice,
                            request.speed,
                            path,
                            index * client.tts_batch_size,
                            &mut |p| {
                                let _ = tx.send(BatchEvent::Progress(index, p));
                            },
                        );
                        if result.is_err() {
                            client.cancel.store(true, Ordering::Relaxed);
                        }
                        let failed = result.is_err();
                        let _ = tx.send(BatchEvent::Finished(index, result));
                        if failed {
                            break;
                        }
                    }
                });
            }
            drop(tx);
            let mut output = vec![None; batches.len()];
            let mut done = vec![0; batches.len()];
            let mut error = None;
            loop {
                if self.cancel.load(Ordering::Relaxed) {
                    stopped.store(true, Ordering::Relaxed);
                }
                match rx.recv_timeout(std::time::Duration::from_millis(50)) {
                    Ok(BatchEvent::Progress(index, p)) => {
                        done[index] = done[index].max(p.completed.min(batches[index].len()));
                        let stage = if p.stage == "completed" {
                            "converting"
                        } else {
                            &p.stage
                        };
                        progress(Progress::new(stage, done.iter().sum(), total));
                    }
                    Ok(BatchEvent::Finished(index, result)) => match result {
                        Ok(audio) => {
                            done[index] = batches[index].len();
                            output[index] = Some(audio);
                            progress(Progress::new("converting", done.iter().sum(), total));
                        }
                        Err(e) => {
                            if error.is_none() || matches!(&error, Some(Halt::Cancelled)) {
                                error = Some(e);
                            }
                        }
                    },
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            check_cancel(&self.cancel)?;
            if let Some(error) = error {
                return Err(error);
            }
            let audio: Vec<_> = output.into_iter().flatten().flatten().collect();
            if audio.len() != total {
                return Err("CapCut TTS returned incomplete audio".into());
            }
            Ok(audio)
        })?;
        let mut result: Vec<Audio> = Vec::with_capacity(total);
        let published = (|| -> Result<(), Halt> {
            for audio in staged {
                check_cancel(&self.cancel)?;
                let destination = directory.join(format!("capcut-{}.wav", api::uid()));
                std::fs::rename(&audio.path, &destination)
                    .map_err(|_| "Cannot finalize CapCut narration")?;
                result.push(Audio {
                    path: destination.to_string_lossy().into_owned(),
                    duration: audio.duration,
                });
            }
            check_cancel(&self.cancel)
        })();
        if let Err(error) = published {
            for audio in &result {
                let _ = std::fs::remove_file(&audio.path);
            }
            return Err(error);
        }
        progress(Progress::new("completed", total, total));
        Ok(result)
    }

    /// Submit each batch once, staging files until every batch succeeds.
    fn synthesize_batch(
        &self,
        texts: &[String],
        voice: &super::Voice,
        speed: f32,
        directory: &Path,
        offset: usize,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Vec<Audio>, Halt> {
        let blocks:Vec<_>=texts.iter().map(|text|format!("<voice name=\"{}\" mock_tone_info=\"\" platform=\"sami\" resource_id=\"{}\" emotion=\"\" emotion_scale=\"0\" style=\"\" role=\"\" moyin_emotion=\"\" is_clone_tone=\"false\" need_subtitle_timestamp=\"false\">\n<prosody rate=\"{:.2}\">{}</prosody>\n</voice>",signing::escape_xml(&voice.voice_type),voice.resource_id,speed,signing::escape_xml(text))).collect();
        let ssml = format!(
            "<speak version=\"1.0\" xmlns=\"http://www.w3.org/2001/10/synthesis\" xml:lang=\"en-US\">\n{}\n</speak>",
            blocks.join("\n")
        );
        let extra = json!({"benefit_info":{}}).to_string();
        let payload = json!({"audio_format":"mp3","babi_param":json!({"feature_entrance":"editor","feature_entrance_detail":"editor-feature-text_to_speech","feature_key":"text_to_speech","scenario":"video_editor"}).to_string(),"credit_disable":false,"extra_info":extra,"need_merge_voice":false,"need_subtitle_timestamp":false,"scene":"text_to_speech","ssml":ssml,"sign":signing::tts_sign(&ssml,&extra,&self.device["device_id"],&self.device["aid"])?});
        let payload = self.common_task(
            payload,
            "sami_text_to_speech",
            60.0_f64.max(texts.len() as f64 * 2.5),
            progress,
        )?;
        let rows = payload["audio_subtitles"]
            .as_array()
            .ok_or("CapCut TTS returned no audio list")?;
        if rows.len() != texts.len() {
            return Err("CapCut TTS returned incomplete audio".into());
        }
        for row in rows {
            if row["speech_url"]
                .as_str()
                .is_none_or(|s| s.trim().is_empty())
                || row["invalid_input"] == true
                || row
                    .get("code")
                    .is_some_and(|c| !c.is_null() && c != 0 && c != "0" && c != "")
            {
                return Err("CapCut TTS returned an invalid audio result".into());
            }
        }
        let mut result = Vec::new();
        for (index, row) in rows.iter().enumerate() {
            check_cancel(&self.cancel)?;
            progress(Progress::new("downloading", index, rows.len()));
            let url = row["speech_url"].as_str().ok_or("CapCut TTS missing URL")?;
            if !url.starts_with("https://") {
                return Err("CapCut TTS returned an invalid audio URL".into());
            }
            let bytes = self.send(HttpRequest {
                method: "GET".into(),
                url: url.into(),
                headers: BTreeMap::new(),
                body: Vec::new(),
                timeout: 60.0,
            })?;
            let mp3 = directory.join(format!("{}.mp3", offset + index));
            let wav = directory.join(format!("{}.wav", offset + index));
            std::fs::write(&mp3, bytes).map_err(|_| "Cannot save downloaded CapCut audio")?;
            progress(Progress::new("converting", index, rows.len()));
            let duration = media::wav(&mp3, &wav, &self.cancel)?;
            check_cancel(&self.cancel)?;
            result.push(Audio {
                path: wav.to_string_lossy().into_owned(),
                duration,
            });
        }
        progress(Progress::new("completed", rows.len(), rows.len()));
        Ok(result)
    }
}
