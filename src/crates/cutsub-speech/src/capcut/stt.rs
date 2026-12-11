//! Language-aware recognition, bounded per-chunk recovery and source-relative times.
use super::api::{self, HttpRequest};
use super::{Client, Progress, Settings, check_cancel, media, signing, wait};
use cutsub_core::Halt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, sync::atomic::Ordering};

#[derive(Clone, Debug, Serialize, Deserialize)]
/// A recognized word, in source-window seconds.
pub struct Word {
    /// Inclusive word start.
    pub start: f64,
    /// Word end, clipped to the containing sentence.
    pub end: f64,
    /// Recognized text.
    pub text: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
/// A caption sentence with optional word timings.
pub struct Utterance {
    /// Start relative to the extracted source window.
    pub start: f64,
    /// End relative to the extracted source window.
    pub end: f64,
    /// Complete recognized sentence.
    pub text: String,
    /// Validated words, when returned by the service.
    #[serde(default)]
    pub words: Vec<Word>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
/// A complete job result; failed chunks never become partial success.
pub struct Transcript {
    /// Ordered, deduplicated sentences.
    pub segments: Vec<Utterance>,
}
impl Transcript {
    /// Adapt to the existing sentence-level caption workflow.
    pub fn captions(&self) -> Vec<crate::transcribe::Segment> {
        self.segments
            .iter()
            .map(|s| crate::transcribe::Segment {
                start: s.start,
                end: s.end,
                text: s.text.clone(),
            })
            .collect()
    }
}
/// Normalize a supported language code; unknown languages fail before upload.
pub fn normalize_language(language: Option<&str>) -> Result<String, String> {
    let value = language
        .unwrap_or("auto")
        .trim()
        .to_lowercase()
        .replace('_', "-");
    if value.is_empty() || value == "auto" {
        return Ok("auto".into());
    }
    let mut parts = value.split('-');
    let base = match parts.next().unwrap_or("") {
        "jp" => "ja",
        "kr" => "ko",
        base => base,
    };
    let locale = parts.next();
    let default = match base {
        "zh" => "CN",
        "vi" => "VN",
        "en" => "US",
        "ja" => "JP",
        "ko" => "KR",
        "th" => "TH",
        "ru" => "RU",
        "fr" => "FR",
        "de" => "DE",
        _ => return Err("Unsupported CapCut STT language".into()),
    };
    Ok(format!(
        "{base}-{}",
        locale
            .filter(|s| s.len() == 2)
            .unwrap_or(default)
            .to_uppercase()
    ))
}
/// Recognition budget in seconds, bounded between two and ten minutes.
pub fn deadline(duration: f64) -> f64 {
    (duration * 1.5).clamp(120.0, 600.0)
}
/// Plan overlapping source windows as `(start, length)` in seconds.
pub fn chunk_plan(duration: f64, chunk: f64, overlap: f64) -> Vec<(f64, f64)> {
    if !duration.is_finite()
        || duration <= 0.0
        || !chunk.is_finite()
        || chunk <= 0.0
        || !overlap.is_finite()
        || overlap < 0.0
        || overlap >= chunk
    {
        return Vec::new();
    }
    let mut result = Vec::new();
    let mut start = 0.0;
    loop {
        let len = chunk.min(duration - start);
        result.push((start, len));
        if start + len >= duration {
            break;
        }
        start += chunk - overlap;
    }
    result
}
fn norm(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}
// Recognition fragments can differ by an inserted word. Compare their letters,
// then keep the complete sentence and its own word timings together.
fn similarity(a: &str, b: &str) -> f64 {
    let a: Vec<_> = a.chars().collect();
    let b: Vec<_> = b.chars().collect();
    if a.is_empty() || b.is_empty() || a.len() > 2048 || b.len() > 2048 {
        return 0.0;
    }
    let mut row = vec![0usize; b.len() + 1];
    for x in &a {
        let mut previous = 0;
        for (j, y) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = if x == y {
                previous + 1
            } else {
                row[j + 1].max(row[j])
            };
            previous = above;
        }
    }
    2.0 * row[b.len()] as f64 / (a.len() + b.len()) as f64
}
fn suffix_prefix(a: &str, b: &str) -> usize {
    let a: Vec<_> = a.chars().collect();
    let b: Vec<_> = b.chars().collect();
    (2..=a.len().min(b.len()))
        .rev()
        .find(|&n| a[a.len() - n..] == b[..n])
        .unwrap_or(0)
}
fn without_suffix(text: &str, count: usize) -> String {
    let letters: Vec<_> = text
        .char_indices()
        .filter(|(_, c)| c.is_alphanumeric())
        .map(|(i, _)| i)
        .collect();
    let keep = letters.len().saturating_sub(count);
    let end = letters.get(keep).copied().unwrap_or(text.len());
    text[..end]
        .trim_end_matches(|c: char| !c.is_alphanumeric())
        .to_owned()
}
/// Offset service milliseconds once, merge overlap and bound word timings.
pub fn merge_utterances(chunks: Vec<(f64, Vec<Value>)>, window: f64) -> Result<Transcript, Halt> {
    let mut all = Vec::new();
    for (chunk, (offset, rows)) in chunks.into_iter().enumerate() {
        for row in rows {
            let text = row["text"].as_str().unwrap_or("").trim().to_owned();
            if text.is_empty() {
                continue;
            }
            let start = (row["start_time"]
                .as_f64()
                .ok_or("Invalid CapCut sentence start")?
                / 1000.0
                + offset)
                .clamp(0.0, window);
            let end = (row["end_time"]
                .as_f64()
                .ok_or("Invalid CapCut sentence end")?
                / 1000.0
                + offset)
                .clamp(0.0, window);
            if !start.is_finite() || !end.is_finite() || end <= start {
                continue;
            }
            let mut words = Vec::new();
            if let Some(rows) = row["words"].as_array() {
                for word in rows {
                    let (Some(s), Some(e)) =
                        (word["start_time"].as_f64(), word["end_time"].as_f64())
                    else {
                        continue;
                    };
                    let text = word["text"]
                        .as_str()
                        .or(word["word"].as_str())
                        .unwrap_or("")
                        .trim();
                    let s = (s / 1000.0 + offset).max(start);
                    let e = (e / 1000.0 + offset).min(end);
                    if !text.is_empty() && s.is_finite() && e.is_finite() && e > s {
                        words.push(Word {
                            start: s,
                            end: e,
                            text: text.into(),
                        });
                    }
                }
            }
            words.sort_by(|a, b| a.start.total_cmp(&b.start));
            all.push((
                chunk,
                Utterance {
                    start,
                    end,
                    text,
                    words,
                },
            ));
        }
    }
    all.sort_by(|(_, a), (_, b)| a.start.total_cmp(&b.start).then(a.end.total_cmp(&b.end)));
    let mut merged: Vec<(Vec<usize>, Utterance)> = Vec::new();
    for (chunk, item) in all {
        let mut duplicate = false;
        for (old_chunks, old) in merged.iter_mut().rev().take(16) {
            if old_chunks.contains(&chunk) || item.start >= old.end || old.start >= item.end {
                continue;
            }
            let a = norm(&old.text);
            let b = norm(&item.text);
            if a.is_empty() || b.is_empty() {
                continue;
            }
            let overlap = (old.end.min(item.end) - old.start.max(item.start)).max(0.0);
            if a == b && overlap > 0.0 {
                old_chunks.push(chunk);
                duplicate = true;
                break;
            }
            if (overlap > 0.25 || (old.start - item.start).abs() < 1.0)
                && (a.contains(&b) || b.contains(&a))
            {
                if b.len() > a.len() {
                    let first = old.start.min(item.start);
                    *old = item.clone();
                    old.start = first;
                }
                old_chunks.push(chunk);
                duplicate = true;
                break;
            }
            if overlap >= 0.35 * (old.end - old.start).min(item.end - item.start)
                && similarity(&a, &b) >= 0.82
            {
                if b.chars().count() > a.chars().count() {
                    let start = old.start.min(item.start);
                    let end = old.end.max(item.end);
                    *old = item.clone();
                    old.start = start;
                    old.end = end;
                }
                old_chunks.push(chunk);
                duplicate = true;
                break;
            }
            let repeated = suffix_prefix(&a, &b);
            if repeated >= 2 && (overlap > 0.08 || (old.end - item.start).abs() < 0.8) {
                if a.chars().count() <= repeated + 1 {
                    let start = old.start.min(item.start);
                    *old = item.clone();
                    old_chunks.push(chunk);
                    old.start = start;
                    duplicate = true;
                } else {
                    let trimmed = without_suffix(&old.text, repeated);
                    if !trimmed.is_empty() {
                        old.text = trimmed;
                        old.end = old.end.min(item.start);
                    }
                }
                break;
            }
        }
        if !duplicate {
            merged.push((vec![chunk], item));
        }
    }
    let mut previous = 0.0;
    merged.retain_mut(|(_, s)| {
        s.start = s.start.max(previous);
        if s.end <= s.start {
            return false;
        }
        s.words.retain_mut(|w| {
            w.start = w.start.max(s.start);
            w.end = w.end.min(s.end);
            w.end > w.start
        });
        previous = s.end;
        true
    });
    Ok(Transcript {
        segments: merged.into_iter().map(|(_, item)| item).collect(),
    })
}
fn field<'a>(value: &'a Value, name: &str) -> Result<&'a str, Halt> {
    value[name]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("CapCut upload response missing {name}").into())
}
fn transient(error: &Halt) -> bool {
    match error {
        Halt::Failed(s) => {
            let message = s
                .strip_prefix("CapCut create: ")
                .or_else(|| s.strip_prefix("CapCut query: "))
                .unwrap_or(s);
            s.contains("timed out")
                || s.contains("network")
                || message
                    .strip_prefix("CapCut HTTP ")
                    .and_then(|code| code.parse::<u16>().ok())
                    .is_some_and(|code| matches!(code, 408 | 429) || (500..600).contains(&code))
        }
        _ => false,
    }
}

