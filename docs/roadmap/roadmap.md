# Roadmap

Status: tracking document; phase statuses reflect 2026-08-19.
Related: `../architecture/overview.md`, `../architecture/audio-pipeline.md`,
`../architecture/audio-engine.md`, `../architecture/networking.md`, `../architecture/signaling.md`,
`../architecture/security.md`, `../architecture/diagnostics.md`,
`../architecture/fidelity-verification.md`, `../architecture/latency.md`,
`../architecture/testing-matrix.md`, `../architecture/final-report.md`,
`../decisions/ADR-001-desktop-stack.md`, `../decisions/ADR-002-webrtc-transport.md`,
`../decisions/ADR-003-device-discovery.md`.

Phases 1-7 are sequential and each is gated on the previous phase's exit criteria, with one
exception: UI polish (Phase 5) may start in parallel with Phase 4 once `/receiver` exists in minimal
form.

## Engineering brief verification phases (post-Phase 7)

Status: **Complete** (2026-08-19). Additional verification work requested after the roadmap phases
landed. Results are documented in the architecture docs linked above.

| Step | Status | Evidence |
|---|---|---|
| Instrumentation | **Complete** | 9-stage `latency_breakdown` in `/api/status`; only measured stages populated, rest null (`../architecture/network-protocol.md` §5, `../architecture/diagnostics.md`) |
| Diagnostics | **Complete** | `--analyze-wav`, per-second stats, dBFS display, "Not measured" policy (`../architecture/diagnostics.md`) |
| Fidelity verification | **Complete** | Opus round-trip frequency response per mode, stereo separation, gain; no bass attenuation in any mode (`../architecture/fidelity-verification.md`) |
| Capture-path verification | **Complete** | `--sweep-test` loopback measurement: flat 20 Hz-20 kHz, 0.00 dB at all 13 frequencies (`../architecture/fidelity-verification.md` §5) |
| Latency optimization | **Complete** | `capture_ms` wiring fixed (WASAPI timestamp inversion), 5 ms buffer requested with fallback, measured 14.9-16.2 ms capture; receiver estimate 49/39/34 ms across modes (`../architecture/latency.md`) |

**Cross-platform gating status**: all verification above is Windows-only (WASAPI). macOS/Linux
backends build but are **Not yet tested** for audio; audio-dependent tests are excluded from CI
(`../architecture/testing-matrix.md` §2-3).

## Phase 0 - Research and documentation

Status: **Complete** (2026-08-18).

**Scope**
- Research: WASAPI loopback capture, Safari WebRTC/Web Audio behavior, desktop WebRTC libraries, Opus
  configuration, local-network discovery (`../research/`).
- Decisions: ADR-001 (desktop stack), ADR-002 (WebRTC transport), ADR-003 (device discovery).
- Architecture documents: overview, audio pipeline, networking, signaling, security.

**Exit criteria**
- All three ADRs accepted.
- Every research file carries sources and status labels.
- Technology selection recorded with a risk register.

**Status:** complete. The "unverified" items called out in each research file become explicit tasks in
later phases.

## Phase 1 - WASAPI capture prototype + diagnostics test mode

Status: **Next.** Not started.

**Scope**
- `crates/audio` spike: cpal loopback on the default output device, F32 mix format, ~10 ms
  event-driven capture (`../architecture/audio-pipeline.md`).
- `apps/receiver` `/diagnostics` test mode: capture level meters, reported mix format and sample rate,
  per-device behavior.
- Device-change exercise: swap the default device and unplug/replug; log
  `ErrorKind::DeviceChanged` behavior.

**Exit criteria**
- Capture runs continuously for >1 h with no overflow under normal desktop load.
- `GetMixFormat` values are reported correctly (expect float32/stereo/48 kHz on typical hardware).
- The device-change restart path works: capture resumes on the new default device.
- A 44.1 or 96 kHz device is exercised so the rubato `FftFixedIn` path runs on real hardware;
  otherwise that path is covered by unit tests with synthetic buffers.

## Phase 2 - Minimal streaming to a browser + measurement

Status: Not started.

**Scope**
- Minimal pipeline without WebRTC: captured audio -> Opus -> a temporary debug transport to a desktop
  browser tab, so latency and dropout measurement can start before the full stack lands.
- `crates/server` serves the static export; `/diagnostics` reports encode rate and frame counts,
  dropouts and gaps, and a rolling latency estimate per `../research/opus.md` section 4 (RTT/2 + ptime
  + constants, rolling p95).
- Baseline latency measurement on the PC's own Wi-Fi (wired PC -> same-subnet desktop/laptop browser).

**Exit criteria**
- Continuous audio plays in a desktop browser with measured end-to-end latency inside the 70-150 ms
  target band on good Wi-Fi (p95, not mean; results labeled honestly).
- Dropout counts are recorded under idle and loaded network conditions.
- The latency estimator is validated against a known offset.

## Phase 3 - WebRTC end-to-end (signaling + Opus + receiver)

Status: Not started.

**Scope**
- `crates/media`: webrtc-rs v0.20.x sendonly sender behind the `Sender` trait (ADR-001); Opus
  configured per `../architecture/audio-pipeline.md` (48k/stereo/96-128 kbps CBR/20 ms/complexity 9/
  kAudio/FEC on/DTX off).
