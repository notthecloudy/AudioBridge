# ADR-001: Desktop Stack — Rust + webrtc-rs + cpal + axum

Status: **Accepted** (2026-08-18). Research: `../research/windows-audio.md`, `../research/webrtc.md`.

## Context

AudioBridge needs a Windows 10/11 host that captures system audio (WASAPI loopback), encodes Opus,
sends it over WebRTC to Safari, and serves a Next.js static frontend + WebSocket signaling — all in one
process. Candidates considered: Rust, C#/.NET, Go, C++.

## Decision

- **Rust** (edition 2024, stable toolchain).
- **cpal 0.17** for WASAPI loopback capture (F32 mix format; `wasapi` crate as fallback).
- **webrtc-rs v0.20.x (pinned exact version)** as the WebRTC sender, isolated behind a thin `Sender` trait.
- **axum + tokio-tungstenite + tower-http** for HTTP static serving + WebSocket signaling.
- **rubato** (`FftFixedIn`) for 44.1/96 kHz → 48 kHz resampling when needed.
- Workspace layout: `crates/audio`, `crates/media`, `crates/server`, `crates/app` (binary), plus
  `apps/receiver` (Next.js) and `docs/`, `scripts/`, `tests/`.

## Rationale

- Licensing: SIPSorcery's custom non-OSI license disqualifies C#; pion requires cgo for WASAPI; C++
  hurts maintainability; webrtc-rs is MIT/Apache-2.0 with native Windows capture.
- webrtc-rs v0.20 (Sans-I/O rewrite, 2026-07-31) is the first stable of a modern architecture; sendonly
  Opus to browsers is its reference use case; RTX/NACK/TWCC interceptors are complete.
- cpal 0.17 handles loopback + auto-rerouting on device change (verified in its WASAPI backend).

## Consequences

- webrtc-rs is 0.x with a single dominant maintainer → pin the exact version; the `Sender` abstraction
  must hide webrtc-rs specifics so a swap (v0.17 or libwebrtc bindings) stays possible.
- v0.20 API documentation is thin (release 2026-07-31) → implementation must be driven by in-repo
  examples/tests; a Phase 3 spike validates this before UI work begins.
- Rust compile times and binary size (~10–20 MB) are accepted for the maintainability/licensing win.

## Alternatives considered

- C# + NAudio + SIPSorcery: capture excellent; WebRTC license unacceptable.
- C# + WebRtcNet: real libwebrtc, MIT, but young project + multi-hour native builds.
- Go + pion: mature WebRTC; WASAPI cgo friction.
- C++ + libwebrtc: mature but poor ergonomics for a small product.
