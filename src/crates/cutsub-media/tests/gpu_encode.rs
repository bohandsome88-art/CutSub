// SPDX-License-Identifier: AGPL-3.0-or-later

//! Explicit hardware smoke test: run on a machine with a working encoder.

use cutsub_core::frame::Frame;
use cutsub_core::time::FrameRate;
use cutsub_media::decode::{DecodeOptions, Decoder, FrameSource};
use cutsub_media::encode::{EncodeOptions, Encoder, FrameSink, VideoCodec};

#[test]
#[ignore = "requires working H.264 and HEVC hardware encoders"]
fn gpu_exports_use_hardware_and_keep_every_frame() {
    for codec in [VideoCodec::H264, VideoCodec::Hevc] {
        let path = std::env::temp_dir().join(format!(
            "cutsub-gpu-smoke-{}-{}.mp4",
            codec.name(),
            std::process::id()
        ));
        let options = EncodeOptions {
            codec,
            hardware: true,
            ..EncodeOptions::default()
        };
        let started = std::time::Instant::now();
        let mut encoder = Encoder::create(&path, 640, 360, FrameRate::THIRTY, &options)
            .expect("opens an encoder");
        assert!(
            encoder.on_hardware(),
            "CPU fallback: {}",
            encoder.encoder_name()
        );
        let name = encoder.encoder_name().to_owned();
        for index in 0..60 {
            let mut frame = Frame::black(640, 360);
            frame.fill([40 + index * 2, 80, 120, 255]);
            encoder.write_frame(&frame).expect("GPU accepts the frame");
        }
        encoder.finish().expect("GPU finishes the video");
        drop(encoder);
        let elapsed = started.elapsed();
        let mut decoder = Decoder::open(&path, &DecodeOptions::default().in_software())
            .expect("opens the written video");
        let mut count = 0;
        while let Some(frame) = decoder.next_frame().expect("decodes") {
            assert_eq!((frame.width(), frame.height()), (640, 360));
            count += 1;
        }
        assert_eq!(count, 60, "every GPU frame decodes back");
        println!(
            "{}: {name}, {count} frames, {:.2} s",
            codec.label(),
            elapsed.as_secs_f64()
        );
        drop(decoder);
        std::fs::remove_file(path).expect("removes the closed file");
    }
}
