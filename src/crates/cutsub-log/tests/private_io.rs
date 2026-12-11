//! Logging policy stays private only for the worker doing credentialed I/O.

#[test]
fn private_io_hides_library_traces_without_muting_other_workers_or_later_logs() {
    let folder = std::env::temp_dir().join(format!("cutsub-private-log-{}", std::process::id()));
    let (filter, _) = cutsub_log::Filter::parse("all=trace");
    let opened = cutsub_log::open(cutsub_log::Config {
        folder: Some(folder.clone()),
        filter,
        platform: None,
        home: None,
    })
    .unwrap();
    cutsub_log::private_io(|| {
        log::debug!(target:"ureq::unit","fake-private-key private-subtitle");
        cutsub_log::private_io(|| log::warn!("nested-private-key"));
        std::thread::spawn(|| log::warn!("other-worker-is-visible"))
            .join()
            .unwrap();
    });
    let _ = std::panic::catch_unwind(|| cutsub_log::private_io(|| panic!("test unwind")));
    log::warn!("after-private-io-is-visible");
    log::logger().flush();
    let text = std::fs::read_to_string(opened.file.unwrap()).unwrap();
    for secret in ["fake-private-key", "private-subtitle", "nested-private-key"] {
        assert!(!text.contains(secret));
    }
    assert!(text.contains("other-worker-is-visible"));
    assert!(text.contains("after-private-io-is-visible"));
}
