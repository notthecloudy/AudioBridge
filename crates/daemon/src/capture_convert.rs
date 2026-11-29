//! Sample decoding, downmixing, and resampling shared by the Windows WASAPI
//! loopback backend.
//!
//! This module is compiled on Windows and under `cfg(test)` on every host, so
//! the pure conversion math can be exercised without an audio device. The
//! realtime path preallocates every buffer and performs no heap growth per
//! callback once the converter has been constructed.

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler};

/// The pipeline contract: every backend emits 48 kHz stereo f32.
pub(crate) const TARGET_SAMPLE_RATE: u32 = 48_000;
pub(crate) const TARGET_CHANNELS: usize = 2;

/// Center and surround downmix gain (ITU-R BS.775 / `-3 dB`).
const SURROUND_GAIN: f32 = std::f32::consts::FRAC_1_SQRT_2;
/// Common LFE downmix gain used by Windows and FFmpeg (`-6 dB`).
const LFE_GAIN: f32 = 0.5;
/// Flush values below this to zero so denormal arithmetic cannot leak into the
/// pipeline when a silent or very quiet graph runs for hours.
const DENORMAL_FLOOR: f32 = 1.0e-20;
/// Speaker positions the 5.1 downmix assumes: FL, FR, FC, LFE, BL, BR.
const SURROUND_5_1_MASK: u32 = 0x3F;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SampleEncoding {
    F32,
    I16,
    /// Packed 24-bit samples in three bytes.
    I24,
    /// 24 valid bits left-aligned in a four-byte container.
    I24In32,
    I32,
}

