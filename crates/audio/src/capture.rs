//! WASAPI loopback capture.
//!
//! # Why an input stream on an output device?
//!
//! Windows does not expose a "loopback" device in the normal device
//! enumeration. Instead, WASAPI supports capturing the mix that is being
//! rendered to an output (eRender) device by opening a *capture* stream on
//! that device with the `AUDCLNT_STREAMFLAGS_LOOPBACK` flag. cpal does exactly
//! this: when you call `build_input_stream` on an output device on Windows,
//! the WASAPI backend sets the loopback flag, so the data callback receives
//! the audio currently playing through that device.
//!
//! # Stream lifecycle
//!
//! cpal 0.18 returns streams in a paused state; callers must call `play()`.
//! Runtime failures are reported through the error callback as a unified
//! [`cpal::Error`]. Two kinds matter for loopback:
//!
//! - [`cpal::ErrorKind::StreamInvalidated`]: the stream configuration is no
//!   longer valid (e.g. the device's mix format changed) and the stream must
//!   be rebuilt. cpal does not do this for you.
//! - [`cpal::ErrorKind::DeviceNotAvailable`]: the device was unplugged or
//!   disabled. The stream must be rebuilt against a new device.
//!
//! Phase 1 only logs these errors and counts them as dropouts; a rebuild loop
//! is future work.

use std::collections::VecDeque;
use std::error::Error;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

/// Configuration for a loopback capture stream.
///
/// Phase 1 uses the device's mix format as-is (see [`CaptureStream::start`]),
/// so `sample_rate`/`channels` are recorded but not enforced yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureConfig {
    /// Desired sample rate in Hz (default 48_000).
    pub sample_rate: u32,
    /// Desired channel count (default 2).
    pub channels: u16,
    /// Desired callback buffer duration in milliseconds (default 10).
    pub buffer_ms: u32,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            channels: 2,
            buffer_ms: 10,
        }
    }
}

/// Actual stream format reported by the active platform backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureFormat {
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_format: String,
    pub buffer_size: String,
    pub device: String,
}

/// Platform timestamp for a captured chunk.
///
/// `capture_to_callback` is measured on the backend's stream clock when the
/// backend exposes both instants. It is `None` when unavailable.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CaptureTimestamp {
    pub capture_to_callback: Option<Duration>,
}

/// A block of interleaved f32 samples emitted by an [`AudioCapture`] backend.
#[derive(Debug, Clone, PartialEq)]
pub struct CapturedAudioChunk {
    pub samples: Vec<f32>,
    pub frames: u32,
    pub timestamp: CaptureTimestamp,
}

/// Platform-neutral capture interface.
///
/// Windows, macOS, and Linux implementations should live behind this trait so
/// the rest of AudioBridge can consume timestamped f32 audio without knowing
/// whether it came from WASAPI loopback, Core Audio, or PipeWire.
pub trait AudioCapture {
    fn start(&mut self) -> Result<(), CaptureError>;
    fn stop(&mut self) -> Result<(), CaptureError>;
    fn pause(&self) -> Result<(), CaptureError>;
    fn resume(&self) -> Result<(), CaptureError>;
    fn get_format(&self) -> CaptureFormat;
    /// Read any captured frames accumulated since the last read, as interleaved
    /// f32 samples in the stream's format. Returns an empty vec when no new
    /// data is pending. Draining is destructive: each sample is returned once.
    fn read_frames(&mut self) -> Result<Vec<f32>, CaptureError>;
    fn get_timestamp(&self) -> Option<CaptureTimestamp>;
}

/// Errors that can occur while starting or running a capture stream.
#[derive(Debug)]
pub enum CaptureError {
    /// The default host has no default output device.
    NoOutputDevice,
    /// Failed to build the loopback capture stream.
    BuildStream(cpal::Error),
    /// Failed to start (`play`) or pause the stream.
    Play(cpal::Error),
    /// A runtime stream error was reported by the audio callback.
    Stream(cpal::Error),
    /// Failed to open, write, or patch the WAV file.
    Io(std::io::Error),
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CaptureError::NoOutputDevice => {
                write!(f, "no default output device available for loopback capture")
            }
            CaptureError::BuildStream(e) => write!(f, "failed to build capture stream: {e}"),
            CaptureError::Play(e) => write!(f, "failed to start capture stream: {e}"),
            CaptureError::Stream(e) => write!(f, "capture stream error: {e}"),
            CaptureError::Io(e) => write!(f, "WAV file I/O error: {e}"),
        }
    }
}

