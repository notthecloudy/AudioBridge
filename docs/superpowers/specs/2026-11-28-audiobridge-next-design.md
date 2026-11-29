# AudioBridge Next — Design

**Date:** 2026-11-28
**Status:** Approved. Phase 1A (auth, pipeline, monochrome web) is shipped; Phase 1B is deferred.
**Repo:** `/home/cloudy/Documents/AudioBridge`

## 1. Intent

AudioBridge streams a PC's system audio to a phone or tablet on the same LAN. It is local-first: no accounts, no cloud relay, no subscription. The starting point was a working prototype with three important problems: latency could grow without bound, Windows capture was fragile, and the only receiver was a PWA whose audio path was doubled and whose background behavior was best-effort.

This design keeps the zero-install web receiver as a fallback and adds a native iOS receiver that is fast, background-capable, and installable as an unsigned IPA through LiveContainer. It also makes Windows a first-class capture platform and fixes the daemon pipeline so latency is bounded and measurable.

**Success looks like:** pick up the phone, tap the app, hear the PC in under a second, with roughly 45–90 ms glass-to-glass on Wi-Fi, no drift over an hour, and no dropouts when the PC changes audio devices or sleeps.

## 2. Goals, non-goals, anti-goals

### Goals

- **G1 — Bound latency.** Remove the 1-second backlog and the pacer reset; send on the capture cadence; carry capture timestamps end-to-end.
- **G2 — First-class Windows.** WASAPI loopback, 44.1/48/96 kHz, 16/24-bit, stereo and 5.1 downmix, device changes, sleep/resume, tray app, installer.
- **G3 — Native iOS receiver.** SwiftUI, AVAudioEngine, libopus, UDP, background audio, QR pairing, unsigned IPA CI for LiveContainer.
- **G4 — Web fallback.** Keep the zero-install PWA; fix double audio, stereo, reconnect, and redesign it black-first monochrome minimal.
- **G5 — Security.** Authenticate every API, stop leaking the pairing token, encrypt native UDP audio.
- **G6 — Observability.** Capture/encode/send timestamps, per-client jitter/loss/RTT, end-to-end latency.
- **G7 — Engineering hygiene.** Git, CI on Linux/Windows/macOS, unit/integration/web e2e tests, clippy/fmt, iOS IPA artifact.

### Non-goals

