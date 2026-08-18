# ADR-002: WebRTC as the Primary Audio Transport

Status: **Accepted** (2026-08-18). Research: `../research/opus.md`, `../research/safari-web-audio.md`.

## Context

Audio must reach iPhone Safari with low latency (~70–150 ms target) and survive imperfect Wi-Fi.
Options: raw PCM over WebSockets, or WebRTC (Opus/RTP + ICE/DTLS/SRTP).

## Decision

- **WebRTC (Opus) is the only audio transport.** No PCM-over-WebSocket path in the finished product.
- **WebSockets carry only signaling/control** (SDP, ICE, pairing, status, diagnostics).
- Receiver: receive-only audio (`addTransceiver('audio', {direction:'receiveonly'})`), played through a
  **single `<audio>` element** (`srcObject`), started by an explicit user-gesture Connect button.
- **No TURN; host candidates only** (LAN scope); ICE mDNS obfuscation is fine and expected.
- Opus: 48 kHz, stereo, 96–128 kbps CBR, 20 ms frames, complexity 9, `kAudio` application mode,
  in-band FEC on, DTX off.
- No AEC/NS/AGC anywhere (receive-only hi-fi path; capture is clean loopback).
- Latency is reported as an estimate: RTT/2 + jitter buffer delay (when exposed) + ptime + calibrated
  capture/render constants; rolling p95; never advertised as a guarantee.

## Rationale

- WebRTC gives us loss recovery (NACK/RTX/FEC), jitter handling (NetEq on the receiver), and NAT-free
  LAN connectivity for free; raw PCM over WS would force us to reimplement all of it.
- `<audio>` element over AudioContext: lower latency (no 48k→44.1k WebKit resample), survives
  backgrounding/lock screen on iOS 14.5+ (verified: AudioContext suspends in background; media elements
  continue).
- Opus config verified against RFC 7587/Xiph/WebRTC defaults; 96–128 kbps is transparent for music.

## Consequences

- Signaling must complete SDP/ICE exchange before any audio flows; timeouts and renegotiation are part
  of the signaling contract (see `../architecture/signaling.md`).
- The phone-side page must be loaded over HTTP from the PC — acceptable: WebRTC works on insecure
  origins; we do not use secure-context-only APIs.
- Testing must cover both offer directions (Safari-as-offerer preferred per community reports;
  unverified — Phase 3 spike).