impl Error for CaptureError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            CaptureError::NoOutputDevice => None,
            CaptureError::BuildStream(e) | CaptureError::Play(e) | CaptureError::Stream(e) => {
                Some(e)
            }
            CaptureError::Io(e) => Some(e),
        }
    }
}

/// Live statistics for a capture stream.
#[derive(Debug, Clone, Default)]
pub struct CaptureStats {
    /// Total number of frames captured so far.
    pub frames: u64,
    /// Number of frames delivered in the most recent callback.
    pub last_frame_frames: u32,
    /// Highest RMS level observed so far.
    pub peak_rms: f32,
    /// RMS level of the most recent callback.
    pub recent_rms: f32,
    /// Highest absolute sample value observed in the most recent callback.
    pub recent_peak: f32,
    /// Highest absolute sample value observed so far.
    pub peak_sample: f32,
    /// Most recent backend capture-to-callback latency, if provided by cpal.
    pub capture_latency_ms: Option<f64>,
    /// Number of stream errors / dropouts observed.
    pub dropouts: u64,
}

/// Compute the root-mean-square level of a slice of interleaved samples.
///
/// Returns `0.0` for an empty slice.
pub fn compute_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f32 = samples.iter().map(|s| s * s).sum();
    (sum_sq / samples.len() as f32).sqrt()
}

/// Compute the highest absolute sample value in a slice of interleaved audio.
///
/// Returns `0.0` for an empty slice.
pub fn compute_peak(samples: &[f32]) -> f32 {
    samples.iter().map(|s| s.abs()).fold(0.0, f32::max)
}

/// Convert a linear full-scale sample value to dBFS.
///
/// Silent input returns negative infinity; callers can format that as needed.
pub fn linear_to_dbfs(value: f32) -> f32 {
    if value <= 0.0 {
        f32::NEG_INFINITY
    } else {
        20.0 * value.log10()
    }
}

/// Detect a gap between two consecutive callbacks.
///
/// Returns `true` when the previous callback was non-empty and the current one
/// is either empty (a stall) or more than 4x larger than the previous (a gap
/// where frames were dropped).
pub fn detect_dropout(prev_frame_frames: u32, cur_frame_frames: u32) -> bool {
    (prev_frame_frames != 0 && cur_frame_frames > prev_frame_frames * 4)
        || (cur_frame_frames == 0 && prev_frame_frames > 0)
}

/// Bounded FIFO of interleaved f32 samples backing [`CaptureStream::read_frames`].
///
/// The data callback pushes captured samples; `read_frames` drains them. When
/// the buffer is full the oldest samples are dropped so memory stays bounded
/// even if the consumer stalls.
#[derive(Debug)]
struct SampleBuffer {
    samples: VecDeque<f32>,
    capacity: usize,
}

/// Capacity of the `read_frames` buffer: ~2 seconds of stereo at 48 kHz
/// (192,000 interleaved samples ≈ 768 KiB).
const READ_BUFFER_CAPACITY: usize = 48_000 * 2 * 2;

impl SampleBuffer {
    fn new(capacity: usize) -> Self {
        Self {
            samples: VecDeque::with_capacity(capacity.min(1024)),
            capacity,
        }
    }

    /// Append samples, dropping the oldest beyond `capacity` so the newest
    /// samples are always kept.
    fn push(&mut self, samples: &[f32]) {
        if samples.len() >= self.capacity {
            // The incoming slice alone fills (or exceeds) the buffer: keep
            // only its tail.
            self.samples.clear();
            self.samples
                .extend(&samples[samples.len() - self.capacity..]);
            return;
        }
        let overflow = self
            .samples
            .len()
            .saturating_add(samples.len())
            .saturating_sub(self.capacity);
        if overflow > 0 {
            self.samples.drain(..overflow);
        }
        self.samples.extend(samples);
    }

    /// Take all buffered samples, leaving the buffer empty.
    fn drain(&mut self) -> Vec<f32> {
        self.samples.drain(..).collect()
    }
}

/// A running WASAPI loopback capture stream.
pub struct CaptureStream {
    stream: cpal::Stream,
    stats: Arc<Mutex<CaptureStats>>,
    read_buffer: Arc<Mutex<SampleBuffer>>,
    config: CaptureConfig,
    device_description: String,
    stream_config: cpal::StreamConfig,
}

