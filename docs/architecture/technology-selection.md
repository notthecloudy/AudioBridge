# Technology Selection (Aug 2026)

Status: **Decided.** Research: `../research/*.md`. Decisions: `../decisions/ADR-001*.md` etc.

## Summary

| Layer | Choice | Key rationale |
|---|---|---|
| Host language | **Rust** (stable, edition 2024) | Licensing + native WASAPI via cpal + in-process everything |
| WebRTC | **webrtc-rs v0.20.x (pinned)** | Only actively maintained open WebRTC with clean MIT/Apache license; sendonly Opus is its happy path |
| Audio capture | **cpal 0.17** (loopback on default output device, F32) | Active, handles loopback + device-change rerouting; `wasapi` crate as fallback for raw control |
| Opus | `opus` crate (libopus bindings) via webrtc media engine | 48k/stereo/96–128 kbps/20 ms/kAudio |
| Resampling | **rubato** (`FftFixedIn`) | Only when mix format ≠ 48 kHz |
| HTTP/WS server | **axum + tokio-tungstenite + tower-http** | Serves Next.js static export + WebSocket signaling on one Tokio runtime |
| All UI (desktop + mobile receiver) | **Next.js + TypeScript (static export) + Tailwind CSS + shadcn/ui** | User-endorsed; one codebase for desktop UI and phone receiver; pure client-side after load |
| Packaging | Rust single binary + embedded static assets (+ optional NSIS installer in Phase 7) | No runtime installs; firewall rule added at install/first-run |

## Why not the alternatives

- **C#/.NET:** NAudio is the most mature WASAPI path, but the WebRTC story fails: SIPSorcery is the only
  mature managed WebRTC and its license is BSD-3-Clause **plus a political boycott clause** — custom,
  non-OSI (deps.dev flags "no FSF or OSI license"). A deal-breaker for a distributed consumer app, even
  open-source. WebRtcNet (real libwebrtc, MIT) is new and requires multi-hour native builds. No managed
  alternative reaches the same maturity/license combination as Rust's.
- **Go + pion:** pion is mature, but WASAPI capture requires cgo/purego — significant friction on
  Windows; Rust does capture and WebRTC natively.
- **C++:** raw WASAPI + libwebrtc is the classic combo, but maintainability and developer ergonomics are
  poor for a small product team; webrtc-rs removes the need.
- **libwebrtc via webrtc-sys (LiveKit):** heavyweight, oriented to LiveKit clients; webrtc-rs is enough
  for sendonly audio.

## Why Next.js for ALL UI (desktop + receiver)

- One TypeScript codebase: `/` connection page, `/receiver` phone page, `/settings`, `/diagnostics` —
  responsive, so the same app renders the desktop UI (opened in the user's browser at localhost) and the
  phone receiver (served over LAN).
- **Static export** (`output: 'export'`): no server runtime in the UI; the Rust binary serves the built
  files. The receiver is fully client-side after load — no cloud, no dependency on Next.js server features.
- Tailwind + shadcn/ui for a polished, consistent look fast.
- Build-time-only dependency: `next build` runs in CI/dev; the shipped binary embeds the output.

## Risk register

| Risk | Mitigation |
|---|---|
| webrtc-rs 0.x semver / single maintainer | Thin `Sender` interface; pin exact version; v0.17.x fallback documented |
| v0.20 Sans-I/O API is 2 weeks old | Drive from in-repo examples/tests; spike in Phase 3 before UI work |
| iOS Safari stats gaps (jitterBufferDelay) | Estimate latency from RTT/2 + ptime + calibrated constants; label estimates |
| Safari offerer/answerer quirk | Phase 3 tests both signaling directions; choose whichever works |
| `.local` mDNS advertisement unreliable on Windows | QR + manual URL are the only required flows |
| WASAPI shared-mode floor (~10 ms) | Documented; target end-to-end 70–150 ms, not <50 ms |
| Windows Firewall blocking the port | First-run firewall rule (Phase 7); bind LAN interfaces; document in `security.md` |

## Status labels used throughout docs

- **Tested** — verified by running the actual system.
- **Verified** — verified through documentation/primary sources (date noted).
- **Assumed** — reasonable inference, not yet verified.
- **Not yet tested** — intended behavior not yet exercised.
