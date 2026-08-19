# Testing Matrix

Status: **Tested** on Windows (full suite + live audio tests, 2026-08-19). macOS/Linux are
build-only (**Not yet tested** for audio).
Related: `../testing/reliability-matrix.md` (reliability scenarios), `audio-engine.md`,
`fidelity-verification.md`, `latency.md`.

## 1. Automated test suites (109 tests, all passing)

| Suite | Location | Tests | Covers |
|---|---|---|---|
| Server unit tests | `crates/server/src/lib.rs` | 32 | latency breakdown JSON (null policy, measured stages), `capture_delta_ms` (absolute-difference + garbage rejection), `drain_frames` per mode, settings parsing, origin/token helpers |
| Edge cases | `crates/server/tests/edge_cases.rs` | 30 | API validation, token handling, session guard, malformed input |
| Fidelity | `crates/server/tests/fidelity.rs` | 3 | Opus round-trip frequency response per mode, stereo separation, gain round-trip (`fidelity-verification.md`) |
| WebSocket / signaling | `crates/server/tests/ws_test.rs` | 20 | WS upgrade, token auth, origin check, message flow, close codes |
| Audio crate | `crates/audio/src/{wav,analysis,capture}.rs` | 24 | WAV header/round-trip/sweep generation (9), frequency analysis/tone amplitude (3), capture stats/RMS/peak/dropout detection (12) |

Run: `cargo test --workspace` (also runs `cargo fmt --check` and `cargo clippy --workspace
--all-targets -- -D warnings` in CI).

## 2. Platform matrix

| Platform | Build | Unit/integration tests | Live audio tests |
|---|---|---|---|
| Windows 10/11 | ✅ | ✅ full suite | ✅ capture, sweep, Playwright receiver |
| macOS | ✅ (build-only) | ✅ non-audio | ❌ needs a device + Core Audio loopback |
| Linux | ✅ (build-only) | ✅ non-audio | ❌ needs a device + ALSA/PulseAudio/PipeWire |

Audio tests that need a real device (capture, sweep, fidelity live runs) are gated on hardware and
are not part of CI; they are run manually per the procedures below.

## 3. CI

- GitHub Actions: `build-test` job on `windows-latest` runs the full workspace test suite.
- `release` job on `v*` tags builds the release binary (embedded UI via `crates/server/build.rs`).
- No audio hardware in CI; audio-dependent tests are excluded there.

## 4. Manual verification procedures

| Procedure | Command | What it proves |
|---|---|---|
| Capture smoke test | `audiobridge-server.exe --capture-wav out.wav --capture-seconds 5` | Loopback capture writes a valid WAV |
| Analyze capture | `audiobridge-server.exe --analyze-wav out.wav` | RMS/peak dBFS, DC, clipping, correlation |
| Sweep test | `audiobridge-server.exe --sweep-test out.wav` | Capture path is flat 20 Hz-20 kHz (plays audible tones ~8 s) |
| Live receiver | start server, open `/receiver?token=...` in a browser, click Connect | End-to-end streaming + latency breakdown in `/api/status` |
| Latency measurement | Playwright script connecting a Chromium receiver, then `GET /api/status` | Full 9-stage `latency_breakdown` (`latency.md`) |