impl CaptureStream {
    /// Start capturing the default output device's loopback mix.
    ///
    /// The stream is built with the device's default output (mix) format
    /// as-is: sample rate, channel count and buffer size come from the device,
    /// not from [`CaptureConfig`]. This is the simplest correct approach for
    /// Phase 1 — the WASAPI mix format is what loopback actually delivers.
    pub fn start(config: CaptureConfig) -> Result<Self, CaptureError> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or(CaptureError::NoOutputDevice)?;

        let device_description = device
            .description()
            .map(|d| d.to_string())
            .unwrap_or_else(|_| "unknown device".to_string());

        // Derive the real mix format from the output device's default config.
        let supported = device
            .default_output_config()
            .map_err(CaptureError::BuildStream)?;
        let sample_format = supported.sample_format();
        let stream_config: cpal::StreamConfig = supported.into();

        tracing::info!(
            device = %device_description,
            requested_sample_rate = config.sample_rate,
            requested_channels = config.channels,
            requested_buffer_ms = config.buffer_ms,
            mix_sample_rate = stream_config.sample_rate,
            mix_channels = stream_config.channels,
            mix_format = ?sample_format,
            mix_buffer = ?stream_config.buffer_size,
            "starting loopback capture with device mix format"
        );

        let stats = Arc::new(Mutex::new(CaptureStats::default()));
        let channels = stream_config.channels as usize;

        // Bounded read buffer for `read_frames`: ~2 seconds of stereo at
        // 48 kHz. The data callback pushes; `read_frames` drains.
        let read_buffer = Arc::new(Mutex::new(SampleBuffer::new(READ_BUFFER_CAPACITY)));

        let stats_cb = Arc::clone(&stats);
        let read_buffer_cb = Arc::clone(&read_buffer);
        let data_cb = move |data: &[f32], info: &cpal::InputCallbackInfo| {
            let mut s = stats_cb.lock().unwrap_or_else(|e| e.into_inner());
            let frames = (data.len() / channels) as u32;
            let rms = compute_rms(data);
            let peak = compute_peak(data);
            // WASAPI loopback reports the captured buffer's render position,
            // which sits ahead of the callback instant (the audio is queued in
            // the device's render buffer), so `callback - capture` is negative
            // and `checked_duration_since` yields None. Take the absolute
            // difference; the first callback can also report a zero clock
            // position, which the sanity bound below discards.
            let timestamp = info.timestamp();
            let capture_to_callback = timestamp
                .callback
                .checked_duration_since(timestamp.capture)
                .or_else(|| timestamp.capture.checked_duration_since(timestamp.callback));
            s.capture_latency_ms = capture_to_callback
                .map(|d| d.as_secs_f64() * 1000.0)
                .filter(|ms| *ms <= 1000.0);
            s.frames += u64::from(frames);
            s.last_frame_frames = frames;
            s.recent_rms = rms;
            s.recent_peak = peak;
            if rms > s.peak_rms {
                s.peak_rms = rms;
            }
            if peak > s.peak_sample {
                s.peak_sample = peak;
            }
            drop(s);
            read_buffer_cb
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(data);
        };

        let stats_err = Arc::clone(&stats);
        let err_cb = move |err: cpal::Error| {
            tracing::warn!(error = %err, kind = ?err.kind(), "capture stream error");
            let mut s = stats_err.lock().unwrap_or_else(|e| e.into_inner());
            s.dropouts += 1;
        };

        let stream = device
            .build_input_stream::<f32, _, _>(stream_config, data_cb, err_cb, None)
            .map_err(CaptureError::BuildStream)?;
        stream.play().map_err(CaptureError::Play)?;

