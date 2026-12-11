// SPDX-License-Identifier: AGPL-3.0-or-later
//! Authenticated CutSub-only browser bridge. Enqueue is in-process, never HTTP.
use cutsub_translation::{
    TranslationError, TranslationErrorKind as Kind,
    browser::{BrowserReply, BrowserTask, BrowserTransport},
    model::ProviderId,
    transport::check_cancel,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

const BODY_LIMIT: usize = 1024 * 1024;
const PROTOCOL: &str = "cutsub-browser-v1";
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(10);
// Derived from the bundled extension manifest's public key; portable installs
// retain one browser identity instead of trusting every installed extension.
const EXTENSION_ID: &str = "ibjhnbekbflnachedmijigciebeaihnl";
struct Pending {
    task: Value,
    result: Option<Result<BrowserReply, TranslationError>>,
}
struct BrowserSession {
    platform: &'static str,
    isolated: bool,
}
#[derive(Default)]
struct State {
    tasks: BTreeMap<String, Pending>,
    queue: VecDeque<String>,
    cleanup: VecDeque<Value>,
    cancelled: VecDeque<String>,
    seen: Option<Instant>,
    sessions: BTreeMap<String, BTreeMap<String, BrowserSession>>,
    job_roots: BTreeMap<String, String>,
}
/// One process-local bridge; its secret is never written into project/settings files.
pub struct BrowserBridge {
    address: SocketAddr,
    token: String,
    instance: String,
    next: AtomicU64,
    state: Mutex<State>,
    changed: Condvar,
}
fn error(kind: Kind, message: &str) -> TranslationError {
    TranslationError::new(kind, message)
}
impl BrowserBridge {
    /// Bind loopback only. Port zero is useful for isolated tests; the app uses 18766.
    pub fn bind(port: u16) -> Result<Arc<Self>, TranslationError> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).map_err(|_| {
            error(
                Kind::Unavailable,
                "Cannot start the CutSub browser bridge; its loopback port may be in use.",
            )
        })?;
        listener
            .set_nonblocking(true)
            .map_err(|_| error(Kind::Unavailable, "Cannot configure the browser bridge."))?;
        let address = listener
            .local_addr()
            .map_err(|_| error(Kind::Unavailable, "Cannot read the bridge address."))?;
        let mut random = [0u8; 40];
        getrandom::fill(&mut random).map_err(|_| {
            error(
                Kind::Unavailable,
                "Cannot create a secure browser pairing code.",
            )
        })?;
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let bridge = Arc::new(Self {
            address,
            token: hex(&random[..32]),
            instance: hex(&random[32..]),
            next: AtomicU64::new(1),
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
        });
        let weak = Arc::downgrade(&bridge);
        std::thread::Builder::new()
            .name("cutsub-browser-bridge".into())
            .spawn(move || {
                while let Some(bridge) = weak.upgrade() {
                    match listener.accept() {
                        Ok((stream, peer)) if peer.ip().is_loopback() => bridge.serve(stream),
                        Ok(_) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                        Err(_) => break,
                    }
                    drop(bridge);
                    std::thread::sleep(Duration::from_millis(5));
                }
            })
            .map_err(|_| error(Kind::Unavailable, "Cannot start the browser bridge worker."))?;
        Ok(bridge)
    }
    /// Loopback address, with the actual bound port.
    pub fn address(&self) -> SocketAddr {
        self.address
    }
    /// Session credential; the extension obtains it through automatic connection.
    pub fn pairing_code(&self) -> String {
        self.token.clone()
    }
    /// A recently authenticated background extension heartbeat has been received.
    pub fn connected(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .seen
            .is_some_and(|s| s.elapsed() < CONNECTION_TIMEOUT)
    }
    fn session(&self, conversation: &str) -> String {
        format!("{}:{conversation}", self.instance)
    }
    /// Carry the reviewed browser conversation into a new immutable UI ticket.
    /// Native task IDs and UI generations remain distinct and are never aliased.
    pub fn resume_job(&self, previous: &str, next: &str) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let root = state
            .job_roots
            .get(previous)
            .cloned()
            .unwrap_or_else(|| previous.into());
        if state.sessions.contains_key(&root) {
            state.job_roots.insert(next.into(), root);
        }
    }
    fn enqueue_cleanup(&self, state: &mut State, session: String, info: BrowserSession) {
        if state.cleanup.len() < 16 {
            state.cleanup.push_back(json!({"id":format!("cleanup-{}-{}",self.instance,self.next.fetch_add(1,Ordering::Relaxed)),"type":"cleanup_session","session_id":session,"platform":info.platform,"temporary_chat":true,"close_owned":info.isolated,"isolated":info.isolated}));
        }
    }
    fn cancel(&self, id: &str) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.tasks.remove(id);
        s.queue.retain(|q| q != id);
        s.cancelled.push_back(id.into());
        while s.cancelled.len() > 256 {
            s.cancelled.pop_front();
        }
        self.changed.notify_all();
    }
    fn serve(&self, mut stream: TcpStream) {
        // Winsock accepts inherit the listener's nonblocking mode. A partial
        // HTTP header must wait for the next packet, not close on WouldBlock.
        if stream.set_nonblocking(false).is_err() {
            return;
        }
        let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
        let until = Instant::now() + Duration::from_secs(2);
        let mut bytes = Vec::new();
        let mut buf = [0u8; 1024];
        let end = loop {
            if let Some(at) = bytes.windows(4).position(|b| b == b"\r\n\r\n") {
                break at + 4;
            }
            if bytes.len() > 16 * 1024 || Instant::now() >= until {
                return self.respond(&mut stream, 413, json!({"error":"header limit"}), None);
            }
            match stream.read(&mut buf) {
                Ok(0) | Err(_) => return,
                Ok(n) => bytes.extend_from_slice(&buf[..n]),
            }
        };
        let Ok(head) = std::str::from_utf8(&bytes[..end]) else {
            return;
        };
        let mut lines = head.split("\r\n");
        let mut first = lines.next().unwrap_or("").split_whitespace();
        let method = first.next().unwrap_or("").to_owned();
        let path = first
            .next()
            .unwrap_or("")
            .split('?')
            .next()
            .unwrap_or("")
            .to_owned();
        let mut headers = BTreeMap::new();
        for line in lines.filter(|s| !s.is_empty()) {
            let Some((k, v)) = line.split_once(':') else {
                return;
            };
            if headers
                .insert(k.to_ascii_lowercase(), v.trim().to_owned())
                .is_some()
            {
                return self.respond(&mut stream, 400, json!({"error":"duplicate header"}), None);
            }
        }
        if headers.get("host") != Some(&self.address.to_string()) {
            return self.respond(&mut stream, 403, json!({"error":"host rejected"}), None);
        }
        let origin = headers.get("origin").cloned();
        if origin.as_deref().is_some_and(|o| !valid_origin(o)) {
            return self.respond(&mut stream, 403, json!({"error":"origin rejected"}), None);
        }
        if method == "OPTIONS" {
            return self.respond(
                &mut stream,
                200,
                json!({"protocol":PROTOCOL}),
                origin.as_deref(),
            );
        }
        if headers.get("x-cutsub-protocol").map(String::as_str) != Some("1") {
            return self.respond(
                &mut stream,
                409,
                json!({"error":"extension protocol mismatch","protocol":PROTOCOL}),
                origin.as_deref(),
            );
        }
        if headers.contains_key("transfer-encoding") {
            return self.respond(
                &mut stream,
                400,
                json!({"error":"unsupported encoding"}),
                origin.as_deref(),
            );
        }
        let length = match headers
            .get("content-length")
            .map(|s| s.parse::<usize>())
            .transpose()
        {
            Ok(n) => n.unwrap_or(0),
            Err(_) => {
                return self.respond(
                    &mut stream,
                    400,
                    json!({"error":"invalid length"}),
                    origin.as_deref(),
                );
            }
        };
        if length > BODY_LIMIT {
            return self.respond(
                &mut stream,
                413,
                json!({"error":"body limit"}),
                origin.as_deref(),
            );
        }
        while bytes.len() < end + length {
            if Instant::now() >= until {
                return;
            }
            let size = buf.len().min(end + length - bytes.len());
            match stream.read(&mut buf[..size]) {
                Ok(0) | Err(_) => return,
                Ok(n) => bytes.extend_from_slice(&buf[..n]),
            }
        }
        if method == "POST" && path == "/connect" {
            let extension = headers.get("x-cutsub-extension").map_or("", String::as_str);
            let expected_origin = format!("chrome-extension://{extension}");
            if extension != EXTENSION_ID || origin.as_deref().is_some_and(|o| o != expected_origin)
            {
                return self.respond(
                    &mut stream,
                    403,
                    json!({"error":"extension identity required"}),
                    origin.as_deref(),
                );
            }
            return self.respond(
                &mut stream,
                200,
                json!({"protocol":PROTOCOL,"token":self.token,"instance":self.instance}),
                origin.as_deref(),
            );
        }
        let supplied = headers.get("x-cutsub-token").map_or("", String::as_str);
        if !same_secret(supplied.as_bytes(), self.token.as_bytes()) {
            return self.respond(
                &mut stream,
                401,
                json!({"error":"connection required"}),
                origin.as_deref(),
            );
        }
        let (code, out) = if method == "GET"
            && matches!(path.as_str(), "/heartbeat" | "/poll" | "/status")
        {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if path != "/status" {
                s.seen = Some(Instant::now());
            }
            let mut task = None;
            if path == "/poll" {
                task = s.cleanup.pop_front();
                if task.is_none() {
                    while let Some(id) = s.queue.pop_front() {
                        if let Some(p) = s.tasks.get(&id) {
                            task = Some(p.task.clone());
                            break;
                        }
                    }
                }
            }
            (
                200,
                json!({"protocol":PROTOCOL,"has_task":task.is_some(),"task":task,"canceled_task_ids":s.cancelled,"sync_state":{"platform_label":"CutSub Web AI","is_translating":!s.tasks.is_empty(),"temporary_chat":true,"status_text":if s.tasks.is_empty(){"Ready"}else{"Browser translation running"}}}),
            )
        } else if method == "POST" && path == "/result" {
            let body = serde_json::from_slice::<Value>(&bytes[end..end + length]);
            match body {
                Ok(v) => {
                    let id = v["task_id"].as_str().unwrap_or("");
                    let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(p) = s.tasks.get_mut(id) {
                        if p.result.is_some() {
                            (410, json!({"error":"already completed"}))
                        } else {
                            let result = if v["success"] == true {
                                match v["text"].as_str() {
                                    Some(text) => Ok(BrowserReply {
                                        text: text.into(),
                                        completed: v["completed"] == true,
                                        temporary_chat: v["temporary_chat"] == true,
                                    }),
                                    None => {
                                        Err(error(Kind::InvalidOutput, "Browser returned no text."))
                                    }
                                }
                            } else {
                                Err(error(
                                    Kind::Unavailable,
                                    "Browser translation failed. Check the browser login and the extension status.",
                                ))
                            };
                            p.result = Some(result);
                            self.changed.notify_all();
                            (200, json!({"ok":true}))
                        }
                    } else {
                        (410, json!({"error":"unknown or cancelled task"}))
                    }
                }
                Err(_) => (400, json!({"error":"invalid JSON"})),
            }
        } else {
            (404, json!({"error":"unknown bridge endpoint"}))
        };
        self.respond(&mut stream, code, out, origin.as_deref());
    }
    fn respond(&self, stream: &mut TcpStream, code: u16, body: Value, origin: Option<&str>) {
        let text = body.to_string();
        let cors=origin.map_or(String::new(),|o|format!("Access-Control-Allow-Origin: {o}\r\nAccess-Control-Allow-Headers: X-CutSub-Token, X-CutSub-Protocol, X-CutSub-Extension, Content-Type\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nVary: Origin\r\n"));
        let _ = write!(
            stream,
            "HTTP/1.1 {code} Reply\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n{cors}\r\n{text}",
            text.len()
        );
    }
}
fn same_secret(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for (i, value) in b.iter().enumerate() {
        diff |= usize::from(a.get(i).copied().unwrap_or(0) ^ value);
    }
    diff == 0
}
fn valid_origin(o: &str) -> bool {
    o.strip_prefix("chrome-extension://")
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|c| (b'a'..=b'p').contains(&c)))
}
impl BrowserTransport for BrowserBridge {
    fn request(
        &self,
        task: BrowserTask,
        cancel: &AtomicBool,
    ) -> Result<BrowserReply, TranslationError> {
        check_cancel(cancel)?;
        if !matches!(
            task.provider,
            ProviderId::BrowserGemini | ProviderId::BrowserChatGpt
        ) {
            return Err(error(Kind::Configuration, "Choose a browser provider."));
        }
        if !self.connected() {
            return Err(error(
                Kind::Unavailable,
                "Open CutSub and enable its browser extension before translating.",
            ));
        }
        if task.prompt.len() > BODY_LIMIT / 2 {
            return Err(error(
                Kind::Configuration,
                "The browser prompt exceeds the bridge limit.",
            ));
        }
        let deadline = Instant::now()
            .checked_add(task.timeout)
            .ok_or_else(|| error(Kind::Configuration, "Invalid browser timeout."))?;
        let id = format!(
            "{}-{}",
            self.instance,
            self.next.fetch_add(1, Ordering::Relaxed)
        );
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.tasks.len() >= 4 {
            return Err(error(
                Kind::Unavailable,
                "The four browser workers are busy.",
            ));
        }
        let root = state
            .job_roots
            .entry(task.job_id.clone())
            .or_insert_with(|| task.job_id.clone())
            .clone();
        let suffix = task
            .conversation
            .strip_prefix(&task.job_id)
            .unwrap_or(&task.conversation);
        let session = self.session(&format!("{root}:{suffix}"));
        let platform = if task.provider == ProviderId::BrowserGemini {
            "gemini"
        } else {
            "chatgpt"
        };
        state.sessions.entry(root.clone()).or_default().insert(
            session.clone(),
            BrowserSession {
                platform,
                isolated: task.isolated,
            },
        );
        let wire = json!({"id":id,"job_id":root,"type":"translate","operation":if task.expected_cues==0{"context"}else{"batch"},"platform":platform,"prompt":task.prompt,"session_id":session,"temporary_chat":true,"isolated":task.isolated,"keep_open":task.isolated,"new_chat":task.fresh_chat,"expected_cues":task.expected_cues,"timeout":task.timeout.as_secs_f64()});
        state.tasks.insert(
            id.clone(),
            Pending {
                task: wire,
                result: None,
            },
        );
        state.queue.push_back(id.clone());
        loop {
            if let Err(e) = check_cancel(cancel) {
                drop(state);
                self.cancel(&id);
                return Err(e);
            }
            if Instant::now() >= deadline {
                drop(state);
                self.cancel(&id);
                return Err(error(Kind::Timeout, "Browser translation timed out."));
            }
            if let Some(result) = state.tasks.get_mut(&id).and_then(|p| p.result.take()) {
                state.tasks.remove(&id);
                return result;
            }
            if state
                .seen
                .is_none_or(|seen| seen.elapsed() >= CONNECTION_TIMEOUT)
            {
                drop(state);
                self.cancel(&id);
                return Err(error(
                    Kind::Unavailable,
                    "Browser connection lost. Reopen the browser and reconnect the CutSub extension.",
                ));
            }
            state = self
                .changed
                .wait_timeout(state, Duration::from_millis(20))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
    fn close_session(&self, conversation: &str) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let session = self.session(conversation);
        let info = state
            .sessions
            .values_mut()
            .find_map(|sessions| sessions.remove(&session));
        if let Some(info) = info {
            self.enqueue_cleanup(&mut state, session, info);
        }
    }
    fn finish_job(&self, job_id: &str) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let root = state
            .job_roots
            .get(job_id)
            .cloned()
            .unwrap_or_else(|| job_id.into());
        let ids = state
            .tasks
            .iter()
            .filter(|(_, pending)| pending.task["job_id"].as_str() == Some(root.as_str()))
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in ids {
            if let Some(pending) = state.tasks.get_mut(&id) {
                pending.result = Some(Err(error(Kind::Cancelled, "Browser job ended.")));
            }
            state.queue.retain(|queued| queued != &id);
            state.cancelled.push_back(id);
        }
        while state.cancelled.len() > 256 {
            state.cancelled.pop_front();
        }
        if let Some(sessions) = state.sessions.remove(&root) {
            for (session, info) in sessions {
                self.enqueue_cleanup(&mut state, session, info);
            }
        }
        state.job_roots.retain(|_, value| value != &root);
        self.changed.notify_all();
    }
}
