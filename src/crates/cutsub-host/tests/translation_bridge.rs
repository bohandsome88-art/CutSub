//! CutSub-owned browser bridge boundaries and lifecycle.
use cutsub_host::translation::bridge::BrowserBridge;
use cutsub_translation::{
    TranslationErrorKind,
    browser::{BrowserTask, BrowserTransport},
    model::ProviderId,
};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::TcpStream,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
fn extension_id() -> String {
    use sha2::{Digest, Sha256};
    let manifest: Value =
        serde_json::from_str(include_str!("../../../../browser_extension/manifest.json")).unwrap();
    let mut der = Vec::new();
    let mut accumulator = 0u32;
    let mut bits = 0;
    for byte in manifest["key"]
        .as_str()
        .unwrap()
        .bytes()
        .take_while(|b| *b != b'=')
    {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("invalid extension public key"),
        };
        accumulator = (accumulator << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            der.push((accumulator >> bits) as u8);
        }
    }
    Sha256::digest(der)
        .iter()
        .copied()
        .take(16)
        .flat_map(|b| [char::from(b'a' + (b >> 4)), char::from(b'a' + (b & 15))])
        .collect()
}

fn http(
    b: &BrowserBridge,
    token: Option<&str>,
    path: &str,
    body: Option<Value>,
    extra: &str,
) -> (u16, Value) {
    let mut s = TcpStream::connect(b.address()).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let raw = body.as_ref().map_or(String::new(), Value::to_string);
    let auth = token.map_or(String::new(), |t| format!("X-CutSub-Token: {t}\r\n"));
    write!(s,"{} {} HTTP/1.1\r\nHost: {}\r\nX-CutSub-Protocol: 1\r\n{}{}Content-Length: {}\r\nConnection: close\r\n\r\n{}",if body.is_some() || path == "/connect" {"POST"}else{"GET"},path,b.address(),auth,extra,raw.len(),raw).unwrap();
    let mut bytes = vec![];
    s.read_to_end(&mut bytes).unwrap_or_else(|e| {
        panic!(
            "read failed {e:?}; response={:?}",
            String::from_utf8_lossy(&bytes)
        )
    });
    let text = String::from_utf8(bytes).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    (
        head.split_whitespace().nth(1).unwrap().parse().unwrap(),
        serde_json::from_str(body).unwrap(),
    )
}
#[test]
fn browser_extension_connects_automatically_without_a_manual_code() {
    let bridge = BrowserBridge::bind(0).unwrap();
    let extension = extension_id();
    for origin in [
        format!("Origin: chrome-extension://{extension}\r\n"),
        String::new(),
    ] {
        let headers = format!("{origin}X-CutSub-Extension: {extension}\r\n");
        let (code, connection) = http(&bridge, None, "/connect", None, &headers);
        assert_eq!(code, 200, "{connection}");
        assert_eq!(connection["protocol"], "cutsub-browser-v1");
        let token = connection["token"].as_str().unwrap();
        assert_eq!(token.len(), 64);
        assert!(!connection["instance"].as_str().unwrap().is_empty());
        assert_eq!(http(&bridge, Some(token), "/heartbeat", None, "").0, 200);
    }
    assert_eq!(http(&bridge, None, "/poll", None, "").0, 401);
}

#[test]
fn automatic_connection_rejects_web_pages_and_mismatched_extension_identity() {
    let bridge = BrowserBridge::bind(0).unwrap();
    for headers in [
        String::new(),
        format!(
            "Origin: https://example.com\r\nX-CutSub-Extension: {}\r\n",
            "a".repeat(32)
        ),
        format!(
            "Origin: chrome-extension://{}\r\nX-CutSub-Extension: {}\r\n",
            "a".repeat(32),
            "b".repeat(32)
        ),
        "X-CutSub-Extension: invalid\r\n".into(),
    ] {
        let (code, body) = http(&bridge, None, "/connect", None, &headers);
        assert_eq!(code, 403, "{body}");
        assert!(body.get("token").is_none());
    }
}

