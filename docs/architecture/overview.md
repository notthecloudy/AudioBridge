# Architecture Overview

Status: **Not yet tested** (overall system; the intended behavior described here is Phase 2–7 work).
Related: `technology-selection.md`, `audio-pipeline.md`, `networking.md`, `signaling.md`,
`security.md`, `../decisions/ADR-001-desktop-stack.md`, `../decisions/ADR-002-webrtc-transport.md`,
`../decisions/ADR-003-device-discovery.md`.

## 1. What AudioBridge is

AudioBridge is a Windows 10/11 LAN application that streams the PC's system audio to an iPhone running
Safari. The host captures the full system output with WASAPI loopback, encodes it as Opus, sends it
over WebRTC, and serves the phone UI itself. The finished product is a single executable: launch it on
the PC, scan a QR code with the iPhone camera, tap Connect, and the PC's audio plays on the phone.

Three properties define the design:

- **Single process.** Capture, encoding, WebRTC, HTTP serving, and WebSocket signaling run inside one
  Rust binary.
- **LAN-only.** The phone and PC must be on the same local network. No internet access is required at
  any point, and no cloud service participates in a session.
- **Web-native receiver.** The phone runs no app; everything happens in Safari loading a static web
  page served by the PC.

## 2. Components

### 2.1 Rust host binary

The host is a workspace of four crates (ADR-001):

| Crate | Responsibility |
|---|---|
| `crates/audio` | WASAPI loopback capture via cpal 0.17 (F32 mix format, ~10 ms event-driven), plus resampling to 48 kHz via rubato when the device mix format differs (`audio-pipeline.md`) |
| `crates/media` | Opus encoding and the webrtc-rs v0.20.x sendonly sender, hidden behind a thin `Sender` trait so the WebRTC library can be swapped without touching the rest of the system (ADR-001) |
| `crates/server` | axum HTTP static serving of the Next.js export (SPA fallback), the WebSocket signaling endpoint, and pairing/session management |
| `crates/app` | Binary wiring: startup order, configuration, connecting capture to media to server, lifecycle and shutdown |

The crate boundaries are deliberate: `crates/audio` produces 48 kHz stereo F32 buffers and knows
nothing about the network; `crates/media` consumes buffers and produces RTP; `crates/server` knows
nothing about audio; `crates/app` glues the three together. This keeps the risky subsystems (WASAPI,
webrtc-rs, signaling) independently testable and swappable.

### 2.2 apps/receiver (Next.js static export)

One TypeScript codebase (Next.js static export + Tailwind + shadcn/ui, per `technology-selection.md`)
is the only UI. It is built once with `next build`; the output is embedded into the Rust binary at
build time, and there is no Node.js runtime on the user's machine. The same app renders both surfaces,
selected by route:

- `/` — **connection page** (desktop): shows the LAN URL(s) and the QR code, a copy button, and links
  to settings and diagnostics. Opened in the PC's own browser at `localhost`.
- `/receiver` — **phone page**: the Connect button, the single `<audio>` element that plays the stream,
  and live status/latency estimates. Loaded by Safari from the PC's LAN address.
- `/settings` — capture and network preferences (default output device, port, and similar).
- `/diagnostics` — the test mode: capture level meters, format/sample-rate reporting, and (from Phase 2
  on) latency and dropout measurement.

The receiver page is fully client-side after load: no page reloads and no server round-trips during a
session, so a drop of the signaling WebSocket does not interrupt already-flowing audio (`signaling.md`).

## 3. Process flow

1. **Launch.** The user starts the AudioBridge executable (installed or first-run; Phase 7).
2. **Enumerate local IPs.** `crates/app` collects non-loopback interfaces and selects a sensible
   default address (primary Wi-Fi/Ethernet; `networking.md`).
3. **Start capture.** `crates/audio` opens the WASAPI loopback stream on the default render device
   (F32, ~10 ms event-driven; `audio-pipeline.md`).
4. **Serve the UI.** `crates/server` binds the TCP port and serves the embedded static files plus the
   `/ws` endpoint.
5. **Phone joins.** The desktop UI displays the receiver URL and a QR code that encodes the URL with
   the pairing token. The user scans the QR with the iPhone camera (or types the URL manually), which
   opens Safari on the receiver page.
6. **Signaling.** On Connect, the phone opens the WebSocket, the token is validated, and the SDP/ICE
   exchange completes (`signaling.md`).
7. **Streaming.** WebRTC media flows over UDP; Opus frames are decoded by Safari and played through the
   `<audio>` element (ADR-002, `audio-pipeline.md`).
8. **Disconnect.** Either side closes; the server cleans up the session (heartbeats, stale-session
   timeout, token release).

## 4. Deployment shape

- **One executable.** The Next.js static export is embedded into the Rust binary at build time. The
  shipped artifact is a single `.exe` (plus an NSIS installer in Phase 7). No runtime installs: no
  Node.js, no WebRTC SDK, no audio drivers.
- **LAN-only.** The binary binds to LAN interfaces; media and signaling never leave the local network.
  No account, no cloud endpoint, no telemetry (`security.md`).
- **Firewall.** A first-run firewall rule (netsh, private profile, program path) is added in Phase 7
  (`networking.md`).
- **Size trade-off.** Embedding webrtc-rs and the UI puts the binary in the ~10–20 MB range
  (ADR-001); accepted in exchange for zero-install, zero-dependency operation.

## 5. Status labels

Every factual claim in the docs carries one of four labels, defined in `technology-selection.md` and
used consistently across research, architecture, and decisions:

| Label | Meaning |
|---|---|
| **Tested** | Verified by running the actual system. |
| **Verified** | Verified through documentation/primary sources (date noted). |
| **Assumed** | Reasonable inference, not yet verified. |
| **Not yet tested** | Intended behavior not yet exercised. |

Because this overview describes intended behavior, most claims here are **Not yet tested** unless a
research document or ADR already establishes them (for example: receive-only WebRTC on Safari without
permissions is **Verified**, Aug 2026 — `../research/safari-web-audio.md`; WASAPI loopback shared-mode
mechanics are **Verified** — `../research/windows-audio.md`).
