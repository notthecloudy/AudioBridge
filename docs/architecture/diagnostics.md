# Diagnostics

Status: **Tested** (all stages below were measured in live runs, 2026-08-19; unmeasured stages are
explicitly null in the API and labeled **Not measured** here).
Related: `audio-engine.md` (capture timing), `network-protocol.md` (breakdown shape and message
flow), `latency.md` (measured values), `fidelity-verification.md` (frequency-response checks).

## 1. What is measured and how

| Metric | Method | Granularity |
|---|---|---|
| `capture_ms` | cpal per-callback stream timestamps, absolute difference + 1000 ms sanity bound, rolling 0.8/0.2 average | per callback (only when audio flows) |
| `processing_ms` | encode-task loop: wall-clock from chunk arrival to Opus frame encode + hand-off | per chunk |
| `encoding_ms` | wall-clock inside `encoder.encode()` | per frame |
| `network_ms` | receiver-reported RTT/2 from the ICE candidate pair (`currentRoundTripTime`), polled every 1 s | per second |
| `jitter_buffer_ms` | receiver-reported `jitterBufferDelay / jitterBufferEmittedCount` | per second |
| `packet_loss_percent` | receiver-reported `packetsLost` / `packetsReceived` | per second |
| audio dropouts | server-side capture stream error counter (`Xrun`, device invalidated, …) | cumulative |
| capture queue drops | chunks dropped when the encode channel (capacity 200) is full | cumulative |

## 2. Receiver latency formula

The receiver's end-to-end estimate (`web/lib/webrtc.ts`), computed once per second from `getStats()`:

```
latency_ms = (rtt ?? 0) / 2 + (jitter ?? 0) + ptime / 1000
```

- `rtt` — current round-trip time of the nominated candidate pair (ms).
- `jitter` — WebRTC inbound-rtp jitter buffer delay per emitted sample (ms).
- `ptime` — the known frame duration (20 / 10 / 5 ms for stable / low_latency / ultra). This is the
  only constant, and it is a real, known frame duration — not a fabricated value.
- The result is a rolling estimate shown in the receiver UI and sent back as the legacy `latency`
  message (`network-protocol.md` §4).

## 3. dBFS display

- Levels are displayed in dBFS: `20 * log10(linear)`; silence maps to **-∞ dBFS** and is rendered as
  such (not clamped to a fake floor).
- `--analyze-wav` reports RMS and peak dBFS per channel, DC offset, clipped-sample count (samples at
  or above 0.999), and stereo correlation (Tested).

## 4. Unmeasured stages — "Not measured" policy

`webrtc_receive_ms`, `audio_output_ms`, `receiver_ms`, and `total_ms` are always `null` in
`latency_breakdown`. AudioBridge cannot yet attribute the receiver-side path (browser WebRTC
receive, audio rendering, device output) to a trustworthy measurement, so those stages stay null
rather than showing an invented number. The sum of the *measured* stages is never presented as the
true end-to-end latency; the receiver's own `latency_ms` estimate is the only end-to-end number
shown.

## 5. Where the numbers are exposed

- `/api/status` — full breakdown + `latency_ms` / `jitter_buffer_ms` / `packet_loss_percent` on the
  `connected` object (loopback only).
- Receiver UI — live latency estimate from the formula in §2.
- Server log — per-second stats line: frames, last-callback size, RMS, peak, dropouts, queue drops.
