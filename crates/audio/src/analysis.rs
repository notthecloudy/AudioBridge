//! Audio transparency analysis helpers.
//!
//! These functions are intentionally deterministic and dependency-free so they
//! can be used both by automated tests and by future capture/stream comparison
//! tools without pulling DSP code into the hot path.

use std::f32::consts::PI;

use crate::capture::{compute_peak, compute_rms, linear_to_dbfs};

/// Core measurements for an interleaved f32 audio buffer.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioMetrics {
    pub sample_rate: u32,
    pub channels: u16,
    pub frames: usize,
    pub rms: f32,
    pub peak: f32,
    pub dc_offset: f32,
    pub clipped_samples: usize,
    pub channel_rms: Vec<f32>,
    pub channel_peak: Vec<f32>,
    /// Pearson correlation between left and right for stereo buffers.
    pub stereo_correlation: Option<f32>,
}

/// Per-frequency source-vs-test amplitude comparison.
#[derive(Debug, Clone, PartialEq)]
pub struct FrequencyResponsePoint {
    pub frequency_hz: f32,
    pub source_dbfs: f32,
    pub test_dbfs: f32,
    pub delta_db: f32,
}

/// Frequencies used by AudioBridge's transparency sweep tests.
pub const AUDIBLE_SWEEP_FREQUENCIES: [f32; 13] = [
    20.0, 30.0, 50.0, 80.0, 100.0, 200.0, 500.0, 1_000.0, 2_000.0, 5_000.0, 10_000.0, 15_000.0,
    20_000.0,
];

/// Measure levels, clipping, DC offset, and stereo relationship.
pub fn measure_audio(samples: &[f32], sample_rate: u32, channels: u16) -> AudioMetrics {
    let channels_usize = usize::from(channels.max(1));
    let frames = samples.len() / channels_usize;
    let mut channel_sum = vec![0.0f64; channels_usize];
    let mut channel_sq = vec![0.0f64; channels_usize];
    let mut channel_peak = vec![0.0f32; channels_usize];
    let mut clipped_samples = 0usize;

    for frame in samples.chunks_exact(channels_usize) {
        for (ch, sample) in frame.iter().enumerate() {
            let s = *sample;
            channel_sum[ch] += f64::from(s);
            channel_sq[ch] += f64::from(s * s);
            channel_peak[ch] = channel_peak[ch].max(s.abs());
            if s.abs() >= 1.0 {
                clipped_samples += 1;
            }
        }
    }

    let denom = frames.max(1) as f64;
    let channel_rms = channel_sq
        .iter()
        .map(|sum| (sum / denom).sqrt() as f32)
        .collect::<Vec<_>>();
    let dc_offset = if samples.is_empty() {
        0.0
    } else {
        (channel_sum.iter().sum::<f64>() / samples.len() as f64) as f32
    };

    AudioMetrics {
        sample_rate,
        channels,
        frames,
        rms: compute_rms(samples),
        peak: compute_peak(samples),
        dc_offset,
        clipped_samples,
        channel_rms,
        channel_peak,
        stereo_correlation: stereo_correlation(samples, channels),
    }
}

/// Generate sequential stereo sine tones for sweep testing.
pub fn generate_frequency_sweep(
    frequencies_hz: &[f32],
    sample_rate: u32,
    seconds_per_tone: f32,
    amplitude: f32,
) -> Vec<f32> {
    let frames_per_tone = (sample_rate as f32 * seconds_per_tone).round().max(1.0) as usize;
    let mut out = Vec::with_capacity(frames_per_tone * frequencies_hz.len() * 2);
    for frequency in frequencies_hz {
        for i in 0..frames_per_tone {
            let t = i as f32 / sample_rate as f32;
            let sample = (2.0 * PI * *frequency * t).sin() * amplitude;
            out.push(sample);
            out.push(sample);
        }
    }
    out
}

/// Compare sequential tone amplitudes between a source and test buffer.
pub fn compare_frequency_response(
    source: &[f32],
    test: &[f32],
    sample_rate: u32,
    channels: u16,
    seconds_per_tone: f32,
    frequencies_hz: &[f32],
) -> Vec<FrequencyResponsePoint> {
    let channels_usize = usize::from(channels.max(1));
    let frames_per_tone = (sample_rate as f32 * seconds_per_tone).round().max(1.0) as usize;
    let samples_per_tone = frames_per_tone * channels_usize;

    frequencies_hz
        .iter()
        .enumerate()
        .filter_map(|(idx, frequency)| {
            let start = idx * samples_per_tone;
            let end = start + samples_per_tone;
            let source_tone = source.get(start..end)?;
            let test_tone = test.get(start..end)?;
            let source_amp = tone_amplitude(source_tone, sample_rate, channels, *frequency);
            let test_amp = tone_amplitude(test_tone, sample_rate, channels, *frequency);
            let source_dbfs = linear_to_dbfs(source_amp);
            let test_dbfs = linear_to_dbfs(test_amp);
            Some(FrequencyResponsePoint {
                frequency_hz: *frequency,
                source_dbfs,
                test_dbfs,
                delta_db: test_dbfs - source_dbfs,
            })
        })
        .collect()
}