#[test]
fn automatic_connection_rejects_an_unrelated_extension_with_a_matching_origin() {
    let bridge = BrowserBridge::bind(0).unwrap();
    let unrelated = "b".repeat(32);
    let headers =
        format!("Origin: chrome-extension://{unrelated}\r\nX-CutSub-Extension: {unrelated}\r\n");
    let (code, body) = http(&bridge, None, "/connect", None, &headers);
    assert_eq!(
        code, 403,
        "an unrelated extension obtained a session credential"
    );
    assert!(body.get("token").is_none());
}

fn task(n: usize) -> BrowserTask {
    BrowserTask {
        job_id: "job".into(),
        conversation: format!("worker-{n}"),
        provider: ProviderId::BrowserChatGpt,
        prompt: format!("private source {n}"),
        expected_cues: 1,
        timeout: Duration::from_secs(3),
        fresh_chat: true,
        isolated: false,
    }
}
fn poll(b: &BrowserBridge, token: &str) -> Value {
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        let (_, v) = http(b, Some(token), "/poll", None, "");
        if v["has_task"] == true {
            return v["task"].clone();
        }
        assert!(Instant::now() < until, "no queued browser task");
        std::thread::sleep(Duration::from_millis(5));
    }
}
#[test]
fn browser_bridge_authentication_origin_and_protocol_protect_task_reads() {
    let b = BrowserBridge::bind(0).unwrap();
    let t = b.pairing_code();
    assert!(t.len() >= 64);
    assert_eq!(http(&b, None, "/poll", None, "").0, 401);
    assert_eq!(http(&b, Some("wrong"), "/poll", None, "").0, 401);
    assert_eq!(
        http(
            &b,
            Some(&t),
            "/poll",
            None,
            "Origin: https://evil.example\r\n"
        )
        .0,
        403
    );
    let (code, v) = http(&b, Some(&t), "/heartbeat", None, "");
    assert_eq!(code, 200);
    assert_eq!(v["protocol"], "cutsub-browser-v1");
    assert!(b.connected());
}
#[test]
fn browser_bridge_round_trip_is_owned_and_complete() {
    let b = BrowserBridge::bind(0).unwrap();
    let t = b.pairing_code();
    http(&b, Some(&t), "/heartbeat", None, "");
    let worker = b.clone();
    let j = std::thread::spawn(move || worker.request(task(1), &AtomicBool::new(false)));
    let p = poll(&b, &t);
    assert_eq!(p["platform"], "chatgpt");
    assert_eq!(p["prompt"], "private source 1");
    assert_eq!(p["temporary_chat"], true);
    let (code, _) = http(
        &b,
        Some(&t),
        "/result",
        Some(
            json!({"task_id":p["id"],"success":true,"text":"1. Reply","completed":true,"temporary_chat":true}),
        ),
        "",
    );
    assert_eq!(code, 200);
    assert_eq!(j.join().unwrap().unwrap().text, "1. Reply");
}

#[test]
fn single_browser_session_is_not_forced_into_a_parallel_worker_window() {
    let b = BrowserBridge::bind(0).unwrap();
    let token = b.pairing_code();
    http(&b, Some(&token), "/heartbeat", None, "");
    let worker = b.clone();
    let join = std::thread::spawn(move || worker.request(task(1), &AtomicBool::new(false)));
    let wire = poll(&b, &token);
    http(
        &b,
        Some(&token),
        "/result",
        Some(
            json!({"task_id":wire["id"],"success":true,"text":"1. Reply","completed":true,"temporary_chat":true}),
        ),
        "",
    );
    join.join().unwrap().unwrap();
    assert_eq!(
        wire["isolated"], false,
        "a one-tab job must use CapCap's sequential session path"
    );
    assert_eq!(wire["keep_open"], false);
}

fn completed_task(b: &Arc<BrowserBridge>, token: &str, task: BrowserTask) -> Value {
    let worker = b.clone();
    let join = std::thread::spawn(move || worker.request(task, &AtomicBool::new(false)));
    let wire = poll(b, token);
    assert_eq!(http(b, Some(token), "/result", Some(json!({"task_id":wire["id"],"success":true,"text":"1. Reply","completed":true,"temporary_chat":true})), "").0, 200);
    join.join().unwrap().unwrap();
    wire
}

