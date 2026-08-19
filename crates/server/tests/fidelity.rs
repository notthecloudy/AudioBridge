//! Offline fidelity verification for the Opus encode/decode path.
//!
//! These tests prove where (if anywhere) the Opus codec alters the signal —
//! especially in the bass (20-250 Hz) region — by round-tripping synthetic
//! signals through the *real* production encoder
//! (`audiobridge_server::opus::OpusEncoder`, with the exact settings the
//! server uses) and a stock `opus::Decoder`.
//!
//! All signals are 48 kHz stereo interleaved f32, matching the capture and
//! encode pipeline. The encoder's 6.5 ms lookahead (312 samples per channel at
//! 48 kHz) is trimmed from the decoded output so measurements compare aligned
//! signals. The per-frequency delta tables are printed to stderr so the
//! numbers are visible in test output.

use audiobridge_audio::analysis::{
    AUDIBLE_SWEEP_FREQUENCIES, compare_frequency_response, generate_frequency_sweep, measure_audio,
    tone_amplitude,
};
use audiobridge_audio::capture::linear_to_dbfs;
use audiobridge_server::opus::{Mode, OpusEncoder};

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: u16 = 2;
const SECONDS_PER_TONE: f32 = 0.5;
const AMPLITUDE: f32 = 0.5;
/// Opus encoder lookahead at 48 kHz (6.5 ms), per channel. The decoder output
/// includes this pre-roll; trimming it aligns the decoded signal with the
/// input so amplitude measurements are not biased by the delay.
const OPUS_PRE_SKIP: usize = 312;

/// Encode `pcm` with the real production encoder in `mode`, decode with a
/// stock `opus::Decoder`, and return the decoded samples aligned with the
/// input (encoder lookahead trimmed, trailing padding removed).
fn encode_decode(mode: Mode, pcm: &[f32]) -> Vec<f32> {
    let frame_samples = mode.frame_samples();
    // Pad to a whole number of frames, leaving room for the lookahead so the
    // trimmed output still covers the entire input.
    let padded_len = (pcm.len() + OPUS_PRE_SKIP * 2).div_ceil(frame_samples) * frame_samples;
    let mut padded = pcm.to_vec();
    padded.resize(padded_len, 0.0);

    let mut enc = OpusEncoder::new().unwrap();
    enc.set_mode(mode).unwrap();
    let mut dec = opus::Decoder::new(SAMPLE_RATE, opus::Channels::Stereo).unwrap();
    let mut out = vec![0u8; 4000];
    let mut decoded = Vec::with_capacity(padded_len);
    for chunk in padded.chunks_exact(frame_samples) {
        let n = enc.encode(chunk, &mut out).unwrap();
        let mut frame = vec![0f32; frame_samples];
        let frames = dec.decode_float(&out[..n], &mut frame, false).unwrap();
        assert_eq!(frames, frame_samples / 2, "decoded frame length mismatch");
        decoded.extend_from_slice(&frame);
    }
    decoded.drain(..OPUS_PRE_SKIP * 2);
    decoded.truncate(pcm.len());
    decoded
}

/// Print a per-frequency delta table to stderr.
fn print_response_table(
    mode: Mode,
    response: &[audiobridge_audio::analysis::FrequencyResponsePoint],
) {
    eprintln!(
        "--- frequency response: {} mode ({} kbps, {} ms frames) ---",
        mode.name(),
        mode.bitrate() / 1000,
        mode.ptime_ms()
    );
    eprintln!("  freq(Hz)  source(dBFS)  decoded(dBFS)  delta(dB)");
    for p in response {
        eprintln!(
            "  {:>7.0}  {:>11.2}  {:>12.2}  {:>+8.2}",
            p.frequency_hz, p.source_dbfs, p.test_dbfs, p.delta_db
        );
    }
}