impl Client {
    fn credentials(&self, common: bool) -> Result<Value, Halt> {
        let body = if common {
            json!({"biz":"cc_pc_text_recognize","key_version":"v5"})
        } else {
            json!({"biz":"pc-recognition"})
        };
        let value = self.post_at(
            if common { api::BASE } else { api::DIRECT },
            "/lv/v1/upload_sign",
            &body,
            false,
            60.0,
        )?;
        let credentials = value["data"].clone();
        for key in ["access_key_id", "secret_access_key", "session_token"] {
            field(&credentials, key)?;
        }
        if common {
            field(&credentials, "domain")?;
            field(&credentials, "space_name")?;
        }
        Ok(credentials)
    }
    fn vod_headers(
        &self,
        method: &str,
        url: &str,
        body: &[u8],
        credentials: &Value,
    ) -> Result<BTreeMap<String, String>, Halt> {
        let now = chrono::Utc::now();
        let date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let auth = signing::vod_authorization(
            method,
            url,
            body,
            field(credentials, "access_key_id")?,
            field(credentials, "secret_access_key")?,
            field(credentials, "session_token")?,
            &date,
        )?;
        Ok(BTreeMap::from([
            ("Authorization".into(), auth),
            (
                "Date".into(),
                now.format("%a, %d %b %Y %H:%M:%S GMT").to_string(),
            ),
            (
                "User-Agent".into(),
                format!("BDFileUpload({})", now.timestamp_millis()),
            ),
            ("X-Amz-Date".into(), date),
            ("X-Amz-Expires".into(), "31536000".into()),
            (
                "X-Amz-Security-Token".into(),
                field(credentials, "session_token")?.into(),
            ),
            ("accept-encoding".into(), "identity".into()),
        ]))
    }
    fn upload(&self, path: &Path, credentials: &Value, common: bool) -> Result<Value, Halt> {
        check_cancel(&self.cancel)?;
        let raw = std::fs::read(path).map_err(|_| "Cannot read CapCut upload audio")?;
        let domain = if common {
            field(credentials, "domain")?
        } else {
            "vod.bytedanceapi.com"
        };
        let space = if common {
            field(credentials, "space_name")?
        } else {
            "lv-mac-recognition"
        };
        let query = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs([
                ("Action", "ApplyUploadInner"),
                ("SpaceName", space),
                ("UseQuic", "false"),
                ("Version", "2020-11-19"),
                ("device_platform", "win"),
            ])
            .finish();
        let url = format!("https://{domain}/top/v1?{query}");
        let response = self.json(HttpRequest {
            method: "GET".into(),
            headers: self.vod_headers("GET", &url, &[], credentials)?,
            url,
            body: Vec::new(),
            timeout: 60.0,
        })?;
        let node = &response["Result"]["InnerUploadAddress"]["UploadNodes"][0];
        let store = &node["StoreInfos"][0];
        let uri = field(store, "StoreUri")?;
        let host = field(node, "UploadHost")?;
        let upload_id = field(store, "UploadID")?;
        let crc = format!("{:08x}", crc32fast::hash(&raw));
        let headers = BTreeMap::from([
            ("Authorization".into(), field(store, "Auth")?.into()),
            ("User-Agent".into(), "BDFileUpload".into()),
            ("X-Upload-Content-CRC32".into(), crc.clone()),
            ("accept-encoding".into(), "identity".into()),
        ]);
        let query = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs([
                ("uploadid", upload_id),
                ("part_number", "0"),
                ("phase", "transfer"),
            ])
            .finish();
        self.send(HttpRequest {
            method: "POST".into(),
            url: format!("https://{host}/upload/v1/{uri}?{query}"),
            headers: headers.clone(),
            body: raw.clone(),
            timeout: 300.0,
        })?;
        let query = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs([
                ("uploadmode", "part"),
                ("phase", "finish"),
                ("uploadid", upload_id),
            ])
            .finish();
        let mut finish = headers;
        finish.remove("X-Upload-Content-CRC32");
        self.send(HttpRequest {
            method: "POST".into(),
            url: format!("https://{host}/upload/v1/{uri}?{query}"),
            headers: finish,
            body: format!("0:{crc}").into_bytes(),
            timeout: 60.0,
        })?;
        if !common {
            return Ok(json!({"uri":uri}));
        }
        let query = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs([
                ("Action", "CommitUploadInner"),
                ("SpaceName", space),
                ("Version", "2020-11-19"),
                ("device_platform", "win"),
            ])
            .finish();
        let url = format!("https://{domain}/top/v1?{query}");
        let body=serde_json::to_vec(&json!({"Functions":[{"Input":{"SnapshotTime":0.0},"Name":"Snapshot"}],"SessionKey":field(node,"SessionKey")?})).map_err(|_|"Cannot encode upload commit")?;
        let value = self.json(HttpRequest {
            method: "POST".into(),
            headers: self.vod_headers("POST", &url, &body, credentials)?,
            url,
            body,
            timeout: 120.0,
        })?;
        let row = &value["Result"]["Results"][0];
        let vid = field(row, "Vid")?;
        Ok(
            json!({"vid":vid,"md5":row["VideoMeta"]["Md5"].as_str().map(str::to_owned).unwrap_or_else(||signing::md5_hex(&raw))}),
        )
    }
    fn recognize(
        &self,
        audio: &Value,
        duration: f64,
        language: &str,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Vec<Value>, Halt> {
        let common = language != "auto" && !language.starts_with("zh");
        let ms = (duration * 1000.0).round() as u64;
        if common {
            let payload = json!({"cap_json":{"adjust_endtime":200,"audio":field(audio,"vid")?,"audio_type":"vid","caption_type":0,"client_request_id":api::uid(),"duration":ms,"enable_cache":true,"enter_from":"asr","language":language,"max_lines":1,"md5":field(audio,"md5")?,"pack_options":{"need_attribute":true},"words_per_line":15,"songs_info":[{"end_time":ms.saturating_sub(10),"id":"","start_time":0}],"use_translation":false}});
            let payload = self.common_task(
                payload,
                "cc_audio_subtitle_asr",
                deadline(duration),
                progress,
            )?;
            return payload["utterances"]
                .as_array()
                .filter(|rows| rows.iter().all(Value::is_object))
                .cloned()
                .ok_or_else(|| "CapCut STT returned invalid utterances".into());
        }
        let mut body = json!({"adjust_endtime":200,"audio":field(audio,"uri")?,"caption_type":2,"client_request_id":api::uid(),"max_lines":1,"songs_info":[{"end_time":ms,"id":"","start_time":0}],"words_per_line":16});
        if language != "auto" {
            body["language"] = json!(language);
        }
        let created = self.post_at(
            api::DIRECT,
            "/lv/v1/audio_subtitle/submit",
            &body,
            false,
            60.0,
        )?;
        let id = field(&created["data"], "id")?;
        let start = std::time::Instant::now();
        let timeout = deadline(duration);
        while start.elapsed().as_secs_f64() < timeout {
            progress(Progress::new("polling", 0, 1));
            let remaining = timeout - start.elapsed().as_secs_f64();
            if remaining <= 0.0 {
                break;
            }
            let result = self.post_at(
                api::DIRECT,
                "/lv/v1/audio_subtitle/query",
                &json!({"id":id,"pack_options":{"need_attribute":true}}),
                false,
                remaining.min(60.0),
            )?;
            let task = &result["data"];
            Self::check_failure(task)?;
            let status = Self::status(task);
            if task
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|returned| returned != id)
            {
                return Err("CapCut returned a different transcription task".into());
            }
            if api::SUCCESS.contains(&status.as_str())
                || (status.is_empty()
                    && task["utterances"].as_array().is_some_and(|a| !a.is_empty()))
            {
                return task["utterances"]
                    .as_array()
                    .filter(|rows| rows.iter().all(Value::is_object))
                    .cloned()
                    .ok_or_else(|| "CapCut direct STT returned invalid utterances".into());
            }
            wait(
                &self.cancel,
                (timeout - start.elapsed().as_secs_f64()).clamp(0.0, 1.0),
            )?;
        }
        Err("CapCut STT task timed out".into())
    }
    fn chunk(
        &self,
        request: &crate::transcribe::TranscribeRequest,
        credentials: &Value,
        language: &str,
        start: f64,
        duration: f64,
        split: bool,
        temp: &Path,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Vec<(f64, Vec<Value>)>, Halt> {
        check_cancel(&self.cancel)?;
        progress(Progress::new("preparing", 0, 1));
        let file = temp.join(format!("chunk-{}.mp3", api::uid()));
        media::mp3(
            Path::new(&request.path),
            request.source_start + start,
            duration,
            request.audio_stream,
            &file,
            &self.cancel,
        )?;
        let common = language != "auto" && !language.starts_with("zh");
        let mut upload = None;
        for attempt in 0..2 {
            progress(Progress::new("uploading", 0, 1));
            match self.upload(&file, credentials, common) {
                Ok(value) => {
                    upload = Some(value);
                    break;
                }
                Err(e) if attempt == 0 && transient(&e) => wait(&self.cancel, 2.0)?,
                Err(e) => return Err(e),
            }
        }
        let _ = std::fs::remove_file(&file);
        let audio = upload.ok_or("CapCut upload did not complete")?;
        let mut final_error = None;
        for attempt in 0..2 {
            match self.recognize(&audio, duration, language, progress) {
                Ok(rows) => return Ok(vec![(start, rows)]),
                Err(e) if attempt == 0 && transient(&e) => wait(&self.cancel, 2.0)?,
                Err(e) => {
                    final_error = Some(e);
                    break;
                }
            }
        }
        let error = final_error.unwrap_or_else(|| Halt::from("CapCut recognition failed"));
        if split && duration > 30.0 && matches!(&error,Halt::Failed(s) if s.contains("timed out")) {
            let half = duration / 2.0;
            let mut a = self.chunk(
                request,
                credentials,
                language,
                start,
                (half + 1.0).min(duration),
                false,
                temp,
                progress,
            )?;
            a.extend(self.chunk(
                request,
                credentials,
                language,
                start + half - 1.0,
                duration - half + 1.0,
                false,
                temp,
                progress,
            )?);
            return Ok(a);
        }
        Err(error)
    }
    /// Recognize the selected stream/window, retaining bounded per-chunk recovery.
    pub fn transcribe(
        &self,
        settings: &Settings,
        request: &crate::transcribe::TranscribeRequest,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Transcript, Halt> {
        settings.validate()?;
        if !request.window.is_finite()
            || request.window <= 0.0
            || !request.source_start.is_finite()
            || request.source_start < 0.0
        {
            return Err("Invalid CapCut source window".into());
        }
        let language = normalize_language(request.language.as_deref())?;
        let common = language != "auto" && !language.starts_with("zh");
        let credentials = self.credentials(common)?;
        let temp = super::temp::directory()?;
        let plan = chunk_plan(
            request.window,
            settings.chunk_seconds,
            settings.overlap_seconds,
        );
        let next = std::sync::atomic::AtomicUsize::new(0);
        let completed = std::sync::atomic::AtomicUsize::new(0);
        let all = std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::channel();
            for _ in 0..settings.workers.min(plan.len()) {
                let tx = tx.clone();
                let plan = &plan;
                let next = &next;
                let completed = &completed;
                let credentials = &credentials;
                let language = &language;
                let temp = temp.path();
                scope.spawn(move || {
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(&(start, duration)) = plan.get(index) else {
                            break;
                        };
                        let result = self.chunk(
                            request,
                            credentials,
                            language,
                            start,
                            duration,
                            true,
                            temp,
                            &mut |p| {
                                let _ = tx.send(Ok::<_, Halt>((None, p)));
                            },
                        );
                        let done = completed.fetch_add(1, Ordering::Relaxed) + 1;
                        match result {
                            Ok(rows) => {
                                let _ = tx.send(Ok((
                                    Some(rows),
                                    Progress::new("transcribing", done, plan.len()),
                                )));
                            }
                            Err(e) => {
                                let _ = tx.send(Err(e));
                                break;
                            }
                        }
                    }
                });
            }
            drop(tx);
            let mut all = Vec::new();
            let mut error = None;
            for event in rx {
                match event {
                    Ok((rows, mut p)) => {
                        if rows.is_none() {
                            p.completed = completed.load(Ordering::Relaxed);
                            p.total = plan.len();
                        }
                        progress(p);
                        if let Some(rows) = rows {
                            all.extend(rows);
                        }
                    }
                    Err(e) => {
                        if error.is_none() {
                            error = Some(e);
                            self.cancel.store(true, Ordering::Relaxed);
                        }
                    }
                }
            }
            match error {
                Some(e) => Err(e),
                None => Ok(all),
            }
        })?;
        merge_utterances(all, request.window)
    }
}
