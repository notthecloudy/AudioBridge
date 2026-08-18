# Reliability test matrix

Status: **Tested** (Phase 6). Each scenario has a pass/fail result and an explicit
decision: fix, document, or remove the capability.

Automated scenarios were run against the debug build on the dev machine
(Windows, LAN 10.14.0.2, port 8765) with a real WASAPI loopback capture and a
real WebRTC receiver in Chrome (Playwright). Manual scenarios require a real
phone and are listed for the user to complete.

## Automated results

| # | Scenario | Result | Notes / decision |
|---|----------|--------|------------------|
| 1 | WS drop mid-session (server killed) | **PASS** | Receiver enters `Reconnecting` (pulse dot, muted text) and retries with exponential backoff 1s/2s/4s/8s/15s. Verified live. |
| 2 | Network interruption, server alive (offline 8 s, same token) | **PASS** | Receiver reconnects automatically, renegotiates offer/answer/ICE, resumes streaming (latency readout returned to ~93 ms). Verified live via CDP offline mode. |
| 3 | PC app restart mid-session | **PASS** (by design) | Token is memory-only and regenerated per server start (documented security posture, `security.md` §2.1: "no token files"). Receiver retries, gets close 4002, and shows **"Pairing failed — The server restarted. Scan the QR code again to reconnect."** (new copy, verified live). **Decision: re-pair required after restart; documented, not fixed.** |
| 4 | Stale-session reaping | **PASS** | Server pings every 15 s; a session that stops ponging is closed with code 4003 "session timeout" after 30 s. Covered by integration test `ws_stale_session_closed_with_4003`; heartbeat keep-alive covered by `ws_heartbeat_keeps_alive_client_connected`. |
| 5 | Device change during active session | **PASS** (automated) | Server polls the default output device id every ~2 s; on change it notifies the receiver (`{"type":"device_changed"}`) and rebuilds the capture stream on the new device. Receiver shows an attention state and re-runs the connect flow. Covered by integration tests `device_changed_notifies_active_receiver` / `device_changed_without_receiver_is_noop`. **Live device swap not automatable on this machine (no built-in PowerShell default-device switcher) — manual scenario 8.** |
| 6 | Desktop status on device loss | **PASS** | Desktop dashboard shows `Reconnecting` for a 10 s grace period when a previously-connected device disappears, then falls back to `Ready`. Verified live (receiver tab closed). |
| 7 | Pairing failures (4001/4002) | **PASS** | Missing token → needs-token view; wrong token → "Pairing failed — wrong token" with manual Try again, no auto-retry. Verified live (Phase 5d + Phase 6). |

## Manual scenarios (real phone)

| # | Scenario | Result | Notes / decision |
|---|----------|--------|------------------|
| 8 | Default-output device swap during an active session | pending | Swap the Windows default playback device while streaming to a phone. Expect: receiver shows "Audio device changed on the computer" and resumes streaming. |
| 9 | Phone background / lock screen | pending | Background the receiver tab mid-stream (iOS Safari). Expect: audio continues (verified behavior in `research/safari-web-audio.md`); on return, `visibilitychange` triggers an immediate reconnect if the connection died. |
| 10 | Sleep/wake (PC and phone) | pending | Wake both devices mid-session. Expect: receiver reconnects via backoff once the network is back. |
| 11 | Long session (>1 h) | pending | Soak test. Drift is accepted by design (no sender compensation, `architecture/audio-pipeline.md`); verify no audible drift or memory growth. |

## Not testable locally — decisions

| Scenario | Decision |
|----------|----------|
| Packet-loss simulation (constrained Wi-Fi / router shaping) | **Documented, not fixed.** No traffic-shaping tooling on the dev machine. Stable mode already enables Opus inband FEC + 10% packet-loss concealment; low-latency mode trades FEC for latency by design. A router-side shaping test is a manual follow-up. |
| Long-session drift measurement | **Documented.** The no-sender-compensation decision is already validated in `architecture/audio-pipeline.md`; a >1 h soak is manual scenario 11. |

## Protocol changes in Phase 6

- Server → client: `{"type":"device_changed"}` (capture device switched).
- Close code **4003** "session timeout" (stale session reaped by heartbeat).
- Receiver: auto-reconnect with exponential backoff (1s→15s cap, retry forever) on
  any close except 4001/4002; `visibilitychange` skips the backoff wait;
  12 s negotiation timeout falls back to the error state with Try again.
- Desktop: `Reconnecting` status derived from real poll data (10 s grace).