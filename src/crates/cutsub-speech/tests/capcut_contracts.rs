use cutsub_speech::capcut::{Settings, normalize_language, signing, voices};

#[test]
fn settings_and_languages_are_bounded() {
    let mut settings = Settings::default();
    assert_eq!(settings.chunk_seconds, 600.0);
    assert_eq!(settings.overlap_seconds, 2.0);
    assert_eq!(settings.workers, 5);
    assert!(settings.validate().is_ok());
    settings.overlap_seconds = 600.0;
    assert!(settings.validate().is_err());
    settings.overlap_seconds = f64::NAN;
    assert!(settings.validate().is_err());
    assert_eq!(normalize_language(Some("vi")).unwrap(), "vi-VN");
    assert_eq!(normalize_language(Some("en_GB")).unwrap(), "en-GB");
    assert_eq!(normalize_language(None).unwrap(), "auto");
    assert!(normalize_language(Some("invalid")).is_err());
}

#[test]
fn catalog_is_embedded_and_has_stable_service_ids() {
    let catalog = voices().unwrap();
    assert!(catalog.len() > 100);
    let voice = catalog
        .iter()
        .find(|v| v.id == "capcut:BV421_vivn_streaming")
        .unwrap();
    assert!(!voice.resource_id.is_empty());
    assert!(
        catalog
            .iter()
            .all(|v| !v.voice_type.to_lowercase().contains("neural"))
    );
    let ids: std::collections::HashSet<_> = catalog.iter().map(|v| &v.id).collect();
    assert_eq!(ids.len(), catalog.len());
}

#[test]
fn signing_preserves_utf8_and_escapes_ssml() {
    assert_eq!(
        signing::escape_xml("Tôi & bạn <\"'>"),
        "Tôi &amp; bạn &lt;&quot;&apos;&gt;"
    );
    assert_eq!(signing::md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
    assert_eq!(
        signing::sign_header(
            "https://example.test/lv/v1/common_task/new?a=b",
            "8.7.0",
            "1",
            "2",
            "3"
        ),
        signing::md5_hex(b"9e2c|ask/new|3|8.7.0|1|2|11ac")
    );
}

#[test]
fn source_relative_caption_time_does_not_add_source_trim() {
    use cutsub_speech::capcut::caption_time;
    assert_eq!(caption_time(30.0, 2.0, 2.0).unwrap(), 31.0);
    assert_eq!(caption_time(30.0, 2.0, 0.5).unwrap(), 34.0);
    assert!(caption_time(30.0, 2.0, -1.0).is_err());
    assert!(caption_time(30.0, 2.0, f64::NAN).is_err());
}

#[test]
fn tts_settings_keep_capcap_defaults_and_are_independent_of_stt() {
    let legacy: Settings = serde_json::from_value(serde_json::json!({"workers": 2})).unwrap();
    assert_eq!(legacy.tts_batch_size, 30);
    assert_eq!(legacy.tts_workers, 30);
    assert_eq!(legacy.workers, 2);
    for value in [0, 61, usize::MAX] {
        assert!(
            Settings {
                tts_batch_size: value,
                ..Settings::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            Settings {
                tts_workers: value,
                ..Settings::default()
            }
            .validate()
            .is_err()
        );
    }
    let settings = Settings {
        tts_batch_size: 4,
        tts_workers: 15,
        ..legacy
    };
    assert!(settings.validate().is_ok());
    let saved = serde_json::to_value(&settings).unwrap();
    assert_eq!(saved["ttsBatchSize"], 4);
    assert_eq!(saved["ttsWorkers"], 15);
    let restored: Settings = serde_json::from_value(saved).unwrap();
    assert_eq!(
        (
            restored.tts_batch_size,
            restored.tts_workers,
            restored.workers
        ),
        (4, 15, 2)
    );
}
