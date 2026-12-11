//! Checked HTTP and task envelopes. Response bodies never enter error logs.
use super::{Backend, Settings, check_cancel, signing};
use cutsub_core::Halt;
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Read;
use std::sync::{Arc, atomic::AtomicBool};
use std::time::Duration;

pub const BASE: &str = "https://editor-api-sg.capcutapi.com";
pub const DIRECT: &str = "https://lv-pc-api-sinfonlinec.ulikecam.com";
pub const SUCCESS: &[&str] = &["success", "succeed", "succeeded", "completed", "done"];
pub const FAILURE: &[&str] = &[
    "fail",
    "failed",
    "failure",
    "error",
    "cancelled",
    "canceled",
    "rejected",
    "expired",
];

/// A terminal service rejection, safe to translate without exposing response bodies.
pub const INVALID_TTS_TEXT_ERROR: &str = "CapCut TTS rejected the text (40402002/TTSInvalidText). Choose a voice matching the text language; punctuation-only subtitles cannot be read.";

/// A bounded request, never printed to diagnostic logs.
#[derive(Clone, Serialize, Deserialize)]
pub struct HttpRequest {
    /// HTTP verb.
    pub method: String,
    /// Service or media URL, possibly containing short-lived credentials.
    pub url: String,
    /// Headers, possibly containing signatures.
    pub headers: BTreeMap<String, String>,
    /// Serialized request or upload bytes.
    pub body: Vec<u8>,
    /// Upper bound in seconds.
    pub timeout: f64,
}
/// Raw response, checked before its payload is consumed.
#[derive(Clone, Serialize, Deserialize)]
pub struct HttpResponse {
    /// HTTP status code.
    pub status: u16,
    /// Response bytes, excluded from error messages.
    pub body: Vec<u8>,
}
/// Network boundary for Web, native and synthetic offline transports.
pub trait Transport: Send + Sync {
    /// Execute once with cancellation; never automatically replay a POST.
    fn send(&self, request: HttpRequest, cancel: Arc<AtomicBool>) -> Result<HttpResponse, String>;
}
pub struct Web;
impl Transport for Web {
    fn send(&self, request: HttpRequest, cancel: Arc<AtomicBool>) -> Result<HttpResponse, String> {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let request_cancel = Arc::clone(&cancel);
        std::thread::Builder::new()
            .name("capcut http".into())
            .spawn(move || {
                let result = (|| {
                    let agent = ureq::AgentBuilder::new()
                        .timeout(Duration::from_secs_f64(request.timeout.max(0.1)))
                        .build();
                    let mut query = agent.request(&request.method, &request.url);
                    for (key, value) in &request.headers {
                        query = query.set(key, value);
                    }
                    let response = match query.send_bytes(&request.body) {
                        Ok(response) => response,
                        Err(ureq::Error::Status(_, response)) => response,
                        Err(ureq::Error::Transport(error)) => {
                            return Err(if error.kind() == ureq::ErrorKind::Io {
                                "CapCut network connection failed"
                            } else {
                                "CapCut network request failed"
                            }
                            .to_owned());
                        }
                    };
                    let status = response.status();
                    let mut reader = response.into_reader().take(128 * 1024 * 1024 + 1);
                    let mut body = Vec::new();
                    let mut block = [0u8; 65536];
                    loop {
                        if request_cancel.load(std::sync::atomic::Ordering::Relaxed) {
                            return Err("cancelled".into());
                        }
                        let n = reader
                            .read(&mut block)
                            .map_err(|_| "CapCut response download failed")?;
                        if n == 0 {
                            break;
                        }
                        body.extend_from_slice(&block[..n]);
                        if body.len() > 128 * 1024 * 1024 {
                            return Err("CapCut response exceeded the size limit".into());
                        }
                    }
                    Ok(HttpResponse { status, body })
                })();
                let _ = tx.send(result);
            })
            .map_err(|_| "Cannot start CapCut network request".to_owned())?;
        loop {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                return Err("cancelled".into());
            }
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(result) => return result,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => return Err("CapCut network worker stopped".into()),
            }
        }
    }
}

