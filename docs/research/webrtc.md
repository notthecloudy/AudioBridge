# Research: Desktop WebRTC Implementation Options (Aug 2026)

Status: **Verified** (crates.io/nuget/GitHub, Aug 2026)
Related: `../decisions/ADR-001-desktop-stack.md`, `../decisions/ADR-002-webrtc-transport.md`

Context: we need a **sendonly Opus audio** WebRTC sender on Windows 10/11, in-process with an HTTP static
server + WebSocket signaling, serving a Next.js static export. Consumer-distributable licensing matters.

## Comparison table

| Stack | Maintenance / last release | Sendonly Opus audio completeness | Windows | License | Risk |
|---|---|---|---|---|---|
| **webrtc-rs** (Rust) | ACTIVE — v0.20.1 (2026-08-09); v0.20.0 (2026-07-31) = first stable of the Sans-I/O rewrite | High: ICE, DTLS, SRTP, media engine, RTX by default, NACK/TWCC interceptors complete per roadmap | Native (WASAPI via `cpal`/`wasapi`, no cgo) | MIT/Apache-2.0 — clean | Single dominant maintainer (rainliu); still 0.x (minor bumps break); no jitter buffer/FEC (irrelevant for LAN sendonly); API is 2 weeks old — thin external docs, use in-repo examples |
| **pion/webrtc** (Go) | ACTIVE — v4.2.18 (2026-07-27) | High (NACK, TWCC, RTX) | WASAPI capture requires cgo/purego — friction | MIT/BSD | Go capture pain |
| **SIPSorcery** (C#) | ACTIVE — v10.0.15 (2026-08-10), .NET 8/9/10 OK | High (DTLS/ICE/SRTP/SCTP; Opus via Concentus; NAudio capture) | Excellent | ⚠️ BSD-3-Clause **+ boycott/occupation clause** — custom, **non-OSI** (deps.dev: "no FSF or OSI license") | License is a deal-breaker for a distributed consumer app; single maintainer |
| **WebRtcNet** (C#) | ACTIVE, new | Full (real libwebrtc, Chromium m148) | Native, Windows-focused | MIT | Multi-hour native build; small project |
| MixedReality-WebRTC | **Deprecated** (M71-era) | Full but frozen | Native | MIT | Avoid |
| **webrtc-sys / libwebrtc** (LiveKit, Rust) | ACTIVE 2026 (v0.3.42+) | Full (real libwebrtc via cxx) | Native | Apache-2.0 | Heavyweight, LiveKit-oriented |
| shiguredo/webrtc-rs | New 2026, prebuilt libs | Full | Native | Apache-2.0 | Too new (low adoption) |
| GStreamer webrtcbin | Mature | Full | Native | LGPL | Heavy embed; binding indirection |
| CEF hidden peer | — | Full | Native | BSD | Overkill for one Opus stream |

## Recommendation

**Rust + webrtc-rs (pin v0.20.x) + axum + tokio-tungstenite + tower-http.**

- Sendonly Opus to Safari over LAN is webrtc-rs's happy path (repo examples stream Opus-over-RTP to browsers).
- v0.20 Sans-I/O rewrite fixed the old callback/Arc/Tokio coupling; NACK/TWCC complete (matters for Wi-Fi resilience).
- Windows capture is native via `cpal` — no cgo (pion's pain) and no FFmpeg P/Invoke.
- License is clean (MIT/Apache-2.0) — no AGPL/copyleft, no boycott clause. Safest for distribution.
- Single-process fit: axum mounts WS route + `ServeDir` (SPA fallback, 304s) on the same Tokio runtime.

**Mitigations for the risks:**
1. Single-maintainer / 0.x semver → isolate WebRTC behind a thin `Sender` interface; pin the exact version.
2. Missing congestion control/FEC → irrelevant here: single sender, LAN, stereo Opus ≤128 kbps; RTX+NACK suffice.
3. New v0.20 API → drive implementation from in-repo examples/tests; fallback to v0.17.x (bugfix-only) if blocked.

## Server framework notes (embedded in same process)

- **axum + tokio-tungstenite + tower-http** — Tokio-native, `ws` feature wraps tungstenite, `ServeDir`
  serves the Next.js static export with SPA fallback. *(recommended)*
- actix-web — own actor runtime + non-Tower middleware: wart when sharing a runtime with WebRTC.
- tiny_http — no WebSocket support; wrong tool.
- Kestrel minimal APIs — fine if the stack were C#.

## Sources

- crates.io/crates/webrtc — v0.20.1 (2026-08-09), MIT/Apache
- webrtc.rs/blog/2026/07/31 — v0.20.0 Sans-I/O announcement
- github.com/webrtc-rs/rtc/issues/1 — roadmap: NACK/TWCC/Interceptor done; jitter buffer/FEC not; no fuzzing
- github.com/webrtc-rs/webrtc/issues/483 — Windows capture guidance
- pkg.go.dev/github.com/pion/webrtc/v4 — v4.2.18, MIT/BSD
- nuget.org/packages/SIPSorcery — v10.0.15; license = BSD-3-Clause + boycott clause (not AGPL)
- deps.dev/nuget/SIPSorcery — "does not contain an FSF or OSI license"
- github.com/General-Fault/WebRtcNet — libwebrtc m148 wrapper, MIT
- microsoft.github.io/MixedReality-WebRTC — deprecated notice
- crates.io/crates/libwebrtc, webrtc-sys — LiveKit bindings
- github.com/shiguredo/webrtc-rs — 2026 libwebrtc C-API bindings
- crates.io/crates/axum — ws feature wraps tungstenite

## Unverified

- Exact webrtc-rs v0.20 interceptor behavior for Opus NACK in a sender-only transceiver (spike in Phase 3).
- SIPSorcery license history prior to the current clause.
