//! Linked FFmpeg MP3 encoding for cloud speech uploads; no external executable.
use crate::{
    error::{Error, Result},
    ffi,
};
use ffmpeg_the_third as ffmpeg;
use std::path::Path;

/// Encode mono 16 kHz floating-point samples, checking cancellation each frame.
pub fn write_mp3(samples: &[f32], destination: &Path, cancelled: &dyn Fn() -> bool) -> Result<()> {
    ffi::init();
    let codec = ffmpeg::encoder::find_by_name("libmp3lame").ok_or_else(|| Error::Missing {
        what: "encoder",
        name: "libmp3lame".into(),
    })?;
    let mut output =
        ffmpeg::format::output(destination).map_err(|e| ffi::fail("create MP3", destination, e))?;
    let mut encoder = ffmpeg::codec::Context::new_with_codec(codec)
        .encoder()
        .audio()
        .map_err(|e| ffi::fail("MP3 encoder", destination, e))?;
    let sample_format =
        ffmpeg::util::format::Sample::F32(ffmpeg::util::format::sample::Type::Planar);
    encoder.set_rate(16000);
    encoder.set_ch_layout(ffmpeg::util::channel_layout::ChannelLayout::MONO);
    encoder.set_format(sample_format);
    encoder.set_bit_rate(64000);
    encoder.set_time_base((1, 16000));
    if output
        .format()
        .flags()
        .contains(ffmpeg::format::Flags::GLOBAL_HEADER)
    {
        encoder.set_flags(ffmpeg::codec::Flags::GLOBAL_HEADER);
    }
    let mut encoder = encoder
        .open_as(codec)
        .map_err(|e| ffi::fail("open MP3 encoder", destination, e))?;
    {
        let mut stream = output
            .add_stream(codec)
            .map_err(|e| ffi::fail("add MP3 stream", destination, e))?;
        stream.copy_parameters_from_context(&encoder);
        stream.set_time_base((1, 16000));
    }
    output
        .write_header()
        .map_err(|e| ffi::fail("MP3 header", destination, e))?;
    let time_base = output.stream(0).expect("MP3 stream exists").time_base();
    let drain = |encoder: &mut ffmpeg::codec::encoder::audio::Encoder,
                 output: &mut ffmpeg::format::context::Output|
     -> Result<()> {
        loop {
            let mut packet = ffmpeg::Packet::empty();
            match encoder.receive_packet(&mut packet) {
                Ok(()) => {
                    packet.set_stream(0);
                    packet.rescale_ts((1, 16000), time_base);
                    packet
                        .write_interleaved(output)
                        .map_err(|e| ffi::fail("write MP3", destination, e))?;
                }
                Err(e) if ffi::is_again(&e) || e == ffmpeg::Error::Eof => break,
                Err(e) => return Err(ffi::fail("encode MP3", destination, e)),
            }
        }
        Ok(())
    };
    let size = (encoder.frame_size() as usize).max(576);
    for (index, chunk) in samples.chunks(size).enumerate() {
        if cancelled() {
            return Err(Error::Cancelled);
        }
        let mut frame = ffmpeg::util::frame::audio::Audio::new(
            sample_format,
            size,
            ffmpeg::util::channel_layout::ChannelLayoutMask::MONO,
        );
        frame.set_rate(16000);
        frame.set_pts(Some((index * size) as i64));
        frame.plane_mut::<f32>(0).fill(0.0);
        frame.plane_mut::<f32>(0)[..chunk.len()].copy_from_slice(chunk);
        encoder
            .send_frame(&frame)
            .map_err(|e| ffi::fail("feed MP3", destination, e))?;
        drain(&mut encoder, &mut output)?;
    }
    encoder
        .send_eof()
        .map_err(|e| ffi::fail("finish MP3", destination, e))?;
    drain(&mut encoder, &mut output)?;
    output
        .write_trailer()
        .map_err(|e| ffi::fail("MP3 trailer", destination, e))
}