impl SampleEncoding {
    pub(crate) const fn bytes_per_sample(self) -> usize {
        match self {
            Self::I16 => 2,
            Self::I24 => 3,
            Self::F32 | Self::I24In32 | Self::I32 => 4,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SourceFormat {
    pub(crate) sample_rate: u32,
    pub(crate) channels: u16,
    pub(crate) encoding: SampleEncoding,
}

impl SourceFormat {
    pub(crate) fn new(
        sample_rate: u32,
        channels: u16,
        encoding: SampleEncoding,
    ) -> Result<Self, ConvertError> {
        if !matches!(sample_rate, 44_100 | 48_000 | 96_000) {
            return Err(ConvertError::UnsupportedRate(sample_rate));
        }
        if !matches!(channels, 1 | 2 | 6) {
            return Err(ConvertError::UnsupportedChannels(channels));
        }
        Ok(Self {
            sample_rate,
            channels,
            encoding,
        })
    }

    pub(crate) const fn block_align(self) -> usize {
        self.channels as usize * self.encoding.bytes_per_sample()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConvertError {
    UnsupportedRate(u32),
    UnsupportedChannels(u16),
    UnsupportedChannelMask(u32),
    Resampler(String),
}

impl std::fmt::Display for ConvertError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedRate(rate) => write!(
                f,
                "unsupported sample rate {rate} Hz (expected 44100, 48000, or 96000)"
            ),
            Self::UnsupportedChannels(channels) => write!(
                f,
                "unsupported channel count {channels} (expected mono, stereo, or 5.1)"
            ),
            Self::UnsupportedChannelMask(mask) => write!(
                f,
                "unsupported 5.1 channel mask {mask:#x} (expected front left, front right, center, LFE, back left, back right)"
            ),
            Self::Resampler(error) => write!(f, "resampler initialization failed: {error}"),
        }
    }
}

impl std::error::Error for ConvertError {}

/// Reject a 5.1 packet whose speaker mask is not the standard layout the
/// downmix coefficients assume. Mono and stereo packets do not carry a
/// meaningful mask.
pub(crate) fn validate_channel_mask(channels: u16, mask: u32) -> Result<(), ConvertError> {
    if channels == 6 && mask & SURROUND_5_1_MASK != SURROUND_5_1_MASK {
        return Err(ConvertError::UnsupportedChannelMask(mask));
    }
    Ok(())
}

/// Decode one interleaved frame sample from `bytes` at `channel`.
fn sample_at(frame: &[u8], channel: usize, encoding: SampleEncoding) -> f32 {
    let width = encoding.bytes_per_sample();
    let start = channel * width;
    let bytes = &frame[start..start + width];
    match encoding {
        SampleEncoding::F32 => f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        SampleEncoding::I16 => i16::from_le_bytes([bytes[0], bytes[1]]) as f32 * (1.0 / 32_768.0),
        SampleEncoding::I24 => {
            // Sign-extend the packed 24-bit value, then scale by 2^23.
            let value = (bytes[0] as i32) | ((bytes[1] as i32) << 8) | ((bytes[2] as i32) << 16);
            ((value << 8) >> 8) as f32 * (1.0 / 8_388_608.0)
        }
        // WAVEFORMATEXTENSIBLE places the valid bits in the most significant
        // positions of the container, so the 2^31 scale is correct for both
        // 24-in-32 and full 32-bit integer samples.
        SampleEncoding::I24In32 | SampleEncoding::I32 => {
            i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f32
                * (1.0 / 2_147_483_648.0)
        }
    }
}

/// Clamp to the pipeline range, reject non-finite values, and flush denormals.
fn sanitize(sample: f32) -> f32 {
    if !sample.is_finite() {
        return 0.0;
    }
    let clamped = sample.clamp(-1.0, 1.0);
    if clamped.abs() < DENORMAL_FLOOR {
        0.0
    } else {
        clamped
    }
}

/// Decode an interleaved source buffer and downmix it to stereo at the source
/// rate. Clears `out`, writes interleaved L/R frames, and returns the number of
/// frames produced. A trailing partial frame is ignored.
pub(crate) fn decode_downmix(raw: &[u8], format: SourceFormat, out: &mut Vec<f32>) -> usize {
    out.clear();
    let block_align = format.block_align();
    if block_align == 0 {
        return 0;
    }
    let frames = raw.len() / block_align;
    out.reserve(frames * TARGET_CHANNELS);
    for frame in raw.chunks_exact(block_align) {
        match format.channels {
            1 => {
                let mono = sanitize(sample_at(frame, 0, format.encoding));
                out.push(mono);
                out.push(mono);
            }
            2 => {
                out.push(sanitize(sample_at(frame, 0, format.encoding)));
                out.push(sanitize(sample_at(frame, 1, format.encoding)));
            }
            6 => {
                let front_left = sample_at(frame, 0, format.encoding);
                let front_right = sample_at(frame, 1, format.encoding);
                let center = sample_at(frame, 2, format.encoding);
                let lfe = sample_at(frame, 3, format.encoding);
                let surround_left = sample_at(frame, 4, format.encoding);
                let surround_right = sample_at(frame, 5, format.encoding);
                let left = front_left
                    + SURROUND_GAIN * center
                    + LFE_GAIN * lfe
                    + SURROUND_GAIN * surround_left;
                let right = front_right
                    + SURROUND_GAIN * center
                    + LFE_GAIN * lfe
                    + SURROUND_GAIN * surround_right;
                out.push(sanitize(left));
                out.push(sanitize(right));
            }
            // `SourceFormat::new` rejects every other channel count.
            _ => {
                out.push(0.0);
                out.push(0.0);
            }
        }
    }
    frames
}

/// Maps WASAPI device frame indices to capture-clock microseconds.
///
/// The first packet of a session establishes the base index. A packet flagged
/// as discontinuous rebases the base so a device reset or an overrun cannot
/// make the capture clock jump; frames already emitted are preserved, so the
/// timestamp stays monotonic and the missing audio is treated as dropped.
#[derive(Debug, Default)]
pub(crate) struct DeviceClock {
    base: Option<u64>,
    /// Frames already accounted for relative to the base index.
    frames: u64,
}

impl DeviceClock {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn timestamp_us(
        &mut self,
        index: u64,
        discontinuity: bool,
        sample_rate: u32,
    ) -> u64 {
        if discontinuity || self.base.is_none() {
            self.base = Some(index.saturating_sub(self.frames));
        }
        let base = self.base.unwrap_or(index);
        let frames = index.saturating_sub(base);
        // A backwards index without the discontinuity flag must not rewind the
        // capture clock.
        self.frames = self.frames.max(frames);
        self.frames * 1_000_000 / u64::from(sample_rate.max(1))
    }
}

/// Resampler chunk size in source frames. Rubato rounds the block up to a
/// multiple of `rate / gcd(rate, 48000)` and its filter delay is half of the
/// output block, so 294 frames at 44.1 kHz (294/320, 6.67 ms block, 3.3 ms
/// delay) instead of 588/640 at the default 480 (13.3 ms block, 6.7 ms
/// delay). 96 kHz keeps 480 frames (480/240, 5 ms).
fn resampler_chunk_size(sample_rate: u32) -> usize {
    match sample_rate {
        44_100 => 294,
        _ => 480,
    }
}

/// Converts one device format to 48 kHz stereo f32.
pub(crate) struct StereoConverter {
    format: SourceFormat,
    resampler: Option<Fft<f32>>,
    input_frames: usize,
    /// Interleaved stereo source-rate frames waiting for a full resampler chunk.
    accumulator: Vec<f32>,
    /// Interleaved stereo source-rate decode scratch.
    decode: Vec<f32>,
    /// Interleaved stereo resampler output scratch.
    resampled: Vec<f32>,
}

impl StereoConverter {
    /// `max_packet_frames` is the largest packet the WASAPI client can return;
    /// it sizes every scratch buffer up front so the realtime path never grows
    /// a heap allocation.
    pub(crate) fn new(
        format: SourceFormat,
        max_packet_frames: usize,
    ) -> Result<Self, ConvertError> {
        let format = SourceFormat::new(format.sample_rate, format.channels, format.encoding)?;
        let max_packet_frames = max_packet_frames.max(1);
        let (resampler, input_frames, accumulator) = if format.sample_rate == TARGET_SAMPLE_RATE {
            (None, 0, Vec::new())
        } else {
            let resampler = Fft::<f32>::new(
                format.sample_rate as usize,
                TARGET_SAMPLE_RATE as usize,
                resampler_chunk_size(format.sample_rate),
                TARGET_CHANNELS,
                FixedSync::Both,
            )
            .map_err(|error| ConvertError::Resampler(error.to_string()))?;
            let input_frames = resampler.input_frames_next();
            let capacity = (input_frames + max_packet_frames) * TARGET_CHANNELS;
            (Some(resampler), input_frames, Vec::with_capacity(capacity))
        };
        let output_frames = resampler
            .as_ref()
            .map(Resampler::output_frames_next)
            .unwrap_or(0);
        Ok(Self {
            format,
            resampler,
            input_frames,
            accumulator,
            decode: Vec::with_capacity(max_packet_frames * TARGET_CHANNELS),
            resampled: vec![0.0; output_frames * TARGET_CHANNELS],
        })
    }

    /// Decode one device packet and append every complete 48 kHz stereo frame
    /// to `out`. Returns the number of frames appended.
    pub(crate) fn process_into(
        &mut self,
        raw: &[u8],
        out: &mut Vec<f32>,
    ) -> Result<usize, ConvertError> {
        if self.resampler.is_none() {
            return Ok(decode_downmix(raw, self.format, out));
        }
        decode_downmix(raw, self.format, &mut self.decode);
        self.accumulator.extend_from_slice(&self.decode);
        out.clear();
        let needed = self.input_frames * TARGET_CHANNELS;
        while self.accumulator.len() >= needed {
            let resampler = self.resampler.as_mut().expect("resampler is present");
            let output_frames = resampler.output_frames_next();
            let output_samples = output_frames * TARGET_CHANNELS;
            if self.resampled.len() < output_samples {
                self.resampled.resize(output_samples, 0.0);
            }
            let input = InterleavedSlice::new(
                &self.accumulator[..needed],
                TARGET_CHANNELS,
                self.input_frames,
            )
            .map_err(|error| ConvertError::Resampler(error.to_string()))?;
            let mut output = InterleavedSlice::new_mut(
                &mut self.resampled[..output_samples],
                TARGET_CHANNELS,
                output_frames,
            )
            .map_err(|error| ConvertError::Resampler(error.to_string()))?;
            let (_, produced) = resampler
                .process_into_buffer(&input, &mut output, None)
                .map_err(|error| ConvertError::Resampler(error.to_string()))?;
            out.extend_from_slice(&self.resampled[..produced * TARGET_CHANNELS]);
            self.accumulator.drain(..needed);
        }
        Ok(out.len() / TARGET_CHANNELS)
    }

    /// Frames per complete resampler chunk, for diagnostics and tests.
    #[cfg(test)]
    pub(crate) fn input_frames_next(&self) -> usize {
        self.input_frames
    }

    /// True when a partial resampler chunk buffered from earlier packets is
    /// still waiting for output. The capture timestamp of that audio must not
    /// be replaced by the timestamp of the packet that completes the chunk.
    #[cfg(target_os = "windows")]
    pub(crate) fn has_pending(&self) -> bool {
        !self.accumulator.is_empty()
    }

    /// Resampler output frames per chunk, for tests.
    #[cfg(test)]
    pub(crate) fn output_frames_next(&self) -> usize {
        self.resampler
            .as_ref()
            .map(Resampler::output_frames_next)
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PI: f32 = std::f32::consts::PI;

    fn pack_i24(value: i32) -> [u8; 3] {
        let bytes = value.to_le_bytes();
        [bytes[0], bytes[1], bytes[2]]
    }

    #[test]
    fn stereo_44k1_to_48k_sine_keeps_length_and_energy() {
        let format = SourceFormat::new(44_100, 2, SampleEncoding::F32).expect("format");
        let mut converter = StereoConverter::new(format, 4096).expect("converter");
        assert_eq!(format.block_align(), 8);
        assert_eq!(
            converter.input_frames_next() * 48_000,
            44_100 * converter.output_frames_next()
        );
        let mut scratch = Vec::new();
        let mut chunk = Vec::new();
        let mut all = Vec::new();
        for start in (0..44_100).step_by(441) {
            let frames = (44_100 - start).min(441);
            scratch.clear();
            for frame in 0..frames {
                let time = (start + frame) as f32 / 44_100.0;
                let sample = (2.0 * PI * 440.0 * time).sin() * 0.5;
                scratch.extend_from_slice(&sample.to_le_bytes());
                scratch.extend_from_slice(&sample.to_le_bytes());
            }
            let produced = converter
                .process_into(&scratch, &mut chunk)
                .expect("resample");
            all.extend_from_slice(&chunk[..produced * 2]);
        }
        let frames = all.len() / 2;
        assert!(
            (47_800..=48_200).contains(&frames),
            "expected about 48000 output frames, got {frames}"
        );
        // Skip the resampler startup delay and the final edge.
        let body = &all[2_000 * 2..(frames - 2_000) * 2];
        let rms =
            (body.iter().map(|sample| sample * sample).sum::<f32>() / body.len() as f32).sqrt();
        assert!(
            (rms - 0.3535).abs() < 0.03,
            "expected a 0.5-amplitude sine RMS near 0.3535, got {rms}"
        );
        assert!(all.iter().all(|sample| sample.is_finite()));
    }

    #[test]
    fn stereo_96k_to_48k_halves_the_frame_count() {
        let format = SourceFormat::new(96_000, 2, SampleEncoding::F32).expect("format");
        let mut converter = StereoConverter::new(format, 4096).expect("converter");
        let mut scratch = Vec::new();
        let mut chunk = Vec::new();
        let mut all = Vec::new();
        for start in (0..9_600).step_by(480) {
            scratch.clear();
            for frame in 0..480 {
                let time = (start + frame) as f32 / 96_000.0;
                let sample = (2.0 * PI * 1_000.0 * time).sin() * 0.5;
                scratch.extend_from_slice(&sample.to_le_bytes());
                scratch.extend_from_slice(&sample.to_le_bytes());
            }
            let produced = converter
                .process_into(&scratch, &mut chunk)
                .expect("resample");
            all.extend_from_slice(&chunk[..produced * 2]);
        }
        let frames = all.len() / 2;
        assert!(
            (4_700..=4_800).contains(&frames),
            "expected about 4800 output frames from 9600 input frames, got {frames}"
        );
        assert!(all.iter().all(|sample| sample.is_finite()));
    }

    #[test]
    fn five_point_one_downmix_uses_standard_coefficients() {
        let format = SourceFormat::new(48_000, 6, SampleEncoding::F32).expect("format");
        let mut raw = Vec::new();
        for sample in [0.2_f32, 0.1, 0.4, 0.5, 0.2, 0.1] {
            raw.extend_from_slice(&sample.to_le_bytes());
        }
        let mut out = Vec::new();
        let frames = decode_downmix(&raw, format, &mut out);
        assert_eq!(frames, 1);
        assert_eq!(out.len(), 2);
        let expected_left = 0.2 + SURROUND_GAIN * 0.4 + LFE_GAIN * 0.5 + SURROUND_GAIN * 0.2;
        let expected_right = 0.1 + SURROUND_GAIN * 0.4 + LFE_GAIN * 0.5 + SURROUND_GAIN * 0.1;
        assert!((out[0] - expected_left).abs() < 1.0e-6);
        assert!((out[1] - expected_right).abs() < 1.0e-6);
    }

    #[test]
    fn downmix_clamps_and_flushes_denormals() {
        let format = SourceFormat::new(48_000, 6, SampleEncoding::F32).expect("format");
        let mut raw = Vec::new();
        for sample in [1.0_f32; 6] {
            raw.extend_from_slice(&sample.to_le_bytes());
        }
        let mut out = Vec::new();
        decode_downmix(&raw, format, &mut out);
        assert_eq!(out, vec![1.0, 1.0]);

        let quiet = SourceFormat::new(48_000, 2, SampleEncoding::F32).expect("format");
        let mut raw = Vec::new();
        raw.extend_from_slice(&1.0e-30_f32.to_le_bytes());
        raw.extend_from_slice(&(-1.0e-30_f32).to_le_bytes());
        decode_downmix(&raw, quiet, &mut out);
        assert_eq!(out[0].to_bits(), 0.0_f32.to_bits());
        assert_eq!(out[1].to_bits(), 0.0_f32.to_bits());
    }

    #[test]
    fn decodes_16_and_24_bit_pcm() {
        let format = SourceFormat::new(48_000, 2, SampleEncoding::I16).expect("format");
        let mut raw = Vec::new();
        for sample in [0_i16, 16_384, -16_384, 32_767, -32_768] {
            raw.extend_from_slice(&sample.to_le_bytes());
            raw.extend_from_slice(&sample.to_le_bytes());
        }
        let mut out = Vec::new();
        assert_eq!(decode_downmix(&raw, format, &mut out), 5);
        assert!((out[0] - 0.0).abs() < 1.0e-7);
        assert!((out[2] - 0.5).abs() < 1.0e-4);
        assert!((out[4] + 0.5).abs() < 1.0e-4);
        assert!((out[6] - 1.0).abs() < 1.0e-4);
        assert!((out[8] + 1.0).abs() < 1.0e-7);

        let format = SourceFormat::new(48_000, 2, SampleEncoding::I24).expect("format");
        let mut raw = Vec::new();
        for sample in [0_i32, 4_194_304, -4_194_304, 8_388_607, -8_388_608] {
            raw.extend_from_slice(&pack_i24(sample));
            raw.extend_from_slice(&pack_i24(sample));
        }
        out.clear();
        assert_eq!(decode_downmix(&raw, format, &mut out), 5);
        assert!((out[0] - 0.0).abs() < 1.0e-7);
        assert!((out[2] - 0.5).abs() < 1.0e-6);
        assert!((out[4] + 0.5).abs() < 1.0e-6);
        assert!((out[6] - 1.0).abs() < 1.0e-6);
        assert!((out[8] + 1.0).abs() < 1.0e-7);
    }

    #[test]
    fn decodes_24_in_32_and_32_bit_pcm() {
        let format = SourceFormat::new(48_000, 2, SampleEncoding::I24In32).expect("format");
        let mut raw = Vec::new();
        for sample in [0_i32, 4_194_304, -4_194_304] {
            let left = (sample << 8).to_le_bytes();
            let right = (sample << 8).to_le_bytes();
            raw.extend_from_slice(&left);
            raw.extend_from_slice(&right);
        }
        let mut out = Vec::new();
        assert_eq!(decode_downmix(&raw, format, &mut out), 3);
        assert!((out[0] - 0.0).abs() < 1.0e-7);
        assert!((out[2] - 0.5).abs() < 1.0e-6);
        assert!((out[4] + 0.5).abs() < 1.0e-6);

        let format = SourceFormat::new(48_000, 2, SampleEncoding::I32).expect("format");
        let mut raw = Vec::new();
        for sample in [0_i32, 1_073_741_824, -1_073_741_824] {
            raw.extend_from_slice(&sample.to_le_bytes());
            raw.extend_from_slice(&sample.to_le_bytes());
        }
        out.clear();
        assert_eq!(decode_downmix(&raw, format, &mut out), 3);
        assert!((out[0] - 0.0).abs() < 1.0e-7);
        assert!((out[2] - 0.5).abs() < 1.0e-6);
        assert!((out[4] + 0.5).abs() < 1.0e-6);
    }

    #[test]
    fn mono_is_duplicated_to_stereo() {
        let format = SourceFormat::new(48_000, 1, SampleEncoding::F32).expect("format");
        let mut raw = Vec::new();
        raw.extend_from_slice(&0.25_f32.to_le_bytes());
        raw.extend_from_slice(&(-0.75_f32).to_le_bytes());
        let mut out = Vec::new();
        assert_eq!(decode_downmix(&raw, format, &mut out), 2);
        assert_eq!(out, vec![0.25, 0.25, -0.75, -0.75]);
    }

    #[test]
    fn rejects_unsupported_channel_counts_and_rates() {
        assert_eq!(
            SourceFormat::new(48_000, 3, SampleEncoding::F32),
            Err(ConvertError::UnsupportedChannels(3))
        );
        assert_eq!(
            SourceFormat::new(48_000, 8, SampleEncoding::F32),
            Err(ConvertError::UnsupportedChannels(8))
        );
        assert_eq!(
            SourceFormat::new(32_000, 2, SampleEncoding::F32),
            Err(ConvertError::UnsupportedRate(32_000))
        );
        assert!(
            StereoConverter::new(
                SourceFormat {
                    sample_rate: 48_000,
                    channels: 3,
                    encoding: SampleEncoding::F32,
                },
                4096,
            )
            .is_err()
        );
    }

    #[test]
    fn stereo_48k_is_a_direct_passthrough() {
        let format = SourceFormat::new(48_000, 2, SampleEncoding::F32).expect("format");
        let mut converter = StereoConverter::new(format, 4096).expect("converter");
        let mut raw = Vec::new();
        raw.extend_from_slice(&0.5_f32.to_le_bytes());
        raw.extend_from_slice(&(-0.5_f32).to_le_bytes());
        let mut out = Vec::new();
        assert_eq!(converter.process_into(&raw, &mut out).expect("process"), 1);
        assert_eq!(out, vec![0.5, -0.5]);
    }

    #[test]
    fn device_clock_maps_frame_indices_to_microseconds() {
        let mut clock = DeviceClock::new();
        assert_eq!(clock.timestamp_us(48_000, false, 48_000), 0);
        assert_eq!(clock.timestamp_us(48_480, false, 48_000), 10_000);
        assert_eq!(clock.timestamp_us(49_440, false, 48_000), 30_000);

        // 44.1 kHz: 441 frames is 10 ms.
        let mut clock = DeviceClock::new();
        assert_eq!(clock.timestamp_us(4_410, false, 44_100), 0);
        assert_eq!(clock.timestamp_us(4_851, false, 44_100), 10_000);
    }

    #[test]
    fn device_clock_rebases_after_a_discontinuity() {
        let mut clock = DeviceClock::new();
        assert_eq!(clock.timestamp_us(1_000, false, 48_000), 0);
        assert_eq!(clock.timestamp_us(1_480, false, 48_000), 10_000);
        // The device index jumps by 7.5 s. The rebase keeps the capture clock
        // continuous instead of jumping forward with the missing audio.
        assert_eq!(clock.timestamp_us(361_480, true, 48_000), 10_000);
        assert_eq!(clock.timestamp_us(361_960, false, 48_000), 20_000);
        // A backwards index without the flag must not rewind the clock.
        assert_eq!(clock.timestamp_us(10, false, 48_000), 20_000);
    }

    #[test]
    fn resampler_chunks_stay_short_enough_for_low_latency() {
        let format = SourceFormat::new(44_100, 2, SampleEncoding::F32).expect("format");
        let converter = StereoConverter::new(format, 4096).expect("converter");
        assert!(
            converter.input_frames_next() <= 320,
            "44.1 kHz input chunk is {} frames",
            converter.input_frames_next()
        );
        assert_eq!(converter.input_frames_next(), 294);
        assert_eq!(converter.output_frames_next(), 320);
        // Output cadence must stay 48 kHz: the same duration on both sides.
        assert_eq!(
            converter.input_frames_next() * 48_000,
            44_100 * converter.output_frames_next()
        );

        let format = SourceFormat::new(96_000, 2, SampleEncoding::F32).expect("format");
        let converter = StereoConverter::new(format, 4096).expect("converter");
        assert_eq!(converter.input_frames_next(), 480);
        assert_eq!(converter.output_frames_next(), 240);
    }

    #[test]
    fn five_point_one_requires_the_standard_speaker_mask() {
        assert!(validate_channel_mask(6, 0x3F).is_ok());
        assert_eq!(
            validate_channel_mask(6, 0x0F),
            Err(ConvertError::UnsupportedChannelMask(0x0F))
        );
        // Mono and stereo masks are not part of the contract.
        assert!(validate_channel_mask(2, 0).is_ok());
        assert!(validate_channel_mask(1, 0).is_ok());
    }
}
