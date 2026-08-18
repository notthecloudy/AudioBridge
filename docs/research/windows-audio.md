# Research: Windows Audio Capture (WASAPI Loopback)

Status: **Verified** (via Microsoft docs + library repos, Aug 2026)
Related: `../decisions/ADR-001-desktop-stack.md`, `../architecture/audio-pipeline.md`

## 1. WASAPI loopback mechanics (verified against Microsoft Learn)

- Capture system output by initializing an `IAudioClient` on the **default render endpoint**
  (`IMMDeviceEnumerator::GetDefaultAudioEndpoint(eRender, eMultimedia)`) with
  `AUDCLNT_STREAMFLAGS_LOOPBACK` (0x00020000), then getting an `IAudioCaptureClient`.
- **Shared mode is mandatory.** Loopback fails on exclusive-mode streams (`AUDCLNT_STREAMFLAGS_LOOPBACK`
  is incompatible with `IAudioClient3::InitializeSharedAudioStream`, error 0x88890021). This means:
  - Exclusive-mode devices (some pro audio setups) are **not capturable** — acceptable for a consumer app.
  - The realistic latency floor is the shared-mode engine period (~10 ms). Do not promise <10 ms capture.
- **Format:** use `GetMixFormat()` — typically IEEE float32, stereo, 48 kHz. Float32 matches what
  Opus/WebRTC wants; no PCM conversion needed. If a different format is required,
  `AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM` (+ `AUDCLNT_SRC_DEFAULT_QUALITY`) lets the engine convert.
- **Event-driven capture** is the right pattern: `AUDCLNT_STREAMFLAGS_EVENTCALLBACK` + `SetEventHandle`,
  loop on the event, drain via `GetNextPacketSize`/`GetBuffer`/`ReleaseBuffer`.
  (Windows 10 1703+ works directly; pre-1703 needed a render-stream workaround — irrelevant today.)
- **Buffer size:** request ~10 ms (`hnsBufferDuration = 100000`); the engine wakes you at its period.
- **What is captured:** the full mix of the **default render device** (all sessions, incl. system sounds).
  DRM/protected content is excluded by trusted drivers. To capture a specific device you must select it;
  per-process capture requires `ActivateAudioInterfaceAsync` + `VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK`
  (Win10 19041+, out of scope for v1).
- **Win11 24H2:** hardware loopback tap-point requirement (`KSPROPERTY_AUDIOLOOPBACK`, pre/post volume and
  mute), toggled via `AUDCLNT_STREAMOPTIONS_POST_VOLUME_LOOPBACK`. Defaults are fine for v1.

## 2. Library landscape (maintenance verified Aug 2026)

| Library | Status | Notes |
|---|---|---|
| **NAudio** (C#) | ACTIVE — 2.3.0 (2026-03-12); NAudio 3 prerelease (May 2026), net9.0+, `WasapiRecorder`, per-process loopback merged (#1348, 2026-06-25) | Most mature .NET path; legacy `WasapiLoopbackCapture` still shipped |
| CSCore (C#) | UNMAINTAINED (1.2.1.2, 2017-10-22) | Not viable |
| .NET built-in | NONE | `System.Media` only has `SoundPlayer`/`SystemSounds`; WASAPI is COM-only, no managed capture API |
| **cpal** (Rust) | ACTIVE — 0.17.0 (2025-12-20), MSRV 1.85 | Loopback: building an *input* stream on an *output* device sets `AUDCLNT_STREAMFLAGS_LOOPBACK`; auto-reroutes on default-device change with `ErrorKind::DeviceChanged`. No `IAudioClient3`/exclusive control |
| `windows`/`windows-rs` (Rust) | ACTIVE (MS-pinned) | Raw WASAPI, full control incl. per-process loopback and `IAudioClient3`; most effort (COM boilerplate); reference sample: Microsoft Windows-classic-samples `ApplicationLoopback` |
| `wasapi` crate (HEnquist/wasapi-rs) | ACTIVE | Loopback-focused bindings; `StreamMode::EventsShared`, `new_application_loopback_client`, 10–20 ms buffer examples |
| miniaudio (C) | ACTIVE | `ma_device_type_loopback` (WASAPI-only); .NET wrapper `MiniAudioExNET` last-release date **unverified** |

## 3. Device-change handling

- Windows-native: implement `IMMNotificationClient` (`OnDefaultDeviceChanged`).
- NAudio: `MMDeviceEnumerator` + `MMNotificationClient`; NAudio 3 `WasapiRecorder` fires
  `RecordingStopped` on device removal.
- cpal: automatic rerouting + `ErrorKind::DeviceChanged` in the stream error callback.
- Policy for AudioBridge: on default-device change, restart capture with the new mix format.

## 4. Recommendation per stack

- **C#/.NET:** NAudio 2.3.0 (stable) — `WasapiLoopbackCapture`; lowest risk, most examples.
- **Rust:** cpal 0.17.0 (`build_input_stream` on the default output device, F32) for the quick path;
  `wasapi`/`windows-rs` only if per-process or tap-point control is needed (not needed for v1).

## 5. C# vs Rust comparison (capture side)

| Criterion | C# + NAudio | Rust (cpal / windows-rs) |
|---|---|---|
| Maturity | Very mature | Mature; loopback "hidden" in cpal |
| Maintenance | ACTIVE | ACTIVE |
| Effort | Low | Low (cpal) / Med–High (raw) |
| Latency control | ~10 ms floor (same WASAPI constraint) | Same |
| Device-change handling | Built-in | Built-in (cpal) |
| Risk | Low | Low–Med |

**The WASAPI constraint (shared mode, ~10 ms period) is identical for every stack — it does not
differentiate the technology choice.** The WebRTC-side licensing does; see
`../architecture/technology-selection.md`.

## Sources (verified claims)

- MS Learn *Loopback Recording* (updated 2025-04-16) — loopback flag, shared-only, event behavior, full-mix capture, DRM, tap-point caveats: https://learn.microsoft.com/en-us/windows/win32/coreaudio/loopback-recording
- MS Learn *AUDCLNT_STREAMFLAGS_XXX* — LOOPBACK=0x00020000, EVENTCALLBACK=0x00040000: https://learn.microsoft.com/en-us/windows/win32/coreaudio/audclnt-streamflags-xxx-constants
- MS Learn *IAudioClient::Initialize* — hnsBufferDuration/periodicity: https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclient-initialize
- MS Q&A — loopback + `IAudioClient3` unsupported (0x88890021): https://learn.microsoft.com/en-us/answers/questions/280278
- MS drivers *KSPROPERTY_AUDIOLOOPBACK* — Win11 24H2 tap-point: https://learn.microsoft.com/en-us/windows-hardware/drivers/audio/ksproperty-audioloopback
- NAudio releases/docs — 2.3.0 date, NAudio 3 prerelease, per-process loopback #1348: https://github.com/naudio/NAudio
- cpal CHANGELOG/README — 0.17.0 date, MSRV, WASAPI loopback behavior: https://github.com/RustAudio/cpal
- windows-rs issue #2995 + Microsoft Windows-classic-samples `ApplicationLoopback`
- HEnquist/wasapi-rs — EventsShared, application loopback: https://github.com/HEnquist/wasapi-rs
- CSCore — last release 1.2.1.2 (2017): https://github.com/filoe/cscore

## Unverified / assumptions

- `MiniAudioExNET` last release date; `soundstream` crate existence/status.
- cpal loopback buffer-size behavior on specific device drivers.
- iOS Safari specifics are in `safari-web-audio.md`; latency budget in `opus.md`.
