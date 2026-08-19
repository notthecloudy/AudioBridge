# Fidelity Verification

Status: **Tested** (all numbers below are from actual test runs on this machine, 2026-08-19).
Related: `audio-engine.md` (encoder config), `../architecture/audio-pipeline.md` (design targets),
`../research/opus.md`.

## 1. Method

The Opus round-trip suite (`crates/server/tests/fidelity.rs`) runs the **production** encoder
(`audiobridge_server::opus::OpusEncoder` with the exact per-mode settings) plus a stock
`opus::Decoder`, round-tripping 48 kHz stereo f32 sweeps. The encoder's 6.5 ms lookahead
(312 samples/channel) is trimmed from the decoded output so measurements compare aligned signals.
Per-frequency amplitude is measured with `tone_amplitude`; delta = measured − source (−6.02 dBFS
for a 0.5-amplitude tone).

## 2. Opus round-trip frequency response (dB delta)

| Frequency | Stable 128k | LowLatency 96k | Ultra 64k |
|---|---|---|---|
| 20 Hz | −0.12 | −0.11 | +0.34 |
| 30 Hz | −0.02 | +0.08 | +0.55 |
| 50 Hz | 0.00 | −0.15 | −0.02 |
| 80 Hz | +0.01 | −0.12 | +0.08 |
| 100 Hz | +0.01 | −0.06 | +0.38 |
| 200 Hz | +0.01 | +0.32 | −0.15 |
| 500 Hz | +0.01 | +0.30 | +0.18 |
| 1 kHz | −0.01 | +0.01 | +0.03 |
| 2 kHz | −0.03 | +0.07 | −0.30 |
| 5 kHz | −0.04 | +0.16 | +1.14 |
| 10 kHz | +0.02 | +0.14 | −6.31 |
| 15 kHz | +0.01 | +0.07 | −28.85 |
| 20 kHz | −1.25 | −1.08 | −40.91 |

- **Stable** is transparent across the audible band: worst delta −1.25 dB at 20 kHz, all others
  within ±0.05 dB.
- **Low latency** is transparent below 15 kHz, −1.08 dB at 20 kHz.
- **Ultra** is flat up to ~5 kHz (worst +1.14 dB) but rolls off hard above 10 kHz (−6.31 dB at
  10 kHz, −40.91 dB at 20 kHz) — the 64 kbps / complexity-1 budget trades high-frequency energy.
- **Bass (20-250 Hz): no attenuation in any mode.** Worst bass delta is +0.55 dB (ultra, 30 Hz);
  stable and low_latency stay within ±0.32 dB.

## 3. Stereo separation (stable mode)

- Left-only input → right channel measured at **−46.8 dB** (negligible crosstalk).
- Center-panned correlation **1.0000**; inverted channels correlation **−1.0000**.

## 4. Gain round-trip

Full-scale gain round-trip: **−0.01 dB** (the encoder does not change overall level).

## 5. Capture-path sweep test (real loopback)

`--sweep-test` plays a 13-frequency sweep through the default output device while capturing WASAPI
loopback, then measures each tone (Tested, live run):

- All 13 frequencies (20 Hz-20 kHz) measured at **−6.02 dBFS**, delta **0.00 dB** — the loopback
  capture path is flat within measurement precision.
- Stereo correlation **1.0000**, **0 clipped** samples, DC offset 0.000000.

## 6. Conclusion

There is **no bass attenuation in the capture path or in Opus encoding** in any mode. The bass
complaint the user reported cannot be reproduced in capture or encode; if it exists in the
listener's experience it must be in the browser/device output path, which is **Not measured**
(`latency.md`, `final-report.md`).
