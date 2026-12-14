use crate::{capture::CaptureEngine, metrics::PipelineMetrics, stream, transport};
use audiobridge_core::LatencyMode;
use bytes::Bytes;
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering},
        mpsc::{SyncSender, TrySendError, sync_channel},
    },
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
use transport::AudioTrack;

/// At most two PCM frames may wait for the encoder thread.
const ENCODE_QUEUE: usize = 2;
/// At most four encoded frames may wait for the fanout task.
const PACED_QUEUE: usize = 4;
/// The assembler trims to two frames plus one extra frame per push, so a
/// chunk drained from capture is never trimmed below what the pop loop can
/// consume immediately.
const PCM_BUDGET_FRAMES: usize = 2;

struct PcmFrame {
    samples: Vec<f32>,
    timestamp_us: u64,
    mode: LatencyMode,
}

#[derive(Clone)]
pub(crate) struct EncodedFrame {
    pub(crate) data: Bytes,
    /// Capture-clock microseconds of the first sample. ABP maps this to 48 kHz
    /// media time; WebRTC cannot represent it.
    pub(crate) timestamp_us: u64,
    pub(crate) frame_ms: u8,
}

/// ABP/1 fanout sink. `clients` is shared with the UDP server, which updates it
/// as sessions are established and dropped.
pub struct AbpSink {
    pub tx: mpsc::Sender<EncodedFrame>,
    pub clients: Arc<AtomicU64>,
}