/// Measure a sine component amplitude with a single-bin DFT.
pub fn tone_amplitude(samples: &[f32], sample_rate: u32, channels: u16, frequency_hz: f32) -> f32 {
    let channels_usize = usize::from(channels.max(1));
    let frames = samples.len() / channels_usize;
    if frames == 0 {
        return 0.0;
    }
    let mut re = 0.0f64;
    let mut im = 0.0f64;
    for (i, frame) in samples.chunks_exact(channels_usize).enumerate() {
        let mono = frame.iter().copied().sum::<f32>() / channels_usize as f32;
        let phase =
            2.0 * std::f64::consts::PI * frequency_hz as f64 * i as f64 / sample_rate as f64;
        re += f64::from(mono) * phase.cos();
        im -= f64::from(mono) * phase.sin();
    }
    (2.0 * (re * re + im * im).sqrt() / frames as f64) as f32
}

fn stereo_correlation(samples: &[f32], channels: u16) -> Option<f32> {
    if channels < 2 {
        return None;
    }
    let channels_usize = usize::from(channels);
    let frames = samples.len() / channels_usize;
    if frames == 0 {
        return None;
    }

    let mut sum_l = 0.0f64;
    let mut sum_r = 0.0f64;
    for frame in samples.chunks_exact(channels_usize) {
        sum_l += f64::from(frame[0]);
        sum_r += f64::from(frame[1]);
    }
    let mean_l = sum_l / frames as f64;
    let mean_r = sum_r / frames as f64;

    let mut num = 0.0f64;
    let mut den_l = 0.0f64;
    let mut den_r = 0.0f64;
    for frame in samples.chunks_exact(channels_usize) {
        let l = f64::from(frame[0]) - mean_l;
        let r = f64::from(frame[1]) - mean_r;
        num += l * r;
        den_l += l * l;
        den_r += r * r;
    }
    if den_l == 0.0 || den_r == 0.0 {
        return None;
    }
    Some((num / (den_l * den_r).sqrt()) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measure_audio_reports_peak_rms_dc_and_clipping() {
        let samples = [0.5, -0.5, 1.0, -1.0];
        let metrics = measure_audio(&samples, 48_000, 2);
        assert_eq!(metrics.sample_rate, 48_000);
        assert_eq!(metrics.channels, 2);
        assert_eq!(metrics.frames, 2);
        assert!((metrics.rms - 0.7905694).abs() < 1e-6);
        assert_eq!(metrics.peak, 1.0);
        assert_eq!(metrics.clipped_samples, 2);
        assert_eq!(metrics.dc_offset, 0.0);
        assert_eq!(metrics.channel_peak, vec![1.0, 1.0]);
    }

    #[test]
    fn stereo_correlation_detects_center_and_inverted_signals() {
        let mut center = Vec::new();
        let mut inverted = Vec::new();
        for i in 0..480 {
            let s = (2.0 * PI * 1_000.0 * i as f32 / 48_000.0).sin();
            center.extend([s, s]);
            inverted.extend([s, -s]);
        }

        let center = measure_audio(&center, 48_000, 2);
        let inverted = measure_audio(&inverted, 48_000, 2);
        assert!(center.stereo_correlation.unwrap() > 0.99);
        assert!(inverted.stereo_correlation.unwrap() < -0.99);
    }

    #[test]
    fn frequency_response_detects_bass_attenuation() {
        let freqs = [50.0, 1_000.0];
        let source = generate_frequency_sweep(&freqs, 48_000, 0.1, 0.5);
        let mut test = source.clone();
        let first_tone_samples = 4_800 * 2;
        for s in &mut test[..first_tone_samples] {
            *s *= 0.5;
        }

        let response = compare_frequency_response(&source, &test, 48_000, 2, 0.1, &freqs);
        assert_eq!(response.len(), 2);
        assert!((response[0].delta_db - -6.0206).abs() < 0.1);
        assert!(response[1].delta_db.abs() < 0.1);
    }
}
