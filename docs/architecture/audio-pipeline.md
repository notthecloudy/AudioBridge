# Audio Pipeline

Status: **Not yet tested** end to end; capture mechanics **Verified** via Microsoft docs
(`../research/windows-audio.md`); encoder configuration and latency budget **Verified** via
RFC/Xiph/WebRTC sources (`../research/opus.md`).
Related: `../research/windows-audio.md`, `../research/opus.md`, `overview.md`,
`../decisions/ADR-001-desktop-stack.md`, `../decisions/ADR-002-webrtc-transport.md`.

## 1. Pipeline overview

```
WASAPI loopback (cpal, F32 mix format, ~10 ms event-driven)
  -> resample to 48 kHz (rubato FftFixedIn) only when the mix format differs
  -> ring buffer
  -> Opus encode (48 kHz stereo, 96-128 kbps CBR, 20 ms frames, complexity 9,
     kAudio application mode, in-band FEC on, DTX off)
  -> RTP / WebRTC sendonly
```

This is a pull-through pipeline: the WebRTC sender requests Opus frames, the encoder consumes from the
ring buffer, and the capture thread fills the ring buffer from WASAPI. No application-level buffering
is added anywhere (ADR-002); the receiver plays the remote track straight into the `<audio>` element.

## 2. Capture - WASAPI loopback via cpal

- cpal 0.17 builds an *input* stream on the *default output device*, which sets the WASAPI loopback
  flag (`AUDCLNT_STREAMFLAGS_LOOPBACK`) (**Verified**, `windows-audio.md`).
- The engine mix format (`GetMixFormat`) is requested - typically **IEEE float32, stereo, 48 kHz**
  (**Verified**). Float32 matches what Opus/WebRTC wants; no PCM conversion is needed.
- **Shared mode only.** Loopback is incompatible with exclusive-mode streams, so the realistic capture
  latency floor is the shared-mode engine period (~10 ms). This is documented and expected; the
  pipeline never promises <10 ms capture.
- **Event-driven.** `AUDCLNT_STREAMFLAGS_EVENTCALLBACK` + `SetEventHandle`; the capture loop waits on
  the event and drains via `GetNextPacketSize`/`GetBuffer`/`ReleaseBuffer`. A ~10 ms buffer is
  requested (`hnsBufferDuration = 100000`); the engine wakes the stream at its period.
- **What is captured:** the full mix of the default render device, including system sounds. DRM /
  protected content is excluded by trusted drivers (**Verified**). Per-device and per-process capture
  are explicitly out of scope for v1.
- Win11 24H2 hardware loopback tap-point: the default (`POST_VOLUME_LOOPBACK`) behavior is fine for v1
  (**Verified**).

## 3. Resampling - rubato, only when needed

If the device mix format differs from 48 kHz (typically 44.1 or 96 kHz), the capture buffers are
resampled before the ring buffer:

- **rubato `FftFixedIn`** - the synchronous FFT resampler for fixed ratios. Inline and
  extra-buffering-free (~+0 ms), which fits the event-driven capture pattern (`opus.md`).
- The asynchronous sinc resampler is not needed: the input ratio is known and constant per device.
- At a 48 kHz mix format the resampler is bypassed entirely - the common case.

## 4. Ring buffer

A bounded ring buffer decouples the capture thread from the encoder. Rationale: WASAPI delivers at the
engine period while Opus consumes in 20 ms frames; without a buffer the two schedules could stall each
other. Design choices:

- Sized for a small number of 20 ms frames (order of ~100-200 ms) so timing jitter is absorbed without
  adding meaningful latency.
- Single writer / single reader on the hot path; no locks in the per-buffer loop.
- Its latency contribution is **Assumed** negligible because neither side waits longer than its own
  period.

## 5. Opus encoding