pub fn spawn(
    capture: Arc<CaptureEngine>,
    mode: Arc<RwLock<LatencyMode>>,
    tracks: Arc<tokio::sync::RwLock<HashMap<u64, AudioTrack>>>,
    metrics: Arc<PipelineMetrics>,
    abp: Option<AbpSink>,
    wav: stream::PcmTap,
) {
    let (pcm_tx, pcm_rx) = sync_channel::<PcmFrame>(ENCODE_QUEUE);
    let (encoded_tx, mut encoded_rx) = mpsc::channel::<EncodedFrame>(PACED_QUEUE);
    let abp_clients = abp.as_ref().map(|sink| Arc::clone(&sink.clients));

    let initial_mode = read_mode(&mode);
    let encoder_metrics = Arc::clone(&metrics);
    let encoder_wav = wav.clone();
    if let Err(error) = std::thread::Builder::new()
        .name("audiobridge-encode".to_owned())
        .spawn(move || {
            encoder_thread(
                pcm_rx,
                encoded_tx,
                encoder_metrics,
                initial_mode,
                encoder_wav,
            )
        })
    {
        tracing::error!(%error, "could not start the Opus encoder thread");
        return;
    }

    // Capture task: read, assemble, and hand whole frames to the encoder. It
    // never paces or writes to a track, so capture cadence is independent of
    // network and WebRTC scheduling.
    let capture_tracks = Arc::clone(&tracks);
    let capture_metrics = Arc::clone(&metrics);
    let capture_abp_clients = abp_clients.clone();
    let capture_wav = wav;
    tokio::spawn(async move {
        let channels = capture.channels().max(1) as usize;
        let sample_rate = capture.sample_rate().max(1) as u64;
        let mut assembler = Assembler::new(channels, sample_rate);
        let mut current_mode = read_mode(&mode);
        let mut stalled = false;

        loop {
            let selected_mode = read_mode(&mode);
            if selected_mode != current_mode {
                assembler.reset();
                current_mode = selected_mode;
            }
            let frame_ms = current_mode.frame_ms();
            let frame_samples = current_mode.frame_samples() * channels;
            let frame_duration = Duration::from_millis(u64::from(frame_ms));
            // PipeWire can hand us a 21.3 ms quantum, so a single frame period
            // is not evidence of a stall. Once stalled, emit at frame cadence.
            let wait = stall_timeout(stalled, frame_duration);

            let waited = tokio::time::timeout(wait, capture.wait_for_data()).await;
            let connected = !capture_tracks.read().await.is_empty()
                || capture_abp_clients
                    .as_ref()
                    .is_some_and(|clients| clients.load(Ordering::Relaxed) > 0)
                || stream::active(&capture_wav);

            if waited.is_err() {
                if !connected {
                    continue;
                }
                stalled = true;
                let (samples, timestamp_us) = assembler.stall(frame_samples, frame_ms);
                capture_metrics.underrun();
                let frame = PcmFrame {
                    samples,
                    timestamp_us,
                    mode: current_mode,
                };
                if !try_send_frame(&pcm_tx, frame, &capture_metrics) {
                    return;
                }
                continue;
            }

            stalled = false;
            for chunk in capture.drain() {
                if !chunk.samples.is_empty() {
                    let rms = audiobridge_core::rms(&chunk.samples);
                    let peak = chunk
                        .samples
                        .iter()
                        .map(|sample| sample.abs())
                        .fold(0.0, f32::max);
                    // Health meters stay live even with no client connected.
                    capture.update_levels(rms, peak);
                }
                if !connected {
                    capture.recycle_samples(chunk.samples);
                    continue;
                }
                let dropped = assembler.push(&chunk.samples, chunk.timestamp_us, frame_samples);
                // The assembler copied the samples; hand the buffer back so
                // the capture thread does not allocate per packet.
                capture.recycle_samples(chunk.samples);
                for _ in 0..dropped {
                    capture_metrics.frame_dropped();
                }
                // Pop immediately: draining several capture quanta before
                // popping would let the next push trim real audio.
                while let Some((samples, timestamp_us)) = assembler.pop(frame_samples, frame_ms) {
                    let frame = PcmFrame {
                        samples,
                        timestamp_us,
                        mode: current_mode,
                    };
                    if !try_send_frame(&pcm_tx, frame, &capture_metrics) {
                        return;
                    }
                }
            }
            if !connected {
                assembler.reset();
                stalled = false;
                continue;
            }
        }
    });

    // Fanout task: owns pacing and track/ABP writes. Drop-to-newest bounds
    // latency when the writer falls behind.
    let fanout_tracks = Arc::clone(&tracks);
    let fanout_metrics = Arc::clone(&metrics);
    tokio::spawn(async move {
        let mut next_send: Option<Instant> = None;
        let mut last_frame_ms: Option<u8> = None;
        loop {
            let Some(mut encoded) = encoded_rx.recv().await else {
                tracing::debug!("encoder channel disconnected; fanout stopped");
                return;
            };
            if last_frame_ms != Some(encoded.frame_ms) {
                next_send = None;
                last_frame_ms = Some(encoded.frame_ms);
            }
            if !fanout_connected(&fanout_tracks, abp.as_ref()).await {
                next_send = None;
                continue;
            }
            let now = Instant::now();
            let duration = Duration::from_millis(u64::from(encoded.frame_ms));
            if let Some(deadline) = next_send
                && now > deadline + duration * 2
            {
                // More than two frames late: discard the backlog and send only
                // the newest frame so latency cannot accumulate.
                let mut discarded = 0u64;
                while let Ok(newer) = encoded_rx.try_recv() {
                    encoded = newer;
                    discarded += 1;
                }
                for _ in 0..discarded {
                    fanout_metrics.frame_dropped();
                }
                last_frame_ms = Some(encoded.frame_ms);
                let duration = Duration::from_millis(u64::from(encoded.frame_ms));
                if !fanout_frame(&fanout_tracks, abp.as_ref(), &encoded, &fanout_metrics).await {
                    next_send = None;
                    continue;
                }
                next_send = Some(now + duration);
                continue;
            }
            let deadline = next_send.unwrap_or(now);
            if deadline > now {
                tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
            }
            if !fanout_frame(&fanout_tracks, abp.as_ref(), &encoded, &fanout_metrics).await {
                next_send = None;
                continue;
            }
            next_send = Some(deadline + duration);
        }
    });
}