pub fn identity() -> String {
    (0..20)
        .map(|_| char::from(b'0' + rand::thread_rng().gen_range(0..10)))
        .collect()
}
pub fn uid() -> String {
    let raw: String = (0..32)
        .map(|_| format!("{:x}", rand::thread_rng().gen_range(0..16)))
        .collect();
    format!(
        "{}-{}-{}-{}-{}",
        &raw[..8],
        &raw[8..12],
        &raw[12..16],
        &raw[16..20],
        &raw[20..]
    )
}
fn device(direct: bool, backend: Backend) -> BTreeMap<String, String> {
    let mut d:BTreeMap<String,String>=serde_json::from_value(json!({"aid":"359289","app_name":"CapCut","appvr":"8.7.0","version_name":"8.7.0","version_code":"8.7.0","channel":"capcutpc_google","device_platform":"mac","device_type":"MacBookPro17,4","device_brand":"MacBookPro17,4","os_version":"15.7.4","region":"VN","loc":"VN","lan":"vi-VN","pf":"3"})).expect("static device");
    if backend == Backend::Pc {
        for (k, v) in [
            ("device_platform", "windows"),
            ("device_type", "pc"),
            ("device_brand", "pc"),
            ("channel", "capcutpc_0"),
            ("os_version", "10.0.19045"),
        ] {
            d.insert(k.into(), v.into());
        }
    }
    if direct {
        for (k, v) in [
            ("aid", "3704"),
            ("app_name", "JianyingPro"),
            ("appvr", "6.0.1"),
            ("version_name", "6.0.1"),
            ("version_code", "6.0.1"),
            ("channel", "jianyingpro_0"),
            ("device_platform", "windows"),
            ("device_type", "Windows"),
            ("device_brand", "American Megatrends Inc."),
            ("os_version", "10.0.26200"),
            ("pf", "4"),
        ] {
            d.insert(k.into(), v.into());
        }
    }
    for key in ["device_id", "iid", "tdid"] {
        d.insert(key.into(), identity());
    }
    d
}

