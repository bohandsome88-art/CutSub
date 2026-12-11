//! Behavioral batch scheduling tests with synthetic service replies and real WAV decoding.
use cutsub_core::Halt;
use cutsub_speech::capcut::{Client, HttpRequest, HttpResponse, Settings, Transport, TtsRequest};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

#[derive(Default)]
struct State {
    batches: Vec<Vec<usize>>,
    tasks: HashMap<String, Vec<usize>>,
    later_finished: bool,
}
struct Server {
    state: Mutex<State>,
    changed: Condvar,
    active: AtomicUsize,
    peak: AtomicUsize,
    gate: bool,
    fail_at: Option<usize>,
    cancel_download: bool,
    wait_cancel: Option<std::sync::mpsc::Sender<()>>,
}
impl Server {
    fn new(gate: bool, fail_at: Option<usize>, cancel_download: bool) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
            active: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            gate,
            fail_at,
            cancel_download,
            wait_cancel: None,
        })
    }
}
fn response(value: Value) -> Result<HttpResponse, String> {
    Ok(HttpResponse {
        status: 200,
        body: serde_json::to_vec(&value).unwrap(),
    })
}
fn wav(index: usize) -> Vec<u8> {
    let data = vec![0_u8; (1600 + index * 160) * 2];
    let mut bytes = b"RIFF".to_vec();
    bytes.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    bytes
        .extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data");
    bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend(data);
    bytes
}
impl Transport for Server {
    fn send(&self, request: HttpRequest, cancel: Arc<AtomicBool>) -> Result<HttpResponse, String> {
        if request.url.contains("common_task/new") {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let payload: Value =
                serde_json::from_str(body["tasks"][0]["payload"].as_str().unwrap()).unwrap();
            let ssml = payload["ssml"].as_str().unwrap();
            let indices: Vec<usize> = ssml
                .split("Line ")
                .skip(1)
                .map(|part| part.split('<').next().unwrap().parse().unwrap())
                .collect();
            let id = format!("task-{}", indices[0]);
            let mut state = self.state.lock().unwrap();
            state.batches.push(indices.clone());
            state.tasks.insert(id.clone(), indices);
            let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(active, Ordering::SeqCst);
            self.changed.notify_all();
            if self.gate && state.batches.len() < 2 {
                let (next, timeout) = self
                    .changed
                    .wait_timeout_while(state, Duration::from_secs(5), |s| s.batches.len() < 2)
                    .unwrap();
                state = next;
                if timeout.timed_out() {
                    return Err("batch workers did not overlap".into());
                }
            }
            drop(state);
            return response(json!({"data":{"tasks":[{"id":id,"token":"synthetic"}]}}));
        }
        if request.url.contains("common_task/query") {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let id = body["tasks"][0]["id"].as_str().unwrap();
            let indices = self.state.lock().unwrap().tasks[id].clone();
            if self.fail_at.is_some_and(|i| indices.contains(&i)) {
                self.active.fetch_sub(1, Ordering::SeqCst);
                return response(
                    json!({"data":{"tasks":[{"id":id,"status":"failed","err_code":40402002}]}}),
                );
            }
            let rows: Vec<_> = indices
                .iter()
                .map(|i| json!({"speech_url":format!("https://audio.example.test/{i}")}))
                .collect();
            return response(
                json!({"data":{"tasks":[{"id":id,"status":"done","payload":{"audio_subtitles":rows}}]}}),
            );
        }
        if let Some(started) = &self.wait_cancel {
            let _ = started.send(());
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while !cancel.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            return Err("cancelled while downloading".into());
        }
        let index: usize = request.url.rsplit('/').next().unwrap().parse().unwrap();
        let mut state = self.state.lock().unwrap();
        if self.gate && index == 0 {
            let (next, timeout) = self
                .changed
                .wait_timeout_while(state, Duration::from_secs(5), |s| !s.later_finished)
                .unwrap();
            state = next;
            if timeout.timed_out() {
                return Err("later batch did not complete first".into());
            }
        }
        if state.tasks.values().any(|v| v.last() == Some(&index)) {
            self.active.fetch_sub(1, Ordering::SeqCst);
            if index > 0 {
                state.later_finished = true;
                self.changed.notify_all();
            }
        }
        if self.cancel_download {
            cancel.store(true, Ordering::SeqCst);
        }
        Ok(HttpResponse {
            status: 200,
            body: wav(index),
        })
    }
}
fn run(
    server: Arc<Server>,
    count: usize,
    batch: usize,
    workers: usize,
) -> (
    tempfile::TempDir,
    String,
    Result<Vec<cutsub_speech::capcut::Audio>, Halt>,
    Vec<cutsub_speech::capcut::Progress>,
) {
    let root = tempfile::tempdir().unwrap();
    let project = cutsub_host::projects::create(
        root.path().to_str().unwrap(),
        "batch",
        640,
        360,
        30,
        1,
        [0, 0, 0, 255],
    )
    .unwrap();
    let settings = Settings {
        tts_batch_size: batch,
        tts_workers: workers,
        ..Settings::default()
    };
    let client =
        Client::with_transport(&settings, false, server, Arc::new(AtomicBool::new(false))).unwrap();
    let mut events = Vec::new();
    let result = client.synthesize(
        &TtsRequest {
            texts: (0..count).map(|i| format!("Line {i}")).collect(),
            voice_id: "capcut:BV421_vivn_streaming".into(),
            speed: 1.0,
            project: project.path.clone(),
        },
        &mut |p| events.push(p),
    );
    (root, project.path, result, events)
}
#[test]
fn configured_batches_run_concurrently_and_keep_subtitle_order() {
    let server = Server::new(true, None, false);
    let (_root, _project, result, events) = run(server.clone(), 5, 2, 2);
    let audio = result.unwrap();
    assert_eq!(audio.len(), 5);
    for (i, a) in audio.iter().enumerate() {
        assert!((a.duration - (0.1 + i as f64 * 0.01)).abs() < 0.001);
    }
    let mut batches = server.state.lock().unwrap().batches.clone();
    batches.sort();
    assert_eq!(batches, vec![vec![0, 1], vec![2, 3], vec![4]]);
    assert_eq!(server.peak.load(Ordering::SeqCst), 2);
    assert!(
        events
            .iter()
            .all(|p| p.total == 5 && p.completed <= p.total)
    );
    assert!(events.windows(2).all(|p| p[0].completed <= p[1].completed));
    let last = events.last().unwrap();
    assert_eq!(
        (&*last.stage, last.completed, last.total),
        ("completed", 5, 5)
    );
}
#[test]
fn one_line_batches_respect_a_single_worker() {
    let server = Server::new(false, None, false);
    let (_root, _project, result, _) = run(server.clone(), 3, 1, 1);
    assert_eq!(result.unwrap().len(), 3);
    assert_eq!(
        server.state.lock().unwrap().batches,
        vec![vec![0], vec![1], vec![2]]
    );
    assert_eq!(server.peak.load(Ordering::SeqCst), 1);
}
#[test]
fn service_failure_stops_queued_batches_without_replay_or_partial_wavs() {
    let server = Server::new(false, Some(2), false);
    let (_root, project, result, _) = run(server.clone(), 6, 2, 1);
    assert!(result.unwrap_err().to_string().contains("40402002"));
    assert_eq!(
        server.state.lock().unwrap().batches,
        vec![vec![0, 1], vec![2, 3]]
    );
    assert_eq!(
        std::fs::read_dir(std::path::Path::new(&project).join("audio"))
            .unwrap()
            .count(),
        0
    );
}
#[test]
fn cancellation_drops_staged_audio_and_never_starts_queued_batches() {
    let server = Server::new(false, None, true);
    let (_root, project, result, _) = run(server.clone(), 3, 1, 1);
    assert!(matches!(result, Err(Halt::Cancelled)));
    assert_eq!(server.state.lock().unwrap().batches, vec![vec![0]]);
    assert_eq!(
        std::fs::read_dir(std::path::Path::new(&project).join("audio"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn external_user_cancellation_reaches_active_downloads_and_stops_queued_batches() {
    let root = tempfile::tempdir().unwrap();
    let project = cutsub_host::projects::create(
        root.path().to_str().unwrap(),
        "cancel batch",
        640,
        360,
        30,
        1,
        [0, 0, 0, 255],
    )
    .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut server = Server::new(false, None, false);
    Arc::get_mut(&mut server).unwrap().wait_cancel = Some(tx);
    let cancel = Arc::new(AtomicBool::new(false));
    let settings = Settings {
        tts_batch_size: 1,
        tts_workers: 1,
        ..Settings::default()
    };
    let client = Client::with_transport(&settings, false, server.clone(), cancel.clone()).unwrap();
    let user = std::thread::spawn(move || {
        rx.recv_timeout(Duration::from_secs(3)).unwrap();
        cancel.store(true, Ordering::SeqCst);
    });
    let result = client.synthesize(
        &TtsRequest {
            texts: vec!["Line 0".into(), "Line 1".into(), "Line 2".into()],
            voice_id: "capcut:BV421_vivn_streaming".into(),
            speed: 1.0,
            project: project.path.clone(),
        },
        &mut |_| {},
    );
    user.join().unwrap();
    assert!(matches!(result, Err(Halt::Cancelled)));
    assert_eq!(server.state.lock().unwrap().batches, vec![vec![0]]);
    assert_eq!(
        std::fs::read_dir(std::path::Path::new(&project.path).join("audio"))
            .unwrap()
            .count(),
        0
    );
}
