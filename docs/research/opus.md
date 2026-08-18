# Research: Opus / WebRTC Low-Latency Configuration (Aug 2026)

Status: **Verified** (RFC 6716/7587, Xiph, WebRTC source, WebKit, W3C stats spec)
Related: `../decisions/ADR-002-webrtc-transport.md`, `../architecture/audio-pipeline.md`

## 1. Recommended Opus encoder configuration

| Setting | Recommendation | Notes |
|---|---|---|
| Sample rate | 48000 Hz | Opus in WebRTC is 16k/48k only |
| Channels | 2 (stereo), `stereo:1` in SDP | System audio is stereo |
| Bitrate | 96–128 kbps CBR | 96 ≈ near-transparent music, 128 = transparent (Xiph); no latency effect |
| Complexity | 9 (desktop default) | CPU/quality only, zero latency effect; trivial on modern PC |
| Frame size | 20 ms (`ptime:20`) | Best balance; 10 ms only if measured budget demands it (doubles packet rate) |
| VBR/CBR | CBR | Predictable bandwidth; on LAN either is fine |
| DTX | Off | Continuous music; no silence |
| FEC | Opus in-band FEC on (`fec_enabled:1`) | Free on loss-free LAN; helps when loss > 0; no added latency |
| Application mode | `kAudio` (CELT-biased), NOT default `kVoip` | WebRTC's `voip` default biases toward speech; `audio` favors music |

**Latency knobs are only: frame size + receiver jitter buffer. Everything else is quality/bandwidth.**

## 2. End-to-end latency budget (LAN, one-way, stereo music)

| Stage | Typical ms | Lever |
|---|---|---|
| Capture buffer (WASAPI shared) | 10–20 | event-driven, ~10 ms request |
| APM (AEC/NS/AGC) | 0 | disabled for hi-fi capture (receive-only anyway) |
| Opus frame + lookahead | ~26 | ptime 20 + ~6 ms lookahead |
| Packetize/encrypt | ~1 | — |
| Network one-way | RTT/2 ≈ 1–5 | host candidates only, no TURN |
| Receiver jitter buffer (NetEq) | 20–60 | WebKit implements `jitterBufferTarget` — can floor low on loss-free LAN |
| Decode | 2–5 | — |
| Render/playout (iOS) | ~10–40 | 128-frame render quantum (2.67 ms @48k) + CoreMedia buffering; WebKit pulls more often (PollSamplesCount=1) |
| **Realistic total** | **~70–150 ms** | Good Wi-Fi; wired is lower |

Rules: no app-level buffering (play the remote track straight into the element), direct host candidates,
no extra JS/AudioWorklet buffering on the receiver.

## 3. Clock drift and resampling

- RTP timestamps come from the capture clock; RTCP Sender Reports map RTP↔NTP. The receiver's jitter
  buffer (NetEq/WebKit) absorbs drift via time-stretching. **The sender does not need to capture at
  exactly 48 kHz**, and drift compensation is largely receiver-side.
- Nominal-rate drift is negligible for <2 h sessions (~0.2 s/h worst case, absorbed by NetEq).
- **Resample to 48 kHz** as the Opus input if the device mix format differs (44.1/96 kHz):
  - Rust: **rubato** — synchronous FFT resampler (`FftFixedIn`) for fixed ratios; asynchronous sinc only
    if live ratio adjustment is needed (it isn't). Inline, no extra buffering (~+0 ms).
  - (C# would use WASAPI `AUTOCONVERTPCM` native SRC or NAudio DMO resampler — not applicable after ADR-001.)

## 4. Latency measurement plan (no phone-side clock sync)

Industry-standard estimator (RTMA / webrtc-developers MOS):

```
latency_est_ms ≈ roundTripTime/2                 // candidate-pair.currentRoundTripTime or remote-inbound-rtp
               + jitterBufferDelay/jitterBufferEmittedCount   // inbound-rtp, differenced over a window
               + totalPlayoutDelay (if exposed)  // media-playout report
               + ptime (20)
               + capture+render constants (calibrate once, ~30 ms)
```

- Poll every 1 s; report a **rolling p95**, not the mean (latency complaints track the worst 5%).
- **Safari caveat:** `roundTripTime` and `currentRoundTripTime` are exposed reliably; `jitterBufferDelay`
  /`totalPlayoutDelay` support on iOS is **unverified** (WebKit bug 212668). If absent, fall back to
  `RTT/2 + ptime + constants` and label the number as an estimate ("~X ms").
- Echo-based calibration (play marker via PC speakers, capture with PC mic, compare on phone via control
  channel) is practical only as a one-off calibration of the fixed constants — not a live metric.
- Use `receiver.jitterBufferTarget` (implemented in WebKit) as a *control*, not a measurement.

## 5. Bitrate / CPU reality check

96–128 kbps stereo Opus is plenty for music over Wi-Fi (~12–16 KB/s bandwidth — not a constraint).
No reason for 160–192 kbps. Encoding stereo @48k at complexity 9 uses <5% of one modern core.

## Sources

- RFC 6716 (Opus codec: frame sizes, complexity, 48k fullband)
- RFC 7587 §3.1.1 (RTP/Opus: 64–128 kbps fullband stereo music recommended)
- Xiph Wiki *Opus Recommended Settings* (2024): 96–128 transparent music, 20 ms rationale
- WebRTC `audio_encoder_opus_config.cc`: defaults kVoip, complexity 9 desktop/5 mobile, FEC off, 20 ms
- RTMA *Measuring Audio Latency & Jitter Buffer Delay*; webrtc-developers *How to calculate MOS*
- webrtcHacks *How NetEQ Provides Smooth Audio* (2025)
- W3C webrtc-stats TR (2025): roundTripTime, jitterBufferDelay, estimatedPlayoutTimestamp, media-playout
- WebKit PR #61669 (`jitterBufferTarget`); WebKit changeset 284860 (pull cadence for latency)
- Web Audio render-quantum explainer (128 frames = 2.67 ms @48k)
- rubato docs/repo: `FftFixedIn` synchronous vs asynchronous sinc
- WebKit bug 212668 (missing WebRTC metrics in iOS Safari — **unverified** current status)

## Assumptions / unverified

- `jitterBufferDelay`/`totalPlayoutDelay` availability on iOS 26 Safari (see above).
- NetEq minimum jitter buffer on Safari with `jitterBufferTarget` set low — needs Phase 2/3 measurement.
