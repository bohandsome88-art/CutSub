//! Loopback transport and session-only profile tests; no public service.

use cutsub_host::translation::{
    profiles::ProfileLibrary, secrets::SessionSecrets, transport::TranslationHttp,
};
use cutsub_translation::{
    TranslationErrorKind as Kind,
    model::{ProviderId, ProviderProfile},
    transport::{HttpRequest, HttpTransport, NetworkPolicy, Secret, SecretStore},
};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::TcpListener,
    sync::atomic::AtomicBool,
    thread,
    time::Duration,
};

fn request(url: String) -> HttpRequest {
    HttpRequest {
        method: "POST",
        url,
        headers: BTreeMap::from([("X-CapCap-Token".into(), "fake-private-key".into())]),
        body: b"fixture subtitle".to_vec(),
        timeout: Duration::from_secs(2),
        max_response_bytes: 64,
        policy: NetworkPolicy::LocalOnly,
    }
}
fn server(response: &str) -> (String, thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let response = response.to_owned();
    let task = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut data = Vec::new();
        let mut buf = [0; 4096];
        loop {
            let n = socket.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            data.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&data);
            if let Some((headers, body)) = text.split_once("\r\n\r\n") {
                let length = headers
                    .lines()
                    .find_map(|line| {
                        line.split_once(':')
                            .filter(|(key, _)| key.eq_ignore_ascii_case("content-length"))
                            .and_then(|(_, v)| v.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                if body.len() >= length {
                    break;
                }
            }
        }
        socket.write_all(response.as_bytes()).unwrap();
        String::from_utf8(data).unwrap()
    });
    (format!("http://{address}/translate"), task)
}

#[test]
fn translation_transport_posts_once_and_returns_bounded_status() {
    let (url, server) =
        server("HTTP/1.1 401 Unauthorized\r\nContent-Length: 6\r\nConnection: close\r\n\r\ndenied");
    let response = TranslationHttp
        .send(request(url), &AtomicBool::new(false))
        .unwrap();
    assert_eq!(response.status, 401);
    assert_eq!(response.body, b"denied");
    let wire = server.join().unwrap();
    assert!(wire.contains("fixture subtitle"));
    assert!(
        wire.to_ascii_lowercase()
            .contains("x-capcap-token: fake-private-key")
    );
}
#[test]
fn translation_transport_does_not_follow_redirects_or_send_late_cancelled_requests() {
    let (url, server) = server(
        "HTTP/1.1 302 Found\r\nLocation: https://cloud.example/stolen\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(
        TranslationHttp
            .send(request(url), &AtomicBool::new(false))
            .unwrap()
            .status,
        302
    );
    server.join().unwrap();
    let error = TranslationHttp
        .send(
            request("http://127.0.0.1:1/".into()),
            &AtomicBool::new(true),
        )
        .unwrap_err();
    assert_eq!(error.kind, Kind::Cancelled);
}
#[test]
fn translation_transport_enforces_limits_and_local_only_before_connecting() {
    let (url, server) = server(
        "HTTP/1.1 200 OK\r\nContent-Length: 80\r\nConnection: close\r\n\r\naaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    );
    assert_eq!(
        TranslationHttp
            .send(request(url), &AtomicBool::new(false))
            .unwrap_err()
            .kind,
        Kind::InvalidOutput
    );
    server.join().unwrap();
    let error = TranslationHttp
        .send(
            request("https://cloud.example/private?key=fake-private-key".into()),
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert_eq!(error.kind, Kind::Configuration);
    assert!(!format!("{error:?}").contains("fake-private-key"));
}
#[test]
fn translation_transport_timeout_is_finite_and_redacted() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (_socket, _) = listener.accept().unwrap();
        thread::sleep(Duration::from_millis(160));
    });
    let mut input = request(format!("http://{address}/?subtitle=private"));
    input.timeout = Duration::from_millis(40);
    let error = TranslationHttp
        .send(input, &AtomicBool::new(false))
        .unwrap_err();
    assert_eq!(error.kind, Kind::Timeout);
    assert!(!format!("{error:?}").contains("private"));
    server.join().unwrap();
}
#[test]
fn translation_secrets_never_serialize_and_are_removed_from_session() {
    let secrets = SessionSecrets::default();
    secrets
        .insert("session:one", Secret::new("fake-private-key"))
        .unwrap();
    let mut profile = ProviderProfile::new("one", ProviderId::OpenAi);
    profile.secret_ref = Some("session:one".into());
    let mut library = ProfileLibrary::default();
    library.upsert(profile.clone()).unwrap();
    let encoded = serde_json::to_string(&library).unwrap();
    assert!(!encoded.contains("fake-private-key"));
    assert!(!format!("{secrets:?}").contains("fake-private-key"));
    let restored: ProfileLibrary = serde_json::from_str(&encoded).unwrap();
    assert_eq!(restored.get("one"), Some(&profile));
    assert_eq!(
        secrets.get("session:one").unwrap().unwrap().expose(),
        "fake-private-key"
    );
    secrets.remove("session:one").unwrap();
    assert!(secrets.get("session:one").unwrap().is_none());
}
#[test]
fn translation_profiles_reject_url_credentials_duplicate_ids_and_unknown_secret_fields() {
    let mut library = ProfileLibrary::default();
    let mut profile = ProviderProfile::new("one", ProviderId::Ollama);
    profile.base_url = Some("https://user:fake-private-key@example.com".into());
    assert!(library.upsert(profile).is_err());
    let raw = r#"{"profiles":[{"id":"one","provider":"google_web","model":null,"base_url":null,"secret_ref":null},{"id":"one","provider":"google_web","model":null,"base_url":null,"secret_ref":null}]}"#;
    assert!(serde_json::from_str::<ProfileLibrary>(raw).is_err());
    assert!(
        serde_json::from_str::<ProfileLibrary>(r#"{"profiles":[],"api_key":"fake-private-key"}"#)
            .is_err()
    );
}

#[test]
fn translation_http_logs_hide_credentials_and_subtitles_with_library_tracing() {
    let folder =
        std::env::temp_dir().join(format!("cutsub-translation-log-{}", std::process::id()));
    let (filter, _) = cutsub_log::Filter::parse("all=trace");
    let opened = cutsub_log::open(cutsub_log::Config {
        folder: Some(folder),
        filter,
        platform: None,
        home: None,
    })
    .unwrap();
    let (url, server) =
        server("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
    TranslationHttp
        .send(
            request(format!("{url}?q=private-subtitle")),
            &AtomicBool::new(false),
        )
        .unwrap();
    server.join().unwrap();
    log::info!("translation-transport-completed");
    log::logger().flush();
    let text = std::fs::read_to_string(opened.file.unwrap()).unwrap();
    assert!(text.contains("translation-transport-completed"));
    assert!(!text.contains("fake-private-key"));
    assert!(!text.contains("private-subtitle"));
    assert!(!text.contains("fixture subtitle"));
}