        Ok(Self {
            stream,
            stats,
            read_buffer,
            config,
            device_description,
            stream_config,
        })
    }

    /// Snapshot of the current capture statistics.
    pub fn stats(&self) -> CaptureStats {
        self.stats.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Human-readable description of the captured device.
    pub fn device_description(&self) -> String {
        self.device_description.clone()
    }

    /// Sample rate of the stream (from the device mix format).
    pub fn sample_rate(&self) -> u32 {
        self.stream_config.sample_rate
    }

    /// Channel count of the stream (from the device mix format).
    pub fn channels(&self) -> u16 {
        self.stream_config.channels
    }

    /// Buffer size of the stream (from the device mix format).
    pub fn buffer_size(&self) -> cpal::BufferSize {
        self.stream_config.buffer_size
    }

    /// The configuration this stream was started with.
    pub fn config(&self) -> CaptureConfig {
        self.config
    }

    /// Actual stream format reported by the active cpal backend.
    pub fn format(&self) -> CaptureFormat {
        CaptureFormat {
            sample_rate: self.sample_rate(),
            channels: self.channels(),
            sample_format: "F32".to_string(),
            buffer_size: format!("{:?}", self.buffer_size()),
            device: self.device_description(),
        }
    }

    /// Pause the stream.
    pub fn pause(&self) -> Result<(), CaptureError> {
        self.stream.pause().map_err(CaptureError::Play)
    }

    /// Resume the stream after [`Self::pause`].
    pub fn resume(&self) -> Result<(), CaptureError> {
        self.stream.play().map_err(CaptureError::Play)
    }

    /// Read any captured frames accumulated since the last read, as
    /// interleaved f32 samples in the stream's format. Returns an empty vec
    /// when no new data is pending. Draining is destructive: each sample is
    /// returned once. The buffer is bounded (~2 s of stereo at 48 kHz); when
    /// the consumer stalls, the oldest samples are dropped.
    pub fn read_frames(&mut self) -> Result<Vec<f32>, CaptureError> {
        let mut buffer = self.read_buffer.lock().unwrap_or_else(|e| e.into_inner());
        Ok(buffer.drain())
    }
}

impl AudioCapture for CaptureStream {
    fn start(&mut self) -> Result<(), CaptureError> {
        self.resume()
    }

    fn stop(&mut self) -> Result<(), CaptureError> {
        self.pause()
    }

    fn pause(&self) -> Result<(), CaptureError> {
        CaptureStream::pause(self)
    }

    fn resume(&self) -> Result<(), CaptureError> {
        CaptureStream::resume(self)
    }

    fn get_format(&self) -> CaptureFormat {
        self.format()
    }

    fn read_frames(&mut self) -> Result<Vec<f32>, CaptureError> {
        CaptureStream::read_frames(self)
    }