| Setting | Value | Rationale (sources: `opus.md`) |
|---|---|---|
| Sample rate | 48000 Hz | Opus in WebRTC is 16k/48k only |
| Channels | 2 (stereo), `stereo:1` in SDP | System audio is stereo |
| Bitrate | 96-128 kbps CBR | 96 ~ near-transparent music, 128 = transparent (Xiph); no latency effect |
| Complexity | 9 | Desktop default; CPU/quality trade only, zero latency effect |
| Frame size | 20 ms (`ptime:20`) | Best latency/overhead balance; 10 ms only if the measured budget demands it |
| VBR/CBR | CBR | Predictable bandwidth; on LAN either is fine |
| DTX | Off | Continuous music; no silence |
| FEC | In-band FEC on (`fec_enabled:1`) | Free on a loss-free LAN; helps when loss > 0; no added latency |
| Application mode | `kAudio` (CELT-biased), not `kVoip` | WebRTC's `voip` default biases toward speech; `audio` favors music |

The only latency knobs are frame size and the receiver's jitter buffer - everything else is
quality/bandwidth.

## 6. RTP / WebRTC sendonly

- One `sendonly` audio transceiver; RTX + NACK interceptors are enabled (complete in webrtc-rs v0.20,
  **Verified** as shipped, `../research/webrtc.md`). No TURN; host candidates only (`networking.md`).
- The media engine encodes from the ring buffer with the settings above and emits RTP at the
  negotiated payload format (`stereo:1`, `ptime:20`, `fec_enabled:1`).

## 7. End-to-end latency budget

Verified budget table from `../research/opus.md` (LAN, one-way, stereo music):

| Stage | Typical ms | Lever |
|---|---|---|
| Capture buffer (WASAPI shared) | 10-20 | event-driven, ~10 ms request |
| APM (AEC/NS/AGC) | 0 | disabled for hi-fi capture (receive-only anyway) |
| Opus frame + lookahead | ~26 | ptime 20 + ~6 ms lookahead |
| Packetize/encrypt | ~1 | - |
| Network one-way | RTT/2 ~ 1-5 | host candidates only, no TURN |
| Receiver jitter buffer (NetEq) | 20-60 | WebKit implements `jitterBufferTarget` - can floor low on loss-free LAN |
| Decode | 2-5 | - |
| Render/playout (iOS) | ~10-40 | 128-frame render quantum (2.67 ms @48k) + CoreMedia buffering; WebKit pulls more often (PollSamplesCount=1) |
| **Realistic total** | **~70-150 ms** | Good Wi-Fi; wired is lower |

Target is the table's realistic total, not a sub-50 ms promise (WASAPI shared-mode floor is ~10 ms).
Latency is reported to the user as an *estimate* (`signaling.md`, `/diagnostics`), per ADR-002.

## 8. Clock drift

- RTP timestamps come from the capture clock; **RTCP Sender Reports** map RTP to NTP. The receiver's
  jitter buffer (NetEq/WebKit) absorbs drift by time-stretching (**Verified**, `opus.md`).
- Nominal-rate drift is negligible for **<2 h sessions** (~0.2 s/h worst case, absorbed by NetEq).
  **No sender-side compensation is implemented**, and none is needed in that range.
- The sender therefore need not capture at exactly 48 kHz; resampling is only a format concern, not a
  clock-discipline one. If multi-hour sessions become a requirement, revisit after Phase 6
  measurements.

## 9. Device changes

- cpal signals default-device changes through the stream error callback with
  `ErrorKind::DeviceChanged` (**Verified**, `windows-audio.md`).
- **Policy:** on `DeviceChanged`, tear down and restart capture with the new device's mix format
  (re-read `GetMixFormat` and, if needed, re-instantiate the rubato resampler). The receiver observes a
  brief stall; renegotiation/recovery is handled by the signaling layer (`signaling.md`).
- Alternatives considered: Windows-native `IMMNotificationClient` notifies earlier than cpal's error
  callback, but cpal's path is already exercised by the library and keeps the code off raw COM. The
  head-start is not worth the extra surface for v1 (**Assumed**).

## 10. Explicitly absent processing

- **No AEC/NS/AGC** anywhere. The path is receive-only and the capture is a clean loopback; audio
  processing modules would only add latency and color the sound (the 0 ms APM row in the budget).
- **No volume normalization / loudness management.** What the system mixes is exactly what the phone
  hears.
- If users later report clipping or quiet streams, normalization would be a *new* product decision with
  its own trade-offs, not a pipeline fix.