- Cloud relay, accounts, or listening outside the LAN.
- A native Android app (the web fallback covers Android).
- macOS capture in this phase (Core Audio Tap is a later project).
- Lossless/PCM mode, multi-room, or per-app Windows capture in v1.
- App Store distribution or paid signing.
- A Windows service (Session 0 cannot capture the user's audio session).

### Anti-goals

- Rewriting the web receiver in a framework.
- Putting Google WebRTC inside the IPA.
- A TCP/WebSocket audio path for the web.
- A 1-second capture queue, a self-resetting pacer, or encoding with zero clients.
- Depending on custom Bonjour or multicast inside LiveContainer.
- Chasing 5 ms Opus frames or lossless audio before the capture/output buffers are fixed.

## 3. Constraints

- Rust workspace, edition 2024. **MSRV is `1.88`**, not 1.87: the auth path uses let-chains (`if let Some(token) = query.get("token") && ...`), which require Rust 1.88 in edition 2024. `rubato` 5.1 would only need 1.87, so the language feature is the binding constraint.
- Crates: `wasapi` 0.27, `cpal` 0.18 (fallback), `opus` 0.4, `webrtc` 0.11 (frozen; 0.21 is a major rewrite), `ringbuf` 0.6, `rubato` 5.1, `tokio` 1.54.
- iOS: minimum 16.0, Swift 6, Xcode 26.6 on `macos-26`; unsigned arm64 IPA; static libopus.
- LiveContainer: the guest runs in the host process with the host's entitlements. No custom Bonjour (`_audiobridge._udp` is blocked), no multicast, no App Groups, no push, no extensions, no guest URL schemes. The host declares background audio; the local-network prompt is attributed to LiveContainer; camera TCC may be unavailable; Keychain is container-scoped. Every Mach-O is re-signed with an empty entitlement blob.
- Web: Chrome and Safari. WebRTC is the only UDP-capable browser path. WebCodecs `AudioDecoder` is not usable for Opus on iOS Safari before 26.
- Local network only; no cloud dependency.

## 4. Approaches considered

### (a) WebRTC web + native UDP/Opus iOS — chosen

- The web keeps WebRTC. Native iOS uses a small UDP protocol (ABP/1) with Opus, FEC, NACK, and AEAD.
- Native target 45–90 ms; web stays roughly 80–150 ms.
- Two transports, but the native protocol is small and the web path is frozen.
- Best LiveContainer fit: static libopus, no nested frameworks, no multicast.
- Cost: one new wire format, one Swift client, one server fanout.

### (b) Unified custom protocol for web and iOS — rejected

- The web would use WebSocket/TCP plus WASM Opus or WebCodecs.
- TCP head-of-line blocking turns Wi-Fi loss into 100–300+ ms stalls; the web client would need a jitter buffer, PLC, clock sync, and AudioWorklet. High complexity and worse web latency. Rejected on physics.

### (c) WebRTC everywhere, including iOS — fallback

- Use Google WebRTC.framework in the IPA; the native client is a thin wrapper.
- Lower protocol work, but a large nested framework, audio-session conflicts, signing/re-signing risk under LiveContainer, and less control over the jitter buffer.
- Keep as a fallback if the LiveContainer background-audio or UDP spike fails.

**Why (a):** the browser cannot send UDP, so the web must keep WebRTC; the native client can use UDP and own its jitter buffer; both paths share the encoder and control plane. This gives the lowest native latency with the least new code and the best LiveContainer compatibility.

## 5. Architecture

```
PipeWire (Linux) ─┐
WASAPI (Windows) ─┴→ capture backend
                      → bounded channel/SPSC ring
                      → frame assembler (10 ms Low, 20 ms Balanced/Music)
                      → Opus encoder thread
                      → fanout
                         ├→ WebRTC track (web)
                         └→ ABP/1 UDP (iOS)
Control plane: axum HTTP + WS (pairing, status, settings, sources, metrics); every /api/*, /pair, /pair.svg, /ws route token-authenticated
Discovery: QR primary; optional _http._tcp TXT fallback; web keeps mDNS
```

### 5.1 Capture

A `CaptureBackend` trait with `start`, `stop`, `stats`, and a device-change notification. The engine owns a bounded capture queue and a capture timestamp per chunk. As shipped, that queue is a `Mutex<VecDeque>` of interleaved f32 chunks capped at 150 ms; the lock-free SPSC ring (`ringbuf` 0.6) that the RT callback can fill without taking a lock is Phase 1B.

- **Linux (Phase 1A, shipped):** PipeWire `pw_stream` with `STREAM_CAPTURE_SINK`, following the default sink. It requests F32LE 48 kHz stereo and rejects any other negotiated rate or channel count rather than resampling or misinterpreting audio; the `RT_PROCESS` callback copies interleaved f32 into the bounded queue, and the stream requests `node.latency = 480/48000` (10 ms). **Phase 1B (deferred from this commit):** a dedicated lock-free SPSC ring and buffer-pool sizing instead of the current `Mutex<VecDeque>` queue, renegotiation on default-sink or format change, and `rubato` resampling when the graph gives 44.1 kHz.
- **Windows:** `wasapi` 0.27 explicit loopback, event-driven shared mode (`StreamMode::EventsShared`, `Handle::wait_for_event`), capture the endpoint mix format, convert/resample to 48 kHz stereo f32 with `rubato`, request a 10 ms buffer, use MMCSS (`AvSetMmThreadCharacteristics`) for the capture thread, subscribe to default-device and device-removal notifications, restart with backoff on error, and handle sleep/resume. Do not rely on CPAL's implicit loopback for production; keep CPAL only as a fallback if `wasapi` integration blocks.
- **macOS:** return a clear `PlatformUnavailable` error; Core Audio Tap is a later project.
- **Queue:** cap at 150 ms; drop oldest with a counter; never let the queue grow to a second. If the consumer sees more than 2 frames of backlog, drop to newest and reset the schedule.

### 5.2 Format conversion

- Convert 16/24-bit PCM to f32; downmix 5.1/7.1 to stereo with standard coefficients; resample with `rubato` only when the device rate differs from 48 kHz.
- Do conversion and resampling on a dedicated pipeline thread, not in the RT callback.
- Expose the actual capture format and conversion state in `/api/status` so a silent mismatch is visible.

### 5.3 Encode

- One dedicated encoder thread, not the tokio runtime.
- `opus` 0.4; 48 kHz stereo; **10 ms frames for Low, 20 ms for Balanced and Music**. Frame duration comes from `LatencyMode::frame_ms()`; nothing assumes 10 ms globally.
- Complexity 8 for Low, 10 for Balanced/Music; in-band FEC for Low/Balanced; `stereo=1` in the fmtp; preallocated Opus output buffer (4000 bytes).
- Encode only when at least one client is connected; otherwise drain/discard and keep the capture clock. (Shipped: the capture task resets the assembler and skips frame emission while the client set is empty, and the fanout re-anchors its deadline on the first frame after a reconnect.)
- Timestamp each frame at capture time; the encoder does not invent timing.
- Optional later: a 5 ms `RESTRICTED_LOWDELAY` "ultra" mode; measure before shipping.

### 5.4 Pacing and timestamps

- Send on the capture cadence. The capture callback is the clock; the encoder and fanout follow it.
- A monotonic deadline is a safety net, not the primary clock. Do not reset it on every catch-up.
- If the backlog exceeds 2 frames, drop to newest and reset the deadline.
- On capture underrun, insert silence so the stream stays continuous; count the event.
- Carry capture time into the ABP/1 packet timestamp. For the web path, `webrtc` 0.11 (via `webrtc-media` 0.8) does not expose a settable RTP/sample timestamp, so use the WS NTP-style offset plus `stream_epoch_server_us` for end-to-end measurement.
- **Latency budget (native, Balanced = 20 ms frames):** capture 5–10 ms, frame assembly 20 ms, Opus encode ~2–3 ms, Wi-Fi ~2–5 ms, jitter buffer 20–30 ms (hard cap 60 ms under measured loss), iOS output 5–10 ms → roughly **54–78 ms** typical. The p95 ≤ 90 ms gate holds only while the buffer stays at or below about 30 ms; a 40 ms buffer puts the median near 74–88 ms and pushes p95 over the gate. The native buffer therefore adapts within 20–30 ms and stretches to 60 ms only under measured loss. Low (10 ms frames) is roughly 10 ms cheaper; Music also uses 20 ms frames but is not latency-optimized.
- **Measurement:** the ABP/1 handshake carries an NTP-style offset estimate (client `t0`, server `t1`/`t2`, client `t3`; offset = ((t1−t0)+(t2−t3))/2) and a `stream_epoch_server_us`. The packet timestamp is 48 kHz capture media time; the receiver maps it to server time via the epoch and computes one-way latency as `t3 − (mapped_send_time − offset)`. Acceptance uses the computed p95, validated once per build with an acoustic loopback recording.

### 5.5 Web transport and UI

- Keep WebRTC 0.11 for the fallback; freeze the protocol. Upgrade only for a concrete security or bug reason.
- Fix the web audio graph: use the Web Audio path only (mute the `<audio>` element permanently, or remove it and drive Web Audio from the stream); apply volume once via the gain node. (Shipped: the element stays muted as the iOS media-session sink; it un-mutes only in the fallback where `createMediaStreamSource` fails.)
- Delete the inert `playbackRate` drift loop; keep `jitterBufferTarget`/`playoutDelayHint` but verify the minimum effective value. **Shipped:** the drift loop is gone; the receiver applies fixed per-profile targets — Low 20 ms, Balanced 40 ms, Music 60 ms — and performs no playback-rate or drift correction.
- The web path keeps a fixed target per profile; the adaptive 20–30 ms buffer is native-only (5.7).
- Phase 1 keeps the existing full reconnect when the signaling WebSocket closes; signaling-only resume needs server-side session resumption and is deferred to Phase 4.
- Add the source picker backed by `/api/sources`. **Deferred to Phase 1B** — the endpoint is authenticated and shipped, but the web UI still has no picker; `source_node` is config-file only.
- Redesign the UI black-first monochrome: `#050505` background, `#111` surfaces, `#242424` borders, `#f5f5f5` text, `#9a9a9a` muted, white live dot, one column, fewer cards, no ambient blobs, no green accent. Keep Listen/Health/Settings and the 520 px shell. (Shipped.)
- Keep the PWA installable and the service-worker cache versioned and cleaned up.

### 5.6 Native transport: ABP/1 over UDP

- UDP port 47832 (configurable). The phone initiates; the daemon records the source address and streams back.
- Handshake: `HELLO` carries the protocol version and a client nonce. The daemon replies with `CHALLENGE` (server nonce plus `stream_epoch_server_us`). The client sends `AUTH` with `HMAC-SHA256(token, client_nonce || server_nonce || "abp1")`; the daemon verifies in constant time and replies with a session ID. The token never crosses the wire. Derive the AEAD key with HKDF-SHA256(token, client_nonce || server_nonce, "abp1-audio"). Keepalive every 1 s; expire peers after roughly 5 s. Failed AUTH is rate-limited and does not reveal whether the token or the nonce was wrong.
- Packet header (16 bytes): magic/version/flags, session ID `u32`, sequence `u16`, timestamp `u32` (48 kHz capture media time), payload length `u16`. Opus payload follows. The exact layout is left to the builder but must be versioned and covered by conformance tests.
- Reliability: Opus in-band FEC for Low/Balanced; NACK with a roughly 200 ms retransmit ring; PLC on loss. Reorder window 2–3 packets; discard duplicates and late packets.
- Security: AEAD (ChaCha20-Poly1305 or XChaCha20-Poly1305) with the HKDF-derived session key; per-packet nonce/counter; replay window; reject unauthenticated packets. The token is never sent over UDP. The web path keeps SRTP via WebRTC.
- Control plane: reuse HTTP/WS for status, settings, volume, sources, and events. The audio path is UDP only.
- Discovery: QR is primary; manual host/port entry is the fallback. Do not ship a native browse feature in v1: LiveContainer blocks custom Bonjour and the multicast rules are uncertain. The web keeps its existing mDNS on the daemon side. If the Phase 0 spike proves `_http._tcp` browsing works, add it in Phase 4.
- Pairing: QR payload `audiobridge://pair?v=1&host=<ip>&audio=47832&control=8765&tls=0&token=<64hex>` (and `http://<host>:8765/?token=...` for the PWA). Both ports and the TLS flag travel in the QR; the app must not assume defaults. Prefer a numeric LAN IP over `.local`. Store the token in Keychain; store recent bridges in UserDefaults; support manual entry and photo-library QR if camera TCC is unavailable.

### 5.7 iOS app

- SwiftUI, Swift 6, minimum iOS 16.0. Monochrome black UI matching the web.
- `AVAudioEngine` plus `AVAudioSourceNode` pulling from a lock-free PCM ring; `AVAudioSession` `.playback`, 48 kHz, preferred IO buffer 5 ms; `UIBackgroundModes: audio`.
- Static libopus (`opus_decoder_*`, float output, PLC/FEC); no dynamic framework if avoidable.
- `Network.framework` unicast UDP on a serial queue; no decode on the main thread.
- Jitter buffer: 2-frame prebuffer, adaptive 20–30 ms target (hard cap 60 ms under measured loss), PLC/FEC, reorder window, drift correction by dropping or inserting one 20 ms frame when the ring drifts outside bounds. The 20–30 ms range is what keeps the p95 ≤ 90 ms budget with 20 ms Balanced frames; do not default to 40 or 80 ms.
- Handle interruptions, route changes, and media-services reset; keep the session active during short dropouts; reconnect on foreground.
- Now Playing and lock screen via `MPNowPlayingInfoCenter`/`MPRemoteCommandCenter`; expect the card to show LiveContainer.
- Avoid CoreData, SQLite, and file locks while backgrounded (`0xDEAD10CC`); use UserDefaults and Keychain.
- No App Groups, push, extensions, or guest URL schemes.
- CI: GitHub Actions `macos-26`, Xcode 26.6, `xcodebuild build` with signing disabled, package `Payload/AudioBridge.app` into an unsigned arm64 IPA, upload the artifact. Build libopus statically for arm64. Add a 10-minute lock-screen soak and a 1-hour drift test.

### 5.8 Security

- **Shipped in Phase 1A:** every `/api/*` route, `/pair`, `/pair.svg`, and `/ws` requires `?token=` or `Authorization: Bearer` through one middleware; `/api/status` returns no token or pairing URL; comparison is constant time (`subtle`); the startup log prints no token; the mDNS advertisement carries no token; protected responses are `Cache-Control: no-store`; ten failures per address in a minute block that address for a minute with `429` and `Retry-After`.
- **Phase 1B:** short-lived one-time pairing codes and per-device tokens. The shipped `/pair` page accepts the static token directly.
- The UDP handshake never sends the token; it proves possession with an HMAC challenge-response and derives a session key.
- UDP audio is AEAD-protected; reject replayed or forged packets; expire sessions.
- TLS remains optional for the control plane; document the LAN trust model. Never log tokens.
- CORS/CSRF: same-origin by default; if the web app is served from the daemon, no cross-origin is needed.

### 5.9 Observability

- Metrics: capture cadence, queue depth, dropped frames, conversion/resample state, encode time, send time, per-client RTT/loss/jitter/buffer, end-to-end latency.
- Logging: `RUST_LOG` honored; structured; no secrets.
- Diagnostics: keep the tone endpoint; add a latency/loopback test and a stats view in both clients.

## 6. Phasing

**Phase 0 — spikes (3–5 days):**

1. LiveContainer: minimal SwiftUI app, background audio tone for 10+ minutes locked, UDP unicast, static libopus decode, QR/manual pairing. Go/no-go for the native receiver, with this decision tree:
   - Background audio works + UDP works → build the planned ABP/1 native client.
   - Background audio works + UDP fails → fall back to WebRTC-in-IPA (option c) for the native client, accepting the nested-framework and re-signing risk.
   - Background audio fails + UDP works → ship the native client as foreground-only; the PWA remains the background option; do not market it as background-capable.
   - Both fail → stop the native phase and invest in the web fallback; revisit only with a different host/entitlement model.
2. WASAPI on real hardware: 44.1/48/96 kHz, 16/24-bit, 5.1, Bluetooth, device switch, sleep/resume.
3. PipeWire: measure callback cadence and whether `node.latency = 480/48000` is honored.
4. End-to-end latency measurement: chirp/loopback or capture-to-playout timestamps.
5. `git init`, `.gitignore`, CI skeleton, baseline benchmarks.

**Phase 1 — fix the pipeline and the web fallback (2–3 weeks):**

**Phase 1A — shipped in this commit:**

- Capture timestamps carried through the assembler and encoder; bounded PCM budget (two frames) with drop-to-newest that advances the buffer timestamp; capture-cadence pacing with a two-frame late re-anchor instead of a self-resetting pacer; silence insertion on capture underrun; metrics for drops, underruns, encode, and pacing.
- PipeWire capture requests `node.latency = 480/48000` (10 ms); a negotiated format that is not 48 kHz stereo is still rejected rather than converted.
- Encoder on a dedicated OS thread with bounded queues and a preallocated Opus output buffer; encoding and frame assembly are gated on at least one connected client, with the assembler reset while idle; fanout re-anchors pacing after a gap and drops to the newest frame when more than two frames late; WS teardown removes the client's track and decrements the client count.
- Security: token auth middleware on every `/api/*`, `/pair`, `/pair.svg`, and `/ws`; the token is no longer in the startup log; constant-time compare; `/api/status` returns no token or pairing URL; per-address auth-failure rate limiting with `429`/`Retry-After`; `Cache-Control: no-store` on protected responses.
- Web: double audio fixed (the `<audio>` element is muted and only acts as the iOS media-session sink; Web Audio drives playback), inert `playbackRate` drift loop removed, fixed per-profile jitter targets (Low 20 ms, Balanced 40 ms, Music 60 ms), `stereo=1` in the fmtp, black-first monochrome redesign.
- Quality: workspace unit tests, `cargo clippy`, `cargo fmt --check`, and CI (Linux fmt/clippy/test plus `node --check web/app.js`; Windows and macOS `cargo check`).

**Phase 1B — deferred from this commit:**

- PipeWire lock-free RT ring and buffer-pool sizing, default-sink/format renegotiation, and `rubato` resampling for non-48 kHz graphs.
- Web source picker backed by `/api/sources`; `source_node` remains config-file only.
- Short-lived one-time pairing codes and per-device tokens.
- Web e2e tests and an integration test suite.

**Phase 2 — Windows first-class (2–4 weeks):**

- `wasapi` 0.27 loopback, format conversion/resampling, device-change supervisor, sleep/resume, 10 ms buffer.
- Tray app, autostart, firewall rule, installer, QR pairing window, file logging.
- Windows CI build; hardware test matrix (hosted runners have no audio device; consider a self-hosted runner with VB-Cable for smoke tests).
- Fix `lan_host()` multi-NIC/VPN selection; IPv6 bind.

**Phase 3 — native iOS receiver (4–6 weeks):**

- ABP/1 spec plus Rust server plus conformance vectors.
- Swift client: UDP, jitter buffer, libopus, AVAudioSourceNode, drift, background, interruptions, Now Playing.
- QR/manual/photo pairing; Keychain; recent bridges.
- Unsigned IPA CI; 10-minute lock-screen soak; 1-hour drift test; battery/thermal check.
- Keep the web fallback behind a flag.

**Phase 4 — optional:** UDP discovery beacon, per-app Windows capture, macOS Core Audio Tap, lossless mode, multi-room.

**Implementation status (Phase 2/3):** ABP/1 is normative in `docs/abp1.md`. Windows first-class capture is implemented (WASAPI loopback, format conversion/resampling, device-change and sleep/resume supervisor, per-user PowerShell installer, firewall rules, unsigned CI package); the tray app remains deferred. The native SwiftUI iOS receiver is implemented (ABP/1 client, libopus, `AVAudioSourceNode`, jitter/FEC/PLC, QR/photo/manual pairing, Keychain) with an unsigned-IPA GitHub Actions workflow. Hardware acceptance on the real Windows PC and iPhone/LiveContainer is still pending.

## 7. Acceptance criteria

**Phase 1A — accepted in this commit:**

- **Auth:** a request without a token to `/api/status`, `/api/metrics`, `/api/sources`, `/api/settings`, `/api/volume`, `/api/diagnostics/tone.wav`, `/pair`, `/pair.svg`, or `/ws` returns `401`; the same request with `?token=...` or `Authorization: Bearer ...` succeeds; ten failures from one address within a minute return `429` with `Retry-After`; `/api/status` contains no token; the startup log contains no token.
- **Web:** no double audio (the `<audio>` element is muted and Web Audio drives playback); music is stereo (`stereo=1`); monochrome black UI with the shipped tokens; fixed jitter targets Low 20 ms / Balanced 40 ms / Music 60 ms and no playback-rate correction; default profile `balanced`; default receiver volume 100%; reconnect works.
- **Pipeline:** capture timestamps survive a dropped backlog; the PCM assembler never exceeds two frames; a capture stall inserts silence instead of stopping the stream; encoding and assembly stop while no client is connected.
- **Quality:** `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --check`, and CI green on Linux, Windows, and macOS.

**Phase 1B — deferred, not part of this commit's acceptance:**

- Web source picker, web e2e tests, integration test suite, Windows packaging.
- PipeWire lock-free RT ring and buffer-pool sizing, format renegotiation, resampling.
- One-time pairing codes and per-device tokens.

**Later phases:**

- **Native:** 10-minute lock-screen playback; computed one-way p95 ≤ 90 ms on a clean 5 GHz Wi-Fi link with a 20–30 ms adaptive jitter target (acoustic loopback validation once per build); reconnect < 2 s; QR pairing < 10 s; no gap > 100 ms in a 10-minute session; stable buffer over 1 hour.
- **Windows:** 44.1/48/96 kHz, 16/24-bit, stereo/5.1; survives device switch and sleep/resume; per-user install with no admin; the first run may show the standard Windows Firewall prompt, with an optional elevated "fix firewall" helper; no Windows service.
- **Hardware gates:** the native and Windows acceptance tests are manual on a real iPhone (LiveContainer) and a real Windows PC (dual-boot on the same machine as the Linux host). CI covers builds, unit/integration tests, and the IPA artifact only; no device farm.
- **Quality:** web e2e; Windows build; iOS IPA artifact; no dead transport code.

## 8. What's left to the builder

- Exact ABP/1 header layout, AEAD construction, key schedule, and replay window.
- Jitter-buffer adaptation parameters and the drift-resampler implementation.
- UI copy and component details for the native iOS views; the web monochrome receiver has shipped.
- Windows tray framework and installer choice (Tauri, native Win32, or a small Rust GUI).
- Xcode project generation (XcodeGen/Tuist) and static libopus build flags.
- Per-device token model and pairing-code UX (v1 uses the single QR token).
- macOS capture approach and timeline (deferred).

## 9. Risks

- LiveContainer background audio and `0xDEAD10CC`; local-network permission; camera TCC; libopus re-signing.
- WASAPI hardware matrix (Bluetooth, 5.1, DRM-protected audio, sleep/resume).
- PipeWire quantum control and default-sink changes.
- iOS clock drift, Wi-Fi loss/reorder, and the 20–30 ms adaptive jitter budget versus the 90 ms p95 gate.
- Unsigned IPA CI and device import.
- Pairing/token model and UDP replay protection.
- Hardware availability: the native and Windows acceptance gates need a real iPhone and a real Windows PC; if either is unavailable, the corresponding phase slips.
- Scope: this is a multi-phase project; Phases 0 and 1 must land before the native client.