#[test]
fn browser_worker_is_retained_between_batches_and_cleaned_once_at_job_end() {
    let b = BrowserBridge::bind(0).unwrap();
    let token = b.pairing_code();
    http(&b, Some(&token), "/heartbeat", None, "");
    let mut first = task(1);
    first.isolated = true;
    let second = first.clone();
    let a = completed_task(&b, &token, first);
    let c = completed_task(&b, &token, second);
    assert_eq!(a["session_id"], c["session_id"]);
    assert_eq!(
        http(&b, Some(&token), "/poll", None, "").1["has_task"],
        false
    );
    b.finish_job("job");
    let cleanup = poll(&b, &token);
    assert_eq!(cleanup["type"], "cleanup_session");
    assert_eq!(cleanup["session_id"], a["session_id"]);
    assert_eq!(cleanup["close_owned"], true);
    assert_eq!(
        http(&b, Some(&token), "/poll", None, "").1["has_task"],
        false
    );
}

#[test]
fn sequential_browser_job_cleanup_preserves_borrowed_tabs() {
    let b = BrowserBridge::bind(0).unwrap();
    let token = b.pairing_code();
    http(&b, Some(&token), "/heartbeat", None, "");
    let wire = completed_task(&b, &token, task(1));
    b.finish_job("job");
    let cleanup = poll(&b, &token);
    assert_eq!(cleanup["session_id"], wire["session_id"]);
    assert_eq!(cleanup["platform"], "chatgpt");
    assert_eq!(
        cleanup["close_owned"], false,
        "sequential borrowed user tabs must be reset, never closed"
    );
}

#[test]
fn ending_browser_job_cancels_waiters_and_rejects_late_results() {
    let b = BrowserBridge::bind(0).unwrap();
    let token = b.pairing_code();
    http(&b, Some(&token), "/heartbeat", None, "");
    let worker = b.clone();
    let join = std::thread::spawn(move || worker.request(task(1), &AtomicBool::new(false)));
    let wire = poll(&b, &token);
    b.finish_job("job");
    assert_eq!(
        join.join().unwrap().unwrap_err().kind,
        TranslationErrorKind::Cancelled
    );
    assert_eq!(http(&b, Some(&token), "/result", Some(json!({"task_id":wire["id"],"success":true,"text":"late","completed":true,"temporary_chat":true})), "").0, 410);
}

#[test]
fn reviewed_browser_job_reuses_context_but_keeps_native_task_identity_separate() {
    let b = BrowserBridge::bind(0).unwrap();
    let token = b.pairing_code();
    http(&b, Some(&token), "/heartbeat", None, "");
    let mut analysis = task(1);
    analysis.job_id = "analysis-generation".into();
    analysis.conversation = "analysis-generation:single:BrowserChatGpt".into();
    analysis.expected_cues = 0;
    analysis.fresh_chat = false;
    let context = completed_task(&b, &token, analysis);
    b.resume_job("analysis-generation", "approved-generation");
    let mut batch = task(2);
    batch.job_id = "approved-generation".into();
    batch.conversation = "approved-generation:single:BrowserChatGpt".into();
    batch.fresh_chat = false;
    let translated = completed_task(&b, &token, batch);
    assert_eq!(context["session_id"], translated["session_id"]);
    assert_eq!(context["job_id"], translated["job_id"]);
    assert_ne!(context["id"], translated["id"]);
    assert_eq!(http(&b, Some(&token), "/result", Some(json!({"task_id":context["id"],"success":true,"text":"stale","completed":true,"temporary_chat":true})), "").0, 410);
    b.finish_job("approved-generation");
    assert_eq!(poll(&b, &token)["session_id"], context["session_id"]);
    assert_eq!(
        http(&b, Some(&token), "/poll", None, "").1["has_task"],
        false
    );
}
#[test]
fn browser_bridge_cancelled_task_rejects_late_result() {
    let b = BrowserBridge::bind(0).unwrap();
    let t = b.pairing_code();
    http(&b, Some(&t), "/heartbeat", None, "");
    let c = Arc::new(AtomicBool::new(false));
    let flag = c.clone();
    let worker = b.clone();
    let j = std::thread::spawn(move || worker.request(task(1), &flag));
    let p = poll(&b, &t);
    c.store(true, Ordering::Release);
    assert_eq!(
        j.join().unwrap().unwrap_err().kind,
        TranslationErrorKind::Cancelled
    );
    let (code, _) = http(
        &b,
        Some(&t),
        "/result",
        Some(
            json!({"task_id":p["id"],"success":true,"text":"late","completed":true,"temporary_chat":true}),
        ),
        "",
    );
    assert_eq!(code, 410);
}
#[test]
fn four_workers_and_reversed_replies_do_not_cross() {
    let b = BrowserBridge::bind(0).unwrap();
    let t = b.pairing_code();
    http(&b, Some(&t), "/heartbeat", None, "");
    let jobs = (0..4)
        .map(|n| {
            let b = b.clone();
            std::thread::spawn(move || {
                (n, b.request(task(n), &AtomicBool::new(false)).unwrap().text)
            })
        })
        .collect::<Vec<_>>();
    let mut seen = vec![];
    for _ in 0..4 {
        seen.push(poll(&b, &t));
    }
    let mut ids = seen
        .iter()
        .map(|v| v["id"].as_str().unwrap())
        .collect::<Vec<_>>();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 4);
    for p in seen.iter().rev() {
        let text = p["prompt"].as_str().unwrap();
        http(
            &b,
            Some(&t),
            "/result",
            Some(
                json!({"task_id":p["id"],"success":true,"text":text,"completed":true,"temporary_chat":true}),
            ),
            "",
        );
    }
    for j in jobs {
        let (n, text) = j.join().unwrap();
        assert_eq!(text, format!("private source {n}"));
    }
}