fn read_mode(mode: &RwLock<LatencyMode>) -> LatencyMode {
    *mode.read().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Wait three frame periods before declaring a stall, then one period per
/// emitted silence frame while stalled.
fn stall_timeout(stalled: bool, frame_duration: Duration) -> Duration {
    if stalled {
        frame_duration
    } else {
        frame_duration * 3
    }
}

fn try_send_frame(tx: &SyncSender<PcmFrame>, frame: PcmFrame, metrics: &PipelineMetrics) -> bool {
    match tx.try_send(frame) {
        Ok(()) => true,
        Err(TrySendError::Full(_)) => {
            metrics.frame_dropped();
            true
        }
        Err(TrySendError::Disconnected(_)) => {
            tracing::debug!("encoder channel disconnected; capture task stopping");
            false
        }
    }
}

async fn fanout_connected(
    tracks: &tokio::sync::RwLock<HashMap<u64, AudioTrack>>,
    abp: Option<&AbpSink>,
) -> bool {
    if !tracks.read().await.is_empty() {
        return true;
    }
    abp.is_some_and(|sink| sink.clients.load(Ordering::Relaxed) > 0)
}

/// Write one encoded frame to every WebRTC track and to the ABP sink. Returns
/// false when there is no destination at all.
async fn fanout_frame(
    tracks: &tokio::sync::RwLock<HashMap<u64, AudioTrack>>,
    abp: Option<&AbpSink>,
    encoded: &EncodedFrame,
    metrics: &PipelineMetrics,
) -> bool {
    let connected: Vec<AudioTrack> = tracks.read().await.values().cloned().collect();
    let abp_active = abp.is_some_and(|sink| sink.clients.load(Ordering::Relaxed) > 0);
    if connected.is_empty() && !abp_active {
        return false;
    }
    for track in connected {
        if let Err(error) = transport::write_encoded(&track, &encoded.data, encoded.frame_ms).await
        {
            metrics.write_failed();
            tracing::debug!(%error, "audio frame dropped");
        }
    }
    if abp_active && let Some(sink) = abp {
        match sink.tx.try_send(encoded.clone()) {
            Ok(()) => {}
            Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                // The ABP server is behind; drop-to-newest already bounds the
                // encoder queue, so count this as a dropped frame.
                metrics.frame_dropped();
            }
            Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {}
        }
    }
    metrics.frame_paced();
    true
}

/// Bounded PCM assembler. It tracks the capture timestamp of its first sample
/// and drops the oldest samples when more than two frames are pending.
struct Assembler {
    pcm: VecDeque<f32>,
    pcm_timestamp: Option<u64>,
    next_timestamp: u64,
    channels: usize,
    sample_rate: u64,
}

impl Assembler {
    fn new(channels: usize, sample_rate: u64) -> Self {
        let channels = channels.max(1);
        let sample_rate = sample_rate.max(1);
        // 20 ms of interleaved audio, derived from the negotiated format.
        let capacity = channels * sample_rate as usize * 20 / 1_000;
        Self {
            pcm: VecDeque::with_capacity(capacity),
            pcm_timestamp: None,
            next_timestamp: 0,
            channels,
            sample_rate,
        }
    }

    fn reset(&mut self) {
        self.pcm.clear();
        self.pcm_timestamp = None;
    }

    /// Append captured samples and return how many per-channel frames had to be
    /// dropped to stay within the two-frame budget plus headroom.
    fn push(&mut self, samples: &[f32], timestamp_us: u64, frame_samples: usize) -> u64 {
        if samples.is_empty() {
            return 0;
        }
        // Only the first sample of a buffered run carries the true capture
        // timestamp; a packet that merely tops up a carried partial frame must
        // not restamp the audio that is already waiting.
        if self.pcm.is_empty() {
            self.pcm_timestamp = Some(timestamp_us);
        }
        self.pcm.extend(samples.iter().copied());
        // Two frames of budget plus one frame of headroom: a just-drained
        // quantum may exceed the budget, and the pop loop consumes it before
        // the next push. Real bursts still trim to the newest audio.
        self.drop_to_newest(PCM_BUDGET_FRAMES * frame_samples + frame_samples)
    }

    fn pop(&mut self, frame_samples: usize, frame_ms: u8) -> Option<(Vec<f32>, u64)> {
        if self.pcm.len() < frame_samples {
            return None;
        }
        let samples: Vec<f32> = self.pcm.drain(..frame_samples).collect();
        let timestamp_us = self.pcm_timestamp.unwrap_or(self.next_timestamp);
        self.next_timestamp = timestamp_us + u64::from(frame_ms) * 1_000;
        // A carried partial frame keeps the timestamp derived from the frame
        // that just played; when nothing is left, drop the stamp so the next
        // push records the true capture timestamp of its first sample.
        self.pcm_timestamp = if self.pcm.is_empty() {
            None
        } else {
            Some(self.next_timestamp)
        };
        Some((samples, timestamp_us))
    }

