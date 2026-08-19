# Latency

Status: **Tested** (live end-to-end runs with a Playwright Chromium receiver on this machine,
2026-08-19; all values below are measured, unmeasured stages are labeled).
Related: `audio-engine.md` (capture timing), `network-protocol.md` (breakdown), `diagnostics.md`
(measurement method), `final-report.md`.

## 1. Measured end-to-end breakdown

Live run: server + Playwright receiver connected at `/receiver?token=...`, ~5 s of latency reports,
then `/api/status` (all values ms):

| Stage | Stable (ptime 20) | Low latency (ptime 10) | Ultra (ptime 5) |
|---|---|---|---|
| capture_ms | 14.93 | 16.03 | 16.20 |
| processing_ms | 1.57 | 0.20 | 0.25 |
| encoding_ms | 1.46 | 0.13 | 0.08 |
| network_ms | 0.0005 | 0.0005 | 0.0005 |
| jitter_buffer_ms | 0.028 | 0.028 | 0.028 |
| **receiver total** | **49** | **39** | **34** |
| webrtc_receive_ms | Not measured | Not measured | Not measured |
| audio_output_ms | Not measured | Not measured | Not measured |
| receiver_ms | Not measured | Not measured | Not measured |
| total_ms | Not measured | Not measured | Not measured |

`latency_ms` is the receiver's own end-to-end estimate (`diagnostics.md` §2); the server-side stages
are the measured breakdown. Packet loss was 0% in all runs; chunk size 480 frames (10 ms).

## 2. Where the latency actually is

- **Server-side total ≈ 17 ms** (stable): capture ~15 ms (WASAPI shared-mode render-buffer depth,
  the dominant server cost) + processing 1.6 ms + encoding 1.5 ms + network ~0 ms.
- **Receiver-side ≈ 30 ms unaccounted**: 49 (receiver estimate) − ~17 (server) leaves ~32 ms in
  the browser's WebRTC receive + audio output path. This is **Not measured** — it cannot be
  attributed from the server, and no number is fabricated for it.
- The measured stages are tiny relative to the receiver estimate; the user-facing latency is
  dominated by the receiver path (browser jitter buffer and audio rendering), which AudioBridge does
  not control.

## 3. The WASAPI floor

- The shared-mode engine period is fixed at **10 ms (480 frames)** on this machine — the device
  reports a supported range of exactly 480 frames. This is the hardware minimum for capture; no
  buffer request below it takes effect on the callback period (`audio-engine.md` §1).
- A 5 ms (`BufferSize::Fixed(240)`) buffer is requested to shrink the ring buffer, and is accepted
  by this device, but the callback period remains the 10 ms device period. The measured `capture_ms`
  (14.9-16.2 ms) reflects that floor plus scheduling.

## 4. Latency modes

The three modes alter ptime, bitrate, complexity, FEC, and DTX (`audio-engine.md` §4), and the
measured receiver estimate responds: 49 ms (stable) → 39 ms (low_latency) → 34 ms (ultra). Switching
modes mid-session reconfigures the encoder and drops any partial frame (Tested by unit tests).

## 5. Previous user complaint (~166 ms)

The original complaint of ~166 ms total is consistent with a receiver path that buffers more
aggressively (e.g. a phone over Wi-Fi with a larger WebRTC jitter buffer and higher audio-output
latency). It was never measurable from the server side; with the current breakdown the server
contributes ~17 ms at most, so the remaining ~150 ms would sit in the receiver path — still
**Not measured** from the server.