#[test]
fn browser_bridge_accepts_fragmented_http_headers_within_deadline() {
    let bridge = BrowserBridge::bind(0).unwrap();
    let mut stream = TcpStream::connect(bridge.address()).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    stream.write_all(b"GET /heart").unwrap();
    std::thread::sleep(Duration::from_millis(40));
    write!(stream,"beat HTTP/1.1\r\nHost: {}\r\nX-CutSub-Token: {}\r\nX-CutSub-Protocol: 1\r\nContent-Length: 0\r\n\r\n",bridge.address(),bridge.pairing_code()).unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
}

#[test]
fn browser_bridge_refuses_wrong_versions_and_oversized_bodies() {
    let bridge = BrowserBridge::bind(0).unwrap();
    for (version, length, expected) in [("99", 0, "409"), ("1", 1_048_577, "413")] {
        let mut stream = TcpStream::connect(bridge.address()).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        write!(stream,"POST /result HTTP/1.1\r\nHost: {}\r\nX-CutSub-Token: {}\r\nX-CutSub-Protocol: {version}\r\nContent-Length: {length}\r\n\r\n",bridge.address(),bridge.pairing_code()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert_eq!(response.split_whitespace().nth(1), Some(expected));
    }
}

#[test]
fn browser_bridge_stops_pending_translation_when_the_browser_heartbeat_disappears() {
    let bridge = BrowserBridge::bind(0).unwrap();
    let token = bridge.pairing_code();
    http(&bridge, Some(&token), "/heartbeat", None, "");
    let worker = bridge.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = cancel.clone();
    let (send, receive) = std::sync::mpsc::channel();
    let join = std::thread::spawn(move || {
        let mut input = task(1);
        input.timeout = Duration::from_secs(60);
        send.send(worker.request(input, &worker_cancel)).unwrap();
    });
    let wire = poll(&bridge, &token);
    let began = Instant::now();
    let result = receive.recv_timeout(Duration::from_secs(12));
    cancel.store(true, Ordering::Release);
    join.join().unwrap();
    let failure = result
        .expect("browser closure still waits for the full translation timeout")
        .unwrap_err();
    assert_eq!(failure.kind, TranslationErrorKind::Unavailable);
    assert!(failure.message.to_lowercase().contains("connection"));
    assert!(began.elapsed() < Duration::from_secs(13));
    let (_, status) = http(&bridge, Some(&token), "/status", None, "");
    assert_eq!(status["sync_state"]["is_translating"], false);
    let (code, _) = http(
        &bridge,
        Some(&token),
        "/result",
        Some(
            json!({"task_id":wire["id"],"success":true,"text":"late","completed":true,"temporary_chat":true}),
        ),
        "",
    );
    assert_eq!(code, 410);
}