    /// Flush a partial frame padded with silence. The returned frame carries the
    /// timestamp of the first buffered sample.
    fn stall(&mut self, frame_samples: usize, frame_ms: u8) -> (Vec<f32>, u64) {
        let timestamp_us = self.pcm_timestamp.unwrap_or(self.next_timestamp);
        let mut samples: Vec<f32> = self.pcm.drain(..).collect();
        samples.truncate(frame_samples);
        samples.resize(frame_samples, 0.0);
        self.pcm_timestamp = None;
        self.next_timestamp = timestamp_us + u64::from(frame_ms) * 1_000;
        (samples, timestamp_us)
    }

    fn drop_to_newest(&mut self, limit: usize) -> u64 {
        if self.pcm.len() <= limit {
            return 0;
        }
        let excess = self.pcm.len() - limit;
        let excess = excess - (excess % self.channels);
        if excess == 0 {
            return 0;
        }
        self.pcm.drain(..excess);
        let dropped_frames = (excess / self.channels) as u64;
        if let Some(timestamp) = self.pcm_timestamp {
            self.pcm_timestamp = Some(timestamp + dropped_frames * 1_000_000 / self.sample_rate);
        }
        dropped_frames
    }
}

fn encoder_thread(
    pcm_rx: std::sync::mpsc::Receiver<PcmFrame>,
    encoded_tx: mpsc::Sender<EncodedFrame>,
    metrics: Arc<PipelineMetrics>,
    mode: LatencyMode,
    wav: stream::PcmTap,
) {
    let mut configured_mode = mode;
    let mut encoder = match transport::new_opus_for(configured_mode) {
        Ok(encoder) => encoder,
        Err(error) => {
            tracing::error!(%error, "Opus initialization failed");
            return;
        }
    };
    // Preallocated: encoding never allocates its output buffer.
    let mut output = vec![0u8; 4_000];
    while let Ok(frame) = pcm_rx.recv() {
        // Tap the assembled PCM before any encoder-side drops so the WAV
        // stream keeps playing through mode switches and encode failures.
        let pcm = Arc::new(frame.samples);
        stream::tap_frame(&wav, Arc::clone(&pcm));
        if frame.mode != configured_mode {
            match transport::new_opus_for(frame.mode) {
                Ok(new_encoder) => {
                    encoder = new_encoder;
                    configured_mode = frame.mode;
                }
                Err(error) => {
                    metrics.encode_failed();
                    tracing::warn!(%error, "could not switch audio preset");
                    continue;
                }
            }
        }
        let frame_ms = frame.mode.frame_ms();
        let size = match transport::encode_pcm_into(&mut encoder, &pcm, frame_ms, &mut output) {
            Ok(size) => size,
            Err(error) => {
                metrics.encode_failed();
                tracing::debug!(%error, "audio frame dropped during encoding");
                continue;
            }
        };
        metrics.frame_encoded(size);
        let encoded = EncodedFrame {
            data: Bytes::copy_from_slice(&output[..size]),
            timestamp_us: frame.timestamp_us,
            frame_ms,
        };
        if let Err(error) = encoded_tx.blocking_send(encoded) {
            tracing::debug!(%error, "fanout channel disconnected; encoder thread stopping");
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assembler_emits_an_exact_frame() {
        let mut assembler = Assembler::new(2, 48_000);
        assembler.push(&[0.5; 960], 1_000, 960);
        let (samples, timestamp_us) = assembler.pop(960, 10).expect("one whole frame");
        assert_eq!(samples.len(), 960);
        assert!(samples.iter().all(|sample| *sample == 0.5));
        assert_eq!(timestamp_us, 1_000);
        assert!(assembler.pop(960, 10).is_none());
        // An empty assembler takes the next chunk's capture timestamp instead
        // of the synthetic one derived from the frame that just played.
        assembler.push(&[0.25; 960], 5_000, 960);
        let (_, timestamp_us) = assembler.pop(960, 10).expect("next frame");
        assert_eq!(timestamp_us, 5_000);
    }

    #[test]
    fn assembler_carries_a_partial_frame() {
        let mut assembler = Assembler::new(2, 48_000);
        assembler.push(&[0.5; 480], 1_000, 960);
        assert!(assembler.pop(960, 10).is_none());
        assembler.push(&[0.5; 480], 6_000, 960);
        let (samples, timestamp_us) = assembler.pop(960, 10).expect("completed frame");
        assert_eq!(samples.len(), 960);
        assert_eq!(timestamp_us, 1_000);
    }

    #[test]
    fn assembler_mode_switch_clears_partial_pcm() {
        let mut assembler = Assembler::new(2, 48_000);
        assembler.push(&[0.5; 480], 1_000, 960);
        assembler.reset();
        assert!(assembler.pcm.is_empty());
        assert_eq!(assembler.pcm_timestamp, None);
        assert!(assembler.pop(960, 10).is_none());
    }

    #[test]
    fn assembler_stall_pads_a_partial_frame() {
        let mut assembler = Assembler::new(2, 48_000);
        assembler.push(&[0.25; 300], 5_000, 960);
        let (samples, timestamp_us) = assembler.stall(960, 10);
        assert_eq!(samples.len(), 960);
        assert_eq!(timestamp_us, 5_000);
        assert!(samples[..300].iter().all(|sample| *sample == 0.25));
        assert!(samples[300..].iter().all(|sample| *sample == 0.0));
        assert!(assembler.pcm.is_empty());
        assert_eq!(assembler.pcm_timestamp, None);
    }

    #[test]
    fn assembler_drop_to_newest_advances_timestamp() {
        let mut assembler = Assembler::new(2, 48_000);
        let mut dropped = 0;
        for index in 0..10 {
            dropped += assembler.push(&[index as f32; 960], 1_000 + index * 10_000, 960);
        }
        // Ten 480-frame chunks pushed into a three-frame budget; the oldest
        // seven were dropped, so the buffer starts at 71 ms.
        assert_eq!(dropped, 7 * 480);
        let (samples, timestamp_us) = assembler.pop(960, 10).expect("newest frame");
        assert_eq!(timestamp_us, 71_000);
        assert!(samples.iter().all(|sample| *sample == 7.0));
    }

    #[test]
    fn assembler_keeps_two_drained_quanta() {
        let mut assembler = Assembler::new(2, 48_000);
        // Two 1024-frame PipeWire quanta (2048 interleaved samples each)
        // drained before the pop loop runs. With a 20 ms frame budget the
        // extra headroom must keep all of it.
        let dropped =
            assembler.push(&[0.25; 2_048], 0, 1_920) + assembler.push(&[0.5; 2_048], 20_000, 1_920);
        assert_eq!(dropped, 0);
        assert_eq!(assembler.pop(1_920, 20).map(|(_, ts)| ts), Some(0));
        assert_eq!(assembler.pop(1_920, 20).map(|(_, ts)| ts), Some(20_000));
        assert!(assembler.pcm.len() < 1_920);
    }

    #[test]
    fn assembler_trims_a_150ms_burst_to_newest() {
        let mut assembler = Assembler::new(2, 48_000);
        let burst: Vec<f32> = (0..14_400).map(|index| index as f32).collect();
        let dropped = assembler.push(&burst, 0, 1_920);
        // 150 ms at 20 ms frames is 7.5 frames; trim to the three-frame budget
        // and keep the newest audio.
        assert_eq!(dropped, (14_400 - 5_760) / 2);
        let (samples, timestamp_us) = assembler.pop(1_920, 20).expect("newest audio");
        assert_eq!(timestamp_us, 90_000);
        assert_eq!(samples[0], 8_640.0);
    }

    #[test]
    fn stall_timeout_waits_three_frames_until_stalled() {
        let frame = Duration::from_millis(10);
        assert_eq!(stall_timeout(false, frame), Duration::from_millis(30));
        assert_eq!(stall_timeout(true, frame), Duration::from_millis(10));
    }

    #[test]
    fn assembler_capacity_derives_from_format() {
        let assembler = Assembler::new(2, 48_000);
        assert!(assembler.pcm.capacity() >= 1_920);
    }
}