/// Device identity and immutable transport shared within one cloud job.
#[derive(Clone)]
pub struct Client {
    pub(crate) device: BTreeMap<String, String>,
    pub(crate) transport: Arc<dyn Transport>,
    pub(crate) cancel: Arc<AtomicBool>,
    pub(crate) tts_batch_size: usize,
    pub(crate) tts_workers: usize,
}
impl Client {
    /// Construct a job client; native transport requires a worker process.
    pub fn new(settings: &Settings, direct: bool, cancel: Arc<AtomicBool>) -> Result<Self, Halt> {
        settings.validate()?;
        let d = device(direct, settings.backend);
        let transport: Arc<dyn Transport> = if settings.backend == Backend::Pc {
            Arc::new(super::pc::Native::new(settings, &d)?)
        } else {
            Arc::new(Web)
        };
        Ok(Self {
            device: d,
            transport,
            cancel,
            tts_batch_size: settings.tts_batch_size,
            tts_workers: settings.tts_workers,
        })
    }
    /// Construct with an explicit transport, including offline test replies.
    pub fn with_transport(
        settings: &Settings,
        direct: bool,
        transport: Arc<dyn Transport>,
        cancel: Arc<AtomicBool>,
    ) -> Result<Self, Halt> {
        settings.validate()?;
        Ok(Self {
            device: device(direct, settings.backend),
            transport,
            cancel,
            tts_batch_size: settings.tts_batch_size,
            tts_workers: settings.tts_workers,
        })
    }
    pub(crate) fn query(&self, region: bool) -> Vec<(String, String)> {
        let mut result: Vec<_> = [
            "app_name",
            "device_type",
            "os_version",
            "channel",
            "version_name",
            "device_brand",
            "device_id",
            "iid",
            "version_code",
            "device_platform",
            "aid",
        ]
        .iter()
        .map(|k| (k.to_string(), self.device[*k].clone()))
        .collect();
        if region {
            result.push(("region".into(), self.device["region"].clone()));
        }
        result
    }
    pub(crate) fn url(&self, base: &str, path: &str, region: bool) -> String {
        let query: String = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(self.query(region))
            .finish();
        format!("{base}{path}?{query}")
    }
    pub(crate) fn headers(&self, url: &str, body: &[u8]) -> BTreeMap<String, String> {
        let now = chrono::Utc::now().timestamp().to_string();
        let d = &self.device;
        let mut headers = BTreeMap::from([
            ("content-type".into(), "application/json".into()),
            ("app-sdk-version".into(), d["appvr"].clone()),
            ("appid".into(), d["aid"].clone()),
            ("appvr".into(), d["appvr"].clone()),
            ("ch".into(), d["channel"].clone()),
            ("device-time".into(), now.clone()),
            ("lan".into(), d["lan"].clone()),
            ("loc".into(), d["loc"].clone()),
            ("pf".into(), d["pf"].clone()),
            ("sign-ver".into(), "1".into()),
            ("tdid".into(), d["tdid"].clone()),
            ("x-ss-stub".into(), signing::md5_hex(body)),
            ("x-ss-dp".into(), d["aid"].clone()),
            (
                "x-tt-trace-id".into(),
                format!("00-{}-{}-01", uid().replace('-', ""), identity()),
            ),
            (
                "user-agent".into(),
                "Cronet/TTNetVersion:1d7cc3b1 2025-07-16 QuicVersion:52c2b40d 2025-04-03".into(),
            ),
        ]);
        headers.insert(
            "sign".into(),
            signing::sign_header(url, &d["appvr"], &now, &d["tdid"], &d["pf"]),
        );
        headers
    }
    /// Send one checked control request, without body logging or retries.
    pub fn post(&self, path: &str, body: &Value, region: bool) -> Result<Value, Halt> {
        self.post_at(BASE, path, body, region, 60.0)
    }
    pub(crate) fn post_at(
        &self,
        base: &str,
        path: &str,
        body: &Value,
        region: bool,
        timeout: f64,
    ) -> Result<Value, Halt> {
        let bytes = serde_json::to_vec(body).map_err(|_| "Cannot encode CapCut request")?;
        let url = self.url(base, path, region);
        self.json(HttpRequest {
            method: "POST".into(),
            headers: self.headers(&url, &bytes),
            url,
            body: bytes,
            timeout,
        })
    }
    pub(crate) fn send(&self, request: HttpRequest) -> Result<Vec<u8>, Halt> {
        check_cancel(&self.cancel)?;
        let response = self.transport.send(request, Arc::clone(&self.cancel));
        check_cancel(&self.cancel)?;
        let response = response.map_err(Halt::from)?;
        if !(200..300).contains(&response.status) {
            return Err(format!("CapCut HTTP {}", response.status).into());
        }
        Ok(response.body)
    }
    pub(crate) fn json(&self, request: HttpRequest) -> Result<Value, Halt> {
        let bytes = self.send(request)?;
        let value: Value =
            serde_json::from_slice(&bytes).map_err(|_| "CapCut returned invalid JSON")?;
        if !value.is_object() {
            return Err("CapCut response must be an object".into());
        }
        if let Some(ret) = value.get("ret") {
            if !ret.is_null() && ret != 0 && ret != "0" && ret != "" {
                let code = ret
                    .as_i64()
                    .or_else(|| ret.as_str().and_then(|text| text.parse::<i64>().ok()));
                let code = code
                    .map(|code| format!(" (code {code})"))
                    .unwrap_or_default();
                return Err(format!("CapCut API rejected the request{code}; check the selected voice, language and service availability").into());
            }
        }
        if value
            .get("data")
            .is_some_and(|d| !d.is_null() && !d.is_object())
        {
            return Err("CapCut response has malformed data".into());
        }
        Ok(value)
    }
    /// Find the submitted task and reject responses naming another one.
    pub fn task(value: &Value, id: &str) -> Result<Value, Halt> {
        let rows = value["data"]["tasks"]
            .as_array()
            .ok_or("CapCut query has no tasks list")?;
        if rows.iter().any(|r| !r.is_object()) {
            return Err("Malformed CapCut task list".into());
        }
        if let Some(row) = rows.iter().find(|r| r["id"].as_str() == Some(id)) {
            return Ok(row.clone());
        }
        if rows.len() == 1 && rows[0].get("id").is_none_or(Value::is_null) {
            return Ok(rows[0].clone());
        }
        Err("CapCut returned a different or missing task".into())
    }
    /// Normalize the first nonempty primary or alternate status.
    pub fn status(task: &Value) -> String {
        ["status", "task_status"]
            .iter()
            .filter_map(|key| task[*key].as_str())
            .map(str::trim)
            .find(|s| !s.is_empty())
            .unwrap_or("")
            .to_lowercase()
    }
    /// Decode an object payload after checking terminal failure.
    pub fn payload(task: &Value) -> Result<Value, Halt> {
        Self::check_failure(task)?;
        let payload = if let Some(text) = task["payload"].as_str() {
            serde_json::from_str(text).map_err(|_| "CapCut task has invalid payload JSON")?
        } else {
            task["payload"].clone()
        };
        if !payload.is_object() {
            return Err("CapCut task payload must be an object".into());
        }
        Ok(payload)
    }
    pub(crate) fn check_failure(task: &Value) -> Result<(), Halt> {
        if FAILURE.contains(&Self::status(task).as_str()) {
            let code = ["err_code", "error_code", "code"]
                .iter()
                .filter_map(|key| {
                    task[*key].as_i64().or_else(|| {
                        task[*key]
                            .as_str()
                            .and_then(|code| code.parse::<i64>().ok())
                    })
                })
                .find(|code| *code != 0);
            match code {
                Some(40402002) => Err(INVALID_TTS_TEXT_ERROR.into()),
                Some(code) => Err(format!(
                    "CapCut task failed, was cancelled or expired (code {code})"
                )
                .into()),
                None => Err("CapCut task failed, was cancelled or expired".into()),
            }
        } else {
            Ok(())
        }
    }
    pub(crate) fn common_task(
        &self,
        payload: Value,
        req_key: &str,
        timeout: f64,
        progress: &mut dyn FnMut(super::Progress),
    ) -> Result<Value, Halt> {
        progress(super::Progress::new("submitting", 0, 1));
        let submitted_bind = uid();
        let created=self.post("/lv/v1/common_task/new",&json!({"bind_id":submitted_bind,"can_queue":true,"enter_from":if req_key=="cc_audio_subtitle_asr" {"asr"} else {"text_to_speech"},"tasks":[{"context":uid(),"payload":payload.to_string(),"req_key":req_key,"task_version":"v3"}]}),true)
            .map_err(|error| match error {
                Halt::Failed(message) => Halt::Failed(format!("CapCut create: {message}")),
                Halt::Cancelled => Halt::Cancelled,
            })?;
        let task = &created["data"]["tasks"][0];
        let id = task["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("CapCut create returned no task ID")?;
        let token = task["token"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("CapCut create returned no task token")?;
        let bind = task["bind_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or(created["data"]["bind_id"]
                .as_str()
                .filter(|s| !s.is_empty()))
            // Only a binding acknowledged by the server belongs in a query.
            // Some service versions require an empty value when none is returned.
            .unwrap_or("");
        let mut acknowledged_bind = (!bind.is_empty()).then(|| bind.to_owned());
        let start = std::time::Instant::now();
        while start.elapsed().as_secs_f64() < timeout {
            check_cancel(&self.cancel)?;
            progress(super::Progress::new("polling", 0, 1));
            let remaining = timeout - start.elapsed().as_secs_f64();
            if remaining <= 0.0 {
                break;
            }
            let result=self.post_at(BASE,"/lv/v1/common_task/query",&json!({"tasks":[{"bind_id":bind,"id":id,"token":token,"req_key":req_key,"task_version":"v3"}]}),false,remaining.min(60.0))
                .map_err(|error| match error {
                    Halt::Failed(message) => Halt::Failed(format!("CapCut query: {message}")),
                    Halt::Cancelled => Halt::Cancelled,
                })?;
            let task = Self::task(&result, id)?;
            Self::check_failure(&task)?;
            if let Some(returned) = task
                .get("bind_id")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
            {
                if acknowledged_bind
                    .as_deref()
                    .is_some_and(|expected| expected != returned)
                {
                    return Err("CapCut returned a different task binding".into());
                }
                // A binding may first be acknowledged by query, rather than create.
                acknowledged_bind = Some(returned.to_owned());
            }
            if SUCCESS.contains(&Self::status(&task).as_str()) {
                return Self::payload(&task);
            }
            super::wait(
                &self.cancel,
                (timeout - start.elapsed().as_secs_f64()).clamp(0.0, 1.0),
            )?;
        }
        Err("CapCut task timed out".into())
    }
}
