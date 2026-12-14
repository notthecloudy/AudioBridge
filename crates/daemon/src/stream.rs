//! Endless MP3 stream for the web receiver.
//!
//! iOS Safari suspends Web Audio while the tab is backgrounded, but a media
//! element playing an HTTP audio stream keeps decoding. It rejects the old
//! endless WAV stream outright (`MEDIA_ERR_SRC_NOT_SUPPORTED`), while MP3
//! streams play reliably in background tabs. The pump publishes every
//! assembled f32 PCM frame to a broadcast channel; this module encodes that
//! tap into a chunked `audio/mpeg` response, one MP3 encoder per listener.

use std::{convert::Infallible, sync::Arc};

use audio2mp3_core::{Bitrate, EncoderConfig, Mp3Encoder};
use axum::{
    body::Body,
    http::{HeaderValue, header},
    response::{IntoResponse, Response},
};
use bytes::Bytes;
use tokio::sync::broadcast;
use tokio_stream::{StreamExt, wrappers::BroadcastStream};

pub(crate) const SAMPLE_RATE: u32 = 48_000;
pub(crate) const CHANNELS: u16 = 2;
/// Frames a listener may fall behind before it skips to the newest audio.
pub(crate) const TAP_CAPACITY: usize = 8;

/// One assembled interleaved f32 PCM frame, shared by every listener.
pub(crate) type PcmFrame = Arc<Vec<f32>>;
/// The pump's fan-out point for the MP3 stream.
pub(crate) type PcmTap = broadcast::Sender<PcmFrame>;

/// Create the tap shared by the pump and the HTTP handler.
pub(crate) fn channel() -> PcmTap {
    broadcast::channel(TAP_CAPACITY).0
}

/// True while at least one MP3 listener is attached.
pub(crate) fn active(tap: &PcmTap) -> bool {
    tap.receiver_count() > 0
}

/// Publish a frame without ever blocking the encoder. A slow listener lags and
/// skips to the newest frame; it cannot stall capture or Opus encoding.
pub(crate) fn tap_frame(tap: &PcmTap, frame: PcmFrame) {
    if active(tap) {
        let _ = tap.send(frame);
    }
}

/// Silence (in stereo sample frames) encoded ahead of the first live frame.
/// 0.2 s: enough samples to clear the encoder delay and lookahead so the
/// first MP3 frames flush immediately instead of waiting for the pump to
/// assemble and encode a live frame after capture cold-starts.
const PRIMING_FRAMES: usize = (SAMPLE_RATE / 5) as usize;

/// Per-connection MP3 encoder: 48 kHz stereo at 128 kbps CBR. No Info/Xing
/// frame is enabled: that frame is only finalized at end-of-stream, which
/// this endless stream never reaches. Boxed: the encoder state is large, and
/// embedding it by value in the body stream overflows thread stacks when the
/// stream is moved.
fn new_encoder() -> Box<Mp3Encoder> {
    Box::new(
        Mp3Encoder::new(EncoderConfig {
            sample_rate: SAMPLE_RATE,
            channels: CHANNELS as u8,
            bitrate: Bitrate::Kbps128,
        })
        .expect("48 kHz stereo 128 kbps is a valid MP3 configuration"),
    )
}

/// Clamp and round one f32 sample to 16-bit PCM.
pub(crate) fn sample_to_i16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16
}

/// Encode one interleaved f32 frame to MP3 bytes. The encoder buffers
/// internally, so small frames may produce no output yet; an encode error
/// drops the frame instead of breaking the stream.
fn encode_frame(encoder: &mut Mp3Encoder, samples: &[f32]) -> Vec<u8> {
    let pcm: Vec<i16> = samples
        .iter()
        .map(|sample| sample_to_i16(*sample))
        .collect();
    let mut out = Vec::new();
    match encoder.encode(&pcm, &mut out) {
        Ok(()) => out,
        Err(error) => {
            tracing::warn!(?error, "MP3 encode failed; dropping frame");
            Vec::new()
        }
    }
}

