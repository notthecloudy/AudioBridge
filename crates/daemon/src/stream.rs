//! Endless WAV stream for the web receiver.
//!
//! iOS Safari suspends Web Audio while the tab is backgrounded, but a media
//! element playing an HTTP audio stream keeps decoding. The pump publishes
//! every assembled f32 PCM frame to a broadcast channel; this module turns that
//! tap into a chunked `audio/wav` response with an endless RIFF header.

use std::{convert::Infallible, sync::Arc};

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
/// The pump's fan-out point for the WAV stream.
pub(crate) type PcmTap = broadcast::Sender<PcmFrame>;

/// Create the tap shared by the pump and the HTTP handler.
pub(crate) fn channel() -> PcmTap {
    broadcast::channel(TAP_CAPACITY).0
}

/// True while at least one WAV listener is attached.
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

/// Declared data-chunk size: about one hour at 48 kHz stereo 16-bit.
/// Finite, not 0xFFFFFFFF: iOS AVFoundation rejects a WAV whose RIFF/data
/// sizes are unbounded, and a finite size still outlives any listening
/// session (the HTTP body stays chunked and open-ended regardless).
const DATA_SIZE: u32 = 0x2932_E000;
/// Silence sent ahead of the first live frame, in stereo sample frames.
const PRIMING_FRAMES: usize = (SAMPLE_RATE / 10) as usize;

/// Canonical 44-byte PCM WAV header. The RIFF size covers everything after
/// its first 8 bytes, so it is the data size plus the 36 header bytes that
/// follow it; the data size is finite (see `DATA_SIZE`).
pub(crate) fn wav_header() -> [u8; 44] {
    let byte_rate = SAMPLE_RATE * CHANNELS as u32 * 2;
    let block_align = CHANNELS * 2;
    let mut header = [0u8; 44];
    header[0..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&(DATA_SIZE + 36).to_le_bytes());
    header[8..12].copy_from_slice(b"WAVE");
    header[12..16].copy_from_slice(b"fmt ");
    header[16..20].copy_from_slice(&16u32.to_le_bytes());
    header[20..22].copy_from_slice(&1u16.to_le_bytes());
    header[22..24].copy_from_slice(&CHANNELS.to_le_bytes());
    header[24..28].copy_from_slice(&SAMPLE_RATE.to_le_bytes());
    header[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    header[32..34].copy_from_slice(&block_align.to_le_bytes());
    header[34..36].copy_from_slice(&16u16.to_le_bytes());
    header[36..40].copy_from_slice(b"data");
    header[40..44].copy_from_slice(&DATA_SIZE.to_le_bytes());
    header
}

/// Header plus a short burst of silence, sent as the very first body chunk.
/// iOS AVFoundation needs header + data bytes in hand before it will report
/// `canplay`; without this the first bytes wait for the pump to assemble and
/// encode a live frame after capture cold-starts.
pub(crate) fn priming_chunk() -> Vec<u8> {
    let mut bytes = wav_header().to_vec();
    bytes.resize(44 + PRIMING_FRAMES * CHANNELS as usize * 2, 0);
    bytes
}

/// Clamp and round one f32 sample to 16-bit PCM.
pub(crate) fn sample_to_i16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16
}

/// Interleaved 16-bit little-endian PCM for one frame.
pub(crate) fn pcm_bytes(samples: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(samples.len() * 2);
    for sample in samples {
        bytes.extend_from_slice(&sample_to_i16(*sample).to_le_bytes());
    }
    bytes
}

/// Endless `audio/wav` response fed by the pump's PCM tap. The body is chunked
/// (no `Content-Length` to conflict with the finite WAV sizes), so the
/// connection stays open for the lifetime of the listener. The tap
/// subscription is taken synchronously here, before the body is polled, and
/// the priming chunk leads the stream so headers and first data flush
/// together instead of waiting for a live pump frame. Range requests are
/// ignored: this is a live stream, advertised with `Accept-Ranges: none`.
pub(crate) fn response(tap: &PcmTap) -> Response {
    let frames = BroadcastStream::new(tap.subscribe());
    let priming = tokio_stream::once(Ok::<Bytes, Infallible>(Bytes::from(priming_chunk())));
    let frames = frames.filter_map(|frame| match frame {
        Ok(samples) => Some(Ok::<Bytes, Infallible>(Bytes::from(pcm_bytes(&samples)))),
        // A lagging listener skips to the newest retained frame; lag never
        // terminates the stream.
        Err(_) => None,
    });
    let mut response = Body::from_stream(priming.chain(frames)).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("audio/wav"));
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
    fn wav_header_is_canonical_and_finite() {
        let header = wav_header();
        assert_eq!(header.len(), 44);
        let mut expected = Vec::new();
        expected.extend_from_slice(b"RIFF");
        expected.extend_from_slice(&(0x2932_E000u32 + 36).to_le_bytes());
        expected.extend_from_slice(b"WAVEfmt ");
        expected.extend_from_slice(&16u32.to_le_bytes());
        expected.extend_from_slice(&1u16.to_le_bytes());
        expected.extend_from_slice(&2u16.to_le_bytes());
        expected.extend_from_slice(&48_000u32.to_le_bytes());
        expected.extend_from_slice(&192_000u32.to_le_bytes());
        expected.extend_from_slice(&4u16.to_le_bytes());
        expected.extend_from_slice(&16u16.to_le_bytes());
        expected.extend_from_slice(b"data");
        expected.extend_from_slice(&0x2932_E000u32.to_le_bytes());
        assert_eq!(header.to_vec(), expected);
    }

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

    #[test]
    fn pcm_bytes_are_little_endian() {
        assert_eq!(pcm_bytes(&[0.5, -0.5]), vec![0x00, 0x40, 0x00, 0xC0]);
        assert_eq!(pcm_bytes(&[]), Vec::<u8>::new());
    }

    #[test]
    fn response_advertises_a_no_store_wav_stream() {
        let tap = channel();
        let response = response(&tap);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "audio/wav");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            response.headers()[header::X_CONTENT_TYPE_OPTIONS],
            "nosniff"
        );
        assert!(response.headers().get(header::CONTENT_LENGTH).is_none());
        assert_eq!(response.headers()[header::ACCEPT_RANGES], "none");
    }

    #[test]
    fn priming_chunk_is_header_plus_silence() {
        let chunk = priming_chunk();
        assert_eq!(&chunk[..44], &wav_header());
        assert_eq!(chunk.len(), 44 + PRIMING_FRAMES * CHANNELS as usize * 2);
        assert!(chunk[44..].iter().all(|byte| *byte == 0));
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