    fn get_timestamp(&self) -> Option<CaptureTimestamp> {
        self.stats().capture_latency_ms.map(|ms| CaptureTimestamp {
            capture_to_callback: Some(Duration::from_secs_f64(ms / 1000.0)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_rms_empty_is_zero() {
        assert!(compute_rms(&[]).abs() < f32::EPSILON);
    }

    #[test]
    fn compute_rms_silence_is_zero() {
        assert!(compute_rms(&[0.0, 0.0, 0.0]).abs() < f32::EPSILON);
    }

    #[test]
    fn compute_rms_known_values() {
        // RMS of [1.0, -1.0] = sqrt((1 + 1) / 2) = 1.0
        assert!((compute_rms(&[1.0, -1.0]) - 1.0).abs() < 1e-6);
        // RMS of [0.5, 0.5] = 0.5
        assert!((compute_rms(&[0.5, 0.5]) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn compute_peak_tracks_absolute_sample_value() {
        assert!(compute_peak(&[]).abs() < f32::EPSILON);
        assert!((compute_peak(&[0.1, -0.7, 0.25]) - 0.7).abs() < 1e-6);
    }

    #[test]
    fn linear_to_dbfs_reports_full_scale_relative_levels() {
        assert_eq!(linear_to_dbfs(0.0), f32::NEG_INFINITY);
        assert!((linear_to_dbfs(1.0) - 0.0).abs() < 1e-6);
        assert!((linear_to_dbfs(0.5) - -6.0206).abs() < 1e-3);
    }

    #[test]
    fn detect_dropout_gap() {
        assert!(detect_dropout(480, 2400)); // more than 4x the previous callback
        assert!(!detect_dropout(480, 1920)); // exactly 4x is not a gap
        assert!(!detect_dropout(480, 480)); // steady state
    }

    #[test]
    fn detect_dropout_stall() {
        assert!(detect_dropout(480, 0)); // empty callback after data
        assert!(!detect_dropout(0, 0)); // both empty: no gap
        assert!(!detect_dropout(0, 480)); // first callback: no gap
    }

    #[test]
    fn detect_dropout_boundaries() {
        // Exactly 4x the previous callback is NOT a gap; 4x + 1 is.
        assert!(!detect_dropout(480, 1920));
        assert!(detect_dropout(480, 1921));
        // A first callback (prev == 0) is never a gap, no matter how large.
        assert!(!detect_dropout(0, 100_000));
        // A stall after data is a gap.
        assert!(detect_dropout(480, 0));
    }

    #[test]
    fn compute_rms_sine_wave_amplitude() {
        // A full-period sine at amplitude A has RMS = A / sqrt(2). Generate
        // synthetic buffers sized as 10 ms chunks at two common sample rates
        // (441 samples at 44.1 kHz, 960 samples at 96 kHz) with an integer
        // number of periods so the discrete RMS is exact.
        for (len, periods) in [(441usize, 3usize), (960, 5)] {
            let samples: Vec<f32> = (0..len)
                .map(|i| {
                    let phase = 2.0 * std::f32::consts::PI * periods as f32 * i as f32 / len as f32;
                    phase.sin()
                })
                .collect();
            let expected = 1.0 / std::f32::consts::SQRT_2;
            let rms = compute_rms(&samples);
            assert!(
                (rms - expected).abs() < 1e-3,
                "len {len}: expected {expected}, got {rms}"
            );
        }
    }

    #[test]
    fn compute_rms_dc_and_mixed_values() {
        // A constant DC signal: RMS equals the amplitude.
        assert!((compute_rms(&[0.5; 480]) - 0.5).abs() < 1e-6);
        // Mixed values: sum_sq = 0 + 0 + 9 + 16 = 25, mean = 6.25, rms = 2.5.
        assert!((compute_rms(&[0.0, 0.0, 3.0, 4.0]) - 2.5).abs() < 1e-6);
    }

    #[test]
    fn capture_config_defaults() {
        let config = CaptureConfig::default();
        assert_eq!(config.sample_rate, 48_000);
        assert_eq!(config.channels, 2);
        assert_eq!(config.buffer_ms, 10);
    }

    #[test]
    fn capture_stats_defaults_are_zero() {
        let stats = CaptureStats::default();
        assert_eq!(stats.frames, 0);
        assert_eq!(stats.last_frame_frames, 0);
        assert_eq!(stats.peak_rms, 0.0);
        assert_eq!(stats.recent_rms, 0.0);
        assert_eq!(stats.recent_peak, 0.0);
        assert_eq!(stats.peak_sample, 0.0);
        assert_eq!(stats.capture_latency_ms, None);
        assert_eq!(stats.dropouts, 0);
    }

    #[test]
    fn sample_buffer_drain_returns_samples_in_order() {
        let mut buf = SampleBuffer::new(8);
        buf.push(&[1.0, 2.0, 3.0]);
        buf.push(&[4.0, 5.0]);
        assert_eq!(buf.drain(), vec![1.0, 2.0, 3.0, 4.0, 5.0]);
        // Draining is destructive: a second read is empty.
        assert!(buf.drain().is_empty());
    }

    #[test]
    fn sample_buffer_drops_oldest_beyond_capacity() {
        let mut buf = SampleBuffer::new(4);
        buf.push(&[1.0, 2.0, 3.0]);
        buf.push(&[4.0, 5.0, 6.0]);
        // Capacity 4: the oldest two samples (1.0, 2.0) are dropped.
        assert_eq!(buf.drain(), vec![3.0, 4.0, 5.0, 6.0]);
    }

    #[test]
    fn sample_buffer_single_push_larger_than_capacity_keeps_tail() {
        let mut buf = SampleBuffer::new(4);
        buf.push(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
        assert_eq!(buf.drain(), vec![3.0, 4.0, 5.0, 6.0]);
    }

    #[test]
    fn sample_buffer_empty_drain_is_empty() {
        let mut buf = SampleBuffer::new(4);
        assert!(buf.drain().is_empty());
        buf.push(&[]);
        assert!(buf.drain().is_empty());
    }

    #[test]
    fn sample_buffer_round_trips_multiple_push_drain_cycles() {
        let mut buf = SampleBuffer::new(6);
        buf.push(&[1.0, 2.0]);
        assert_eq!(buf.drain(), vec![1.0, 2.0]);
        buf.push(&[3.0, 4.0, 5.0]);
        buf.push(&[6.0]);
        assert_eq!(buf.drain(), vec![3.0, 4.0, 5.0, 6.0]);
        assert!(buf.drain().is_empty());
    }

    // Note: the task brief mentioned resampler paths (rubato `FftFixedIn` at
    // 44.1/96 kHz input). This crate has no resampler — capture uses the
    // device mix format as-is and the server's encode task requires 48 kHz —
    // so the synthetic buffers above are sized as 10 ms chunks at 44.1 kHz
    // (441) and 96 kHz (960) to exercise the pure functions with realistic
    // frame sizes. Device-change restart logic lives in the server crate's
    // capture thread and is not testable without hardware.
}