/// Endless `audio/mpeg` response fed by the pump's PCM tap. The body is
/// chunked and open-ended, so the connection stays open for the lifetime of
/// the listener. The tap subscription and encoder are taken synchronously
/// here, before the body is polled, and encoded priming silence leads the
/// stream so the first frames flush together instead of waiting for a live
/// pump frame. Range requests are ignored: this is a live stream, advertised
/// with `Accept-Ranges: none`.
pub(crate) fn response(tap: &PcmTap) -> Response {
    let frames = BroadcastStream::new(tap.subscribe());
    let mut encoder = new_encoder();
    let priming = encode_frame(&mut encoder, &vec![0.0; PRIMING_FRAMES * CHANNELS as usize]);
    let priming = tokio_stream::once(Ok::<Bytes, Infallible>(Bytes::from(priming)));
    let frames = frames.filter_map(move |frame| match frame {
        Ok(samples) => {
            let encoded = encode_frame(&mut encoder, &samples);
            if encoded.is_empty() {
                None
            } else {
                Some(Ok::<Bytes, Infallible>(Bytes::from(encoded)))
            }
        }
        // A lagging listener skips to the newest retained frame; lag never
        // terminates the stream.
        Err(_) => None,
    });
    let mut response = Body::from_stream(priming.chain(frames)).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("audio/mpeg"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("none"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::broadcast::error::TryRecvError;

    #[test]
    fn samples_clamp_and_round_to_i16() {
        assert_eq!(sample_to_i16(0.0), 0);
        assert_eq!(sample_to_i16(1.0), i16::MAX);
        assert_eq!(sample_to_i16(-1.0), -i16::MAX);
        // Out-of-range samples clamp instead of wrapping.
        assert_eq!(sample_to_i16(2.0), i16::MAX);
        assert_eq!(sample_to_i16(-2.0), -i16::MAX);
        // 0.5 * 32767 = 16383.5 rounds away from zero in both directions.
        assert_eq!(sample_to_i16(0.5), 16_384);
        assert_eq!(sample_to_i16(-0.5), -16_384);
        assert_eq!(sample_to_i16(0.25), 8_192);
        assert_eq!(sample_to_i16(f32::NAN), 0);
    }

    fn sine_frame() -> Vec<f32> {
        let mut samples = Vec::with_capacity(SAMPLE_RATE as usize * CHANNELS as usize);
        for index in 0..SAMPLE_RATE as usize {
            let value = (2.0 * std::f32::consts::PI * 440.0 * index as f32 / SAMPLE_RATE as f32)
                .sin()
                * 0.5;
            samples.push(value);
            samples.push(value);
        }
        samples
    }

    #[test]
    fn sine_frame_encodes_to_mp3_frame_sync() {
        let mut encoder = new_encoder();
        let out = encode_frame(&mut encoder, &sine_frame());
        assert!(!out.is_empty(), "a 1 s sine frame must encode");
        assert_eq!(out[0], 0xFF);
        assert_eq!(out[1] & 0xE0, 0xE0, "second byte must carry frame sync");
    }

    #[test]
    fn silence_encodes_without_flush() {
        // The crate emits frames as soon as its delay/lookahead clears, so a
        // 1 s silence frame yields output before any flush. That is what
        // keeps the endless stream flowing during quiet passages.
        let mut encoder = new_encoder();
        let silence = vec![0.0; SAMPLE_RATE as usize * CHANNELS as usize];
        let out = encode_frame(&mut encoder, &silence);
        assert!(!out.is_empty(), "silence must encode without flush");
        assert_eq!(out[0], 0xFF);
        assert_eq!(out[1] & 0xE0, 0xE0);
    }

    #[test]
    fn response_advertises_a_no_store_mp3_stream() {
        let tap = channel();
        let response = response(&tap);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "audio/mpeg");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            response.headers()[header::X_CONTENT_TYPE_OPTIONS],
            "nosniff"
        );
        assert!(response.headers().get(header::CONTENT_LENGTH).is_none());
        assert_eq!(response.headers()[header::ACCEPT_RANGES], "none");
    }

    #[test]
    fn broadcaster_serves_live_frames_while_a_slow_listener_lags() {
        let tap = channel();
        assert!(!active(&tap));
        let mut live = tap.subscribe();
        let mut slow = tap.subscribe();
        assert!(active(&tap));
        assert_eq!(tap.receiver_count(), 2);

        let sent = TAP_CAPACITY + 4;
        for index in 0..sent {
            tap_frame(&tap, Arc::new(vec![index as f32; 4]));
            // The live listener keeps up and never misses a frame.
            let frame = live.try_recv().expect("a live receiver gets every frame");
            assert_eq!(frame[0], index as f32);
        }

        // The slow listener lagged instead of blocking or erroring the sender.
        match slow.try_recv() {
            Err(TryRecvError::Lagged(skipped)) => assert_eq!(skipped, 4),
            other => panic!("expected Lagged, got {other:?}"),
        }
        // After lagging it resumes at the oldest frame still retained.
        let newest = slow
            .try_recv()
            .expect("the retained frames remain readable");
        assert_eq!(newest[0], 4.0);

        // With no listeners the tap is inert and the sender stays usable.
        drop(live);
        drop(slow);
        assert!(!active(&tap));
        tap_frame(&tap, Arc::new(vec![0.0; 4]));
    }
}
