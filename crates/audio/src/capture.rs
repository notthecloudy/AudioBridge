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

use std::error::Error;
use std::fmt;
use std::sync::{Arc, Mutex};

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

/// Detect a gap between two consecutive callbacks.
///
/// Returns `true` when the previous callback was non-empty and the current one
/// is either empty (a stall) or more than 4x larger than the previous (a gap
/// where frames were dropped).
pub fn detect_dropout(prev_frame_frames: u32, cur_frame_frames: u32) -> bool {
    (prev_frame_frames != 0 && cur_frame_frames > prev_frame_frames * 4)
        || (cur_frame_frames == 0 && prev_frame_frames > 0)
}

/// A running WASAPI loopback capture stream.
pub struct CaptureStream {
    stream: cpal::Stream,
    stats: Arc<Mutex<CaptureStats>>,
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

        let stats_cb = Arc::clone(&stats);
        let data_cb = move |data: &[f32], _: &cpal::InputCallbackInfo| {
            let mut s = stats_cb.lock().unwrap_or_else(|e| e.into_inner());
            let frames = (data.len() / channels) as u32;
            let rms = compute_rms(data);
            s.frames += u64::from(frames);
            s.last_frame_frames = frames;
            s.recent_rms = rms;
            if rms > s.peak_rms {
                s.peak_rms = rms;
            }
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

    /// Pause the stream.
    pub fn pause(&self) -> Result<(), CaptureError> {
        self.stream.pause().map_err(CaptureError::Play)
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
        assert_eq!(stats.dropouts, 0);
    }

    // Note: the task brief mentioned resampler paths (rubato `FftFixedIn` at
    // 44.1/96 kHz input). This crate has no resampler — capture uses the
    // device mix format as-is and the server's encode task requires 48 kHz —
    // so the synthetic buffers above are sized as 10 ms chunks at 44.1 kHz
    // (441) and 96 kHz (960) to exercise the pure functions with realistic
    // frame sizes. Device-change restart logic lives in the server crate's
    // capture thread and is not testable without hardware.
}
