# Final Report

Status: **Tested** (all measurements from live runs on this machine, 2026-08-19).
Related: `audio-engine.md`, `network-protocol.md`, `diagnostics.md`, `fidelity-verification.md`,
`latency.md`, `testing-matrix.md`.

## 1. Problem statement

AudioBridge streams the PC's system audio to a phone over the LAN. The user reported two issues:
a perceived **bass deficiency** and an end-to-end latency of **~166 ms**. This report documents what
was measured, where the latency and fidelity actually live, and what remains unmeasured.

## 2. Measurement methodology

- **Instrumentation**: a 9-stage `latency_breakdown` in `/api/status` (`network-protocol.md` §5),
  populated only from real measurements; unmeasured stages stay `null` (`diagnostics.md` §4).
- **Fidelity**: the production Opus encoder round-tripped through a stock decoder, measured per
  frequency with `tone_amplitude`; the capture path verified with a real loopback sweep
  (`fidelity-verification.md`).
- **Latency**: live runs with a Playwright Chromium receiver; server-side stages timed in-process,
  receiver stages reported by the browser (`latency.md`).

## 3. Findings per stage

| Stage | Finding | Evidence |
|---|---|---|
| Capture | 14.9-16.2 ms; WASAPI shared-mode render-buffer depth; device period fixed at 10 ms (480 frames) | `latency.md` §1, §3 |
| Encode | 0.08-1.5 ms; flat bass response in all modes; ultra rolls off above 10 kHz | `latency.md` §1, `fidelity-verification.md` §2 |
| Network | ~0.0005 ms (loopback RTT/2); 0% packet loss | `latency.md` §1 |
| Receive (browser) | **Not measured** from the server; receiver estimate 34-49 ms total | `latency.md` §1 |
| Output (browser/device) | **Not measured**; the remaining ~30 ms unaccounted | `latency.md` §2 |

## 4. Fidelity results

- **Bass (20-250 Hz): no attenuation in capture or Opus.** Worst bass delta +0.55 dB (ultra, 30 Hz);
  stable and low_latency within ±0.32 dB. The capture path measured 0.00 dB at all 13 sweep
  frequencies (`fidelity-verification.md` §2, §5).
- Stereo separation −46.8 dB crosstalk; correlation 1.0000; gain round-trip −0.01 dB.
- **Conclusion: the bass complaint is not in the capture or encode path.** If it exists in the
  listener's experience, it is in the browser/device output path — **Not measured**.

## 5. Latency results

- Server-side total ≈ **17 ms** (stable): capture ~15 ms + processing 1.6 ms + encoding 1.5 ms +
  network ~0 ms.
- Receiver estimate: **49 ms** (stable) / **39 ms** (low_latency) / **34 ms** (ultra).
- **~30 ms unaccounted in the receiver** (browser WebRTC receive + audio output) — **Not measured**,
  never fabricated.
- The original ~166 ms complaint is consistent with a receiver path that buffers more aggressively
  (e.g. a phone over Wi-Fi); the server contributes at most ~17 ms.

## 6. Conclusions

1. The server-side audio path is flat and fast: capture is bounded by the WASAPI shared-mode floor
   (~10 ms period), and encode/processing/network add only ~3 ms.
2. The user-facing latency is dominated by the receiver path, which AudioBridge does not control and
   cannot measure from the server.
3. The bass complaint cannot be reproduced in capture or encode; the remaining suspect is the
   browser/device output path.

## 7. Remaining work

- **macOS / Linux backends**: cpal abstracts Core Audio / ALSA / PulseAudio / PipeWire, but only the
  WASAPI path has been exercised (`audio-engine.md` §6).
- **Receiver-side measurement**: a trustworthy browser-side measurement of WebRTC receive and audio
  output latency would close the ~30 ms gap and the ~166 ms question (`diagnostics.md` §4).
- **Cross-platform gating**: audio-dependent tests are Windows-only; CI runs the non-audio suite on
  `windows-latest` (`testing-matrix.md` §2-3).