#[test]
fn opus_frequency_response_roundtrip() {
    let source = generate_frequency_sweep(
        &AUDIBLE_SWEEP_FREQUENCIES,
        SAMPLE_RATE,
        SECONDS_PER_TONE,
        AMPLITUDE,
    );

    for mode in [Mode::Stable, Mode::LowLatency, Mode::Ultra] {
        let decoded = encode_decode(mode, &source);
        let response = compare_frequency_response(
            &source,
            &decoded,
            SAMPLE_RATE,
            CHANNELS,
            SECONDS_PER_TONE,
            &AUDIBLE_SWEEP_FREQUENCIES,
        );
        assert_eq!(response.len(), AUDIBLE_SWEEP_FREQUENCIES.len());
        print_response_table(mode, &response);

        let worst = response
            .iter()
            .max_by(|a, b| a.delta_db.abs().partial_cmp(&b.delta_db.abs()).unwrap())
            .unwrap();
        let bass_worst = response
            .iter()
            .filter(|p| p.frequency_hz <= 250.0)
            .max_by(|a, b| a.delta_db.abs().partial_cmp(&b.delta_db.abs()).unwrap())
            .unwrap();

        // The 20-250 Hz bass band must stay within 3 dB in every mode.
        assert!(
            bass_worst.delta_db.abs() <= 3.0,
            "{} mode: bass (20-250 Hz) worst delta {:.2} dB at {} Hz",
            mode.name(),
            bass_worst.delta_db,
            bass_worst.frequency_hz
        );

        // Stable mode (128 kbps, complexity 10) must keep every frequency
        // within 3 dB.
        if mode == Mode::Stable {
            assert!(
                worst.delta_db.abs() <= 3.0,
                "stable mode: worst delta {:.2} dB at {} Hz",
                worst.delta_db,
                worst.frequency_hz
            );
        }

        // Ultra mode at 64 kbps rolls off the top end: the psychoacoustic
        // model discards high-frequency energy to fit the bit budget. Measured
        // (2026-08): 10 kHz ≈ -6.3 dB, 15 kHz ≈ -28.9 dB, 20 kHz ≈ -40.9 dB.
        // The bass band — the fidelity concern — is unaffected. Lock in a
        // documented loose bound so a future encoder change that worsens this
        // is caught.
        if mode == Mode::Ultra {
            let hf = response
                .iter()
                .find(|p| p.frequency_hz == 10_000.0)
                .unwrap();
            assert!(
                hf.delta_db >= -7.0,
                "ultra mode: 10 kHz must stay above -7 dB (measured {:.2} dB)",
                hf.delta_db
            );
        }
    }
}

#[test]
fn opus_stereo_separation() {
    let frames = (SAMPLE_RATE as f32 * 0.5) as usize; // 0.5 s at 48 kHz
    let mut left_only = Vec::with_capacity(frames * 2);
    let mut right_only = Vec::with_capacity(frames * 2);
    let mut center = Vec::with_capacity(frames * 2);
    let mut inverted = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let t = i as f32 / SAMPLE_RATE as f32;
        let s = (2.0 * std::f32::consts::PI * 1_000.0 * t).sin() * AMPLITUDE;
        left_only.extend([s, 0.0]);
        right_only.extend([0.0, s]);
        center.extend([s, s]);
        inverted.extend([s, -s]);
    }

    let mode = Mode::Stable;
    for (name, signal) in [
        ("left_only", &left_only),
        ("right_only", &right_only),
        ("center", &center),
        ("inverted", &inverted),
    ] {
        let decoded = encode_decode(mode, signal);
        let m = measure_audio(&decoded, SAMPLE_RATE, CHANNELS);
        let corr = m.stereo_correlation;
        eprintln!("--- stereo separation: {name} (stable mode) ---");
        eprintln!(
            "  channel RMS: L={:.6} R={:.6}  correlation: {}",
            m.channel_rms[0],
            m.channel_rms[1],
            corr.map(|c| format!("{c:.4}"))
                .unwrap_or_else(|| "n/a".into())
        );

        match name {
            "left_only" => {
                let rel_db = 20.0 * (m.channel_rms[1] / m.channel_rms[0].max(1e-9)).log10();
                assert!(
                    rel_db <= -40.0,
                    "left-only: right channel {rel_db:.1} dBFS relative to left (must be <= -40)"
                );
            }
            "right_only" => {
                let rel_db = 20.0 * (m.channel_rms[0] / m.channel_rms[1].max(1e-9)).log10();
                assert!(
                    rel_db <= -40.0,
                    "right-only: left channel {rel_db:.1} dBFS relative to right (must be <= -40)"
                );
            }
            "center" => assert!(
                corr.unwrap() > 0.99,
                "center must stay correlated > 0.99 (got {:?})",
                corr
            ),
            "inverted" => assert!(
                corr.unwrap() < -0.99,
                "inverted must stay anti-correlated < -0.99 (got {:?})",
                corr
            ),
            _ => unreachable!(),
        }
    }
}

#[test]
fn opus_gain_roundtrip() {
    let frames = (SAMPLE_RATE as f32 * 0.5) as usize; // 0.5 s at 48 kHz
    let mut source = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let t = i as f32 / SAMPLE_RATE as f32;
        let s = (2.0 * std::f32::consts::PI * 1_000.0 * t).sin() * AMPLITUDE;
        source.extend([s, s]);
    }

    let decoded = encode_decode(Mode::Stable, &source);
    let src_amp = tone_amplitude(&source, SAMPLE_RATE, CHANNELS, 1_000.0);
    let dec_amp = tone_amplitude(&decoded, SAMPLE_RATE, CHANNELS, 1_000.0);
    let delta_db = linear_to_dbfs(dec_amp) - linear_to_dbfs(src_amp);

    eprintln!("--- gain roundtrip (stable mode) ---");
    eprintln!(
        "  source amplitude: {src_amp:.6} ({:.2} dBFS)",
        linear_to_dbfs(src_amp)
    );
    eprintln!(
        "  decoded amplitude: {dec_amp:.6} ({:.2} dBFS)",
        linear_to_dbfs(dec_amp)
    );
    eprintln!("  delta: {delta_db:+.2} dB");

    assert!(
        delta_db.abs() <= 1.0,
        "decoded tone amplitude must be within ±1 dB of source (got {delta_db:+.2} dB)"
    );
}
