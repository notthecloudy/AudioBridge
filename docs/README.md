# AudioBridge Documentation

Index of project documentation.

## research/
Findings from Phase 0 research. Each file records what was verified, sources, dates, and implications. Raw findings feed the architecture decisions.

- `windows-audio.md` — WASAPI loopback capture mechanics, library landscape
- `safari-web-audio.md` — WebRTC/Web Audio behavior on iOS Safari
- `webrtc.md` — desktop WebRTC library comparison, signaling approach
- `opus.md` — Opus encoder configuration, latency budget, clock drift
- `local-network-discovery.md` — device discovery options from Safari (QR/manual/mDNS)

## architecture/
System-level design documents.

- `overview.md`
- `audio-pipeline.md` — design of the capture/encode pipeline
- `audio-engine.md` — implemented capture engine, Opus modes, WAV test modes
- `networking.md`
- `network-protocol.md` — WebRTC/WebSocket protocol, pairing, latency breakdown
- `signaling.md`
- `security.md`
- `technology-selection.md`
- `diagnostics.md` — what is measured and how, "Not measured" policy
- `fidelity-verification.md` — measured Opus/capture frequency response
- `latency.md` — measured end-to-end latency breakdown
- `testing-matrix.md` — test suites, platform matrix, manual procedures
- `final-report.md` — engineering brief final report

## decisions/
Architecture Decision Records (ADRs).

- `ADR-001-desktop-stack.md`
- `ADR-002-webrtc-transport.md`
- `ADR-003-device-discovery.md`

## development/
Developer setup, build instructions, contributing notes.

## testing/
- `test-plan.md`
- `latency-testing.md`
- `compatibility.md`

## roadmap/
- `roadmap.md`

## writing style
- Documents explain decisions and trade-offs; they do not restate code.
- Findings are labeled: Tested / Verified (via docs) / Assumed / Not yet tested.
