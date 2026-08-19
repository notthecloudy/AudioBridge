# Audio Engine

Status: **Tested** (Windows 10/11, WASAPI loopback, real capture runs including the
`--sweep-test` loopback measurement; capture latency measured at 14.9-16.2 ms on this machine,
2026-08-19). macOS/Linux backends are **Not yet tested** — cpal abstracts them, but only the WASAPI
path has been exercised.
Related: `../architecture/audio-pipeline.md` (design), `../research/windows-audio.md`,
`../research/opus.md`, `overview.md`, `latency.md`, `fidelity-verification.md`,
`../roadmap/roadmap.md`.

## 1. Capture pipeline

```
WASAPI loopback (cpal input stream on the default output device, F32, shared mode)
  -> data callback, ~480-frame chunks (10 ms)
  -> capture_latency_ms from cpal stream timestamps (absolute difference, see §3)
  -> non-blocking mpsc channel (capacity 200) -> encode task
  -> Opus -> WebRTC RTP (payload type 111)
```

- **WASAPI loopback via cpal**: an *input* stream is opened on the *default output device*, which
  sets `AUDCLNT_STREAMFLAGS_LOOPBACK` (Tested). The engine mix format is used as-is: 48 kHz, stereo,
  IEEE float32 on this machine (Tested). Shared mode only — the capture latency floor is the
  shared-mode engine period.
- **Device period**: 10 ms (480 frames at 48 kHz) on this machine (Tested). This is the hardware
  minimum; the WASAPI callback period is the device period regardless of the requested buffer size.
- **Buffer request**: the stream first requests `BufferSize::Fixed(240)` (5 ms) to reduce the
  ring-buffer latency; if the device rejects the request the stream is rebuilt with the device
  default config. On this machine the 240-frame request is accepted but the callback still delivers
  480-frame chunks (the period is unchanged); `chunk_frames` in the status JSON self-corrects to the
  actual callback size on every callback (Tested).
- **Chunk flow**: each callback computes frames, RMS and peak, stamps the capture latency, and hands
  a `CapturedAudioChunk` to the encode task via a non-blocking `try_send`. On a full channel the
  chunk is dropped and counted in `queue drops` (Tested).
- **Silence**: WASAPI loopback delivers no callbacks while nothing is being rendered (Tested). The
  encode task resets its partial-frame buffer after ~1 s of silence; capture statistics are only
  updated when audio flows.

## 2. `AudioCapture` trait — the platform boundary

The public trait in `crates/audio` (`crates/audio/src/capture.rs`) is the platform boundary:

| Method | Purpose |
|---|---|
| `start()` / `stop()` | (Re)start / pause the stream |
| `pause()` / `resume()` | Suspend / resume without rebuilding |
| `get_format()` | Sample rate, channels, sample format, buffer size, device name |
| `get_timestamp()` | Last `capture_to_callback` duration, if the backend reports it |

There is no `read_frames` pull method: `CaptureStream` is callback-driven, and the server path
(`crates/server`) builds its stream directly via `build_input_stream` with a data callback that
pushes into the chunk channel. The trait is implemented by `CaptureStream` and is the intended seam
for the WASAPI path versus future Core Audio / ALSA / PipeWire backends.

## 3. Capture latency measurement

`capture_ms` is derived from cpal's per-callback `InputStreamTimestamp`:

- **WASAPI timestamp inversion (Tested)**: loopback reports the captured buffer's *render position*,
  which sits **ahead** of the callback instant (the audio is queued in the device's render buffer).
  `callback - capture` is therefore negative and `checked_duration_since` yields `None`. The server
  takes the **absolute difference** instead.
- **Sanity bound**: the first callback can report a zero clock position (~9125 s apparent delta);
  any delta over 1000 ms is discarded. The rolling value is an exponential average
  (0.8 previous + 0.2 new) via `update_rolling_ms`.
- **Measured**: 14.9-16.2 ms on this machine across all three modes (Tested, 2026-08-19). This is
  the render-buffer depth + scheduling, i.e. the honest capture-stage latency of the WASAPI
  shared-mode path.

## 4. Opus encoding

Encoder configuration (all modes): 48 kHz, `Application::Audio`, `Signal::Music`,
`Bandwidth::Fullband`, `force_channels(Stereo)`.

| Mode | ptime | Bitrate | Complexity | In-band FEC | DTX | Frames per 10 ms chunk |
|---|---|---|---|---|---|---|
| `stable` | 20 ms | 128 kbps | 10 | on | off | two chunks buffered → one 20 ms frame |
| `low_latency` | 10 ms | 96 kbps | 5 | off | off | one frame per chunk |
| `ultra` | 5 ms | 64 kbps | 1 | off | off | two 240-sample frames per chunk |

- Frames are drained from the pending buffer with `drain_frames`; a mode change reconfigures the
  encoder and drops any partial frame (Tested by unit tests).
- The Opus lookahead is ~6.5 ms (312 samples per channel at 48 kHz); the fidelity suite trims it
  before measuring (`fidelity-verification.md`).

## 5. WAV test modes (`crates/server` binary)

| Flag | Behavior |
|---|---|
| `--capture-wav <path> [--capture-seconds N]` | Capture loopback to a 32-bit float WAV for N seconds (default indefinite until error), write header + `patch_wav_sizes` |
| `--analyze-wav <path>` | Print RMS/peak dBFS, DC offset, clipped samples, per-channel levels, stereo correlation, then exit |
| `--sweep-test <path> [--sweep-seconds N]` | Generate a 13-frequency sweep (20 Hz-20 kHz, 0.4 s tone + 0.15 s silence per segment, amplitude 0.5, 16-bit PCM), play it through the default output while capturing loopback, then measure each tone's amplitude and print a PASS/FAIL table (bass ±1 dB, mid ±2 dB, >10 kHz informational) |

All three are implemented directly with cpal (default device config / 48 kHz stereo f32 playback)
and are used by the manual verification procedures in `testing-matrix.md`.

## 6. Platform backends

- **Windows**: WASAPI (loopback flag on an input stream over an output device). **Tested**.
- **macOS**: Core Audio loopback — cpal exposes it, not exercised on this project (**Not yet tested**).
- **Linux**: ALSA / PulseAudio / PipeWire — cpal abstracts them; not exercised (**Not yet tested**).
- The `AudioCapture` trait (§2) is the platform boundary; everything above it is backend-agnostic.