- `crates/server`: `/ws` signaling per `../architecture/signaling.md` (hello/welcome/offer/answer/ice/
  state/bye; timeouts; reconnection).
- `apps/receiver` `/receiver`: single `<audio>` element, user-gesture Connect button, latency display.
- **iPhone Safari verification** on a real device over the same Wi-Fi: audio plays, backgrounding and
  lock-screen behavior confirmed, latency measured.
- **Both offer directions tested** (Safari-as-offerer preferred per research; the default is decided
  from results - `../research/safari-web-audio.md`).
- Interceptor spike: NACK behavior for a sendonly Opus transceiver (unverified item from
  `../research/webrtc.md`).

**Exit criteria**
- Streaming works iPhone to PC on the same LAN with latency in the target band.
- `state` (`playing` / `stopped` / `error`) and heartbeats behave per the signaling spec.
- Both offer directions pass; the preferred default is recorded.
- Reconnection with the same token resumes or renegotiates per spec.

## Phase 4 - Pairing and discovery

Status: Not started.

**Scope**
- Pairing: session token generated at display time, embedded in the URL and QR code; validated on
  WebSocket connect (`../architecture/security.md`, `../architecture/signaling.md`).
- QR code rendering on the desktop connection page (`/`) with a copyable plain URL.
- Manual fallback always visible; stale-URL guidance on the receiver page (PC name plus current
  address).
- Default-address selection heuristics validated against real setups (multi-adapter, VPN, virtual
  adapters).
- Optional: `audiobridge.local` mDNS advertisement when a responder is available; shown in the UI only
  after verification on real Windows setups (ADR-003).

**Exit criteria**
- Scan QR -> Safari -> Connect works with zero typing.
- Manual URL entry works on a network without camera access.
- A wrong or stale token yields the documented human-readable error and guidance.
- mDNS (if attempted) degrades silently when unavailable.

## Phase 5 - Polished UI

Status: Not started (may start in parallel with Phase 4 once `/receiver` exists in minimal form).

**Scope**
- Next.js + Tailwind + shadcn/ui applied across all routes (`/`, `/receiver`, `/settings`,
  `/diagnostics`).
- Desktop connection page: QR, address list, copy, settings entry, status.
- Phone receiver page: Connect flow, latency readout, error states, background-friendly layout.
- Settings: default device and port overrides; diagnostics: capture, network, and latency views.

**Exit criteria**
- All routes are usable at phone-sized and desktop-sized viewports.
- No route depends on a server runtime; the pure static export still works.
- Errors from `../architecture/signaling.md` render as readable UI states.

## Phase 6 - Reliability testing

Status: **Tested** (Phase 6). Results and decisions in `../testing/reliability-matrix.md`.

**Scope**
- Reconnect: WebSocket drop mid-session, phone background/foreground, PC app restart.
- Sleep/wake on both PC and phone; resume behavior.
- Backgrounding and lock screen on iPhone (behavior expectation verified in
  `../research/safari-web-audio.md`).
- Packet-loss simulation (constrained Wi-Fi or router-side shaping where available): NACK/FEC behavior,
  audible artifacts, dropouts.
- Device changes: default-output swap during an active session.
- Long sessions (>1 h) to validate the no-sender-compensation drift decision
  (`../architecture/audio-pipeline.md`).

**Exit criteria**
- A pass/fail result for each scenario, recorded as a matrix in `../testing/`.
- Every failure gets an explicit decision: fix, document, or remove the capability.

## Phase 7 - Packaging

Status: Complete (embedded UI, firewall rule, installer script, README, WebView2 shell; installer
install/uninstall cycle verified end-to-end on this machine).

**Scope**
- Single-exe distribution with embedded static assets: `web/out` is embedded into the binary via
  rust-embed (debug-embed + mime-guess); `crates/server/build.rs` builds the UI on demand
  (`npm ci && npm run build`) from a fresh clone; `AUDIOBRIDGE_DEV=1` serves from disk for UI
  development.
- Installer: `scripts/install.ps1` (per-user PowerShell installer, no admin except the firewall UAC
  prompt): copies the exe to `%LOCALAPPDATA%\AudioBridge`, adds the firewall rule, creates a Start
  Menu shortcut, writes a self-contained `uninstall.ps1` and a per-user registry uninstall entry.
- Firewall rule via `netsh advfirewall` scoped to the program path + private profile: added
  automatically at first run (self-elevated UAC prompt) and via `--install-firewall` /
  `--remove-firewall` flags (`../architecture/networking.md`, `../architecture/security.md`).
- README/user guide: privacy statement ("audio never leaves your network"), firewall note, and
  troubleshooting (phone on the wrong network, firewall-block detection).
- WebView2 shell: `--ui` flag opens the desktop UI in a native window (wry) instead of a browser tab.

**Exit criteria**
- Clean-machine install -> launch -> scan -> stream works without manual firewall steps.
- Uninstall removes the firewall rule and files.
- README reviewed for the privacy statement and the LAN-only contract.
