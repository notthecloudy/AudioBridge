# Network Protocol

Status: **Tested** end to end on Windows + Chromium receiver (Playwright live session, 2026-08-19);
receiver-reported latency and stats flow back over the WebSocket and appear in `/api/status`.
Related: `../architecture/networking.md` (topology/firewall), `../architecture/signaling.md`,
`../architecture/security.md`, `../decisions/ADR-002-webrtc-transport.md`, `audio-engine.md`.

## 1. Two channels over one port

A single TCP listener (default port 8765) serves both planes:

| Plane | Transport | Endpoint |
|---|---|---|
| Audio media | WebRTC **RTP/RTCP over UDP** (ICE host candidates only) | negotiated by the peer connection |
| Control / signaling / stats | **WebSocket** | `/ws` |
| HTTP (UI + JSON API) | plain HTTP/1.1 | `/`, `/receiver`, `/api/*`, `/qr` |

Audio flows as WebRTC **media** — a sendonly Opus track written via
`track.sample_writer(ssrc, 111).write_sample(...)`, payload type 111, `stereo:1`, `ptime` per mode
(`audio-engine.md` §4). There is **no data channel**; all non-media traffic uses the WebSocket.

## 2. WebSocket control channel

- URL: `ws://<host>:<port>/ws?token=<token>`.
- **Token auth**: the token must match the server's pairing token; a missing token closes with
  code 4001, a wrong token with 4002 (Tested, `../testing/reliability-matrix.md`).
- **Origin check**: a mismatched `Origin` header is rejected with plain HTTP 403 before upgrade
  (CSWSH protection). A missing origin is allowed for non-browser clients.
- **Session guard**: at most one active receiver; a second receiver is refused.
- Close codes: 4001 missing token, 4002 wrong token, 4003 session timeout (server killed a dead
  session).

## 3. Pairing and control API

- **Pairing token**: generated at startup, embedded in the pairing URL and the `/qr` SVG. The
  receiver page is loaded from `http://<lan-ip>:<port>/?token=...` (any host); the desktop dashboard
  runs at `http://127.0.0.1:<port>/` (loopback, no token).
- `/qr` is **loopback-only** (403 for non-loopback clients) and encodes the pairing URL in an SVG
  `<title>` so tests can assert it.
- Loopback-only JSON API (403 otherwise):
  - `GET /api/status` — full status: token, pairing URL, audio, stats, connected device, settings,
    and the `latency_breakdown` object.
  - `POST /api/settings` — set `mode` (`stable` / `low_latency` / `ultra`) or the legacy
    `low_latency` bool (mode wins), and/or `launch_at_startup`.
  - `POST /api/disconnect` — tear down the active receiver.
  - `POST /api/volume` — set receiver volume.
  - `GET /api/state` — public (token-free) status polled by the receiver page every second.

## 4. Receiver-to-server measurement messages

- **`latency_report`** (receiver → server, once per second): `{ network_ms, jitter_buffer_ms,
  packet_loss_percent }`. `network_ms` = RTT/2 from the ICE candidate pair; `jitter_buffer_ms` =
  WebRTC `jitterBufferDelay / jitterBufferEmittedCount`; `packet_loss_percent` = packet loss from
  `packetsLost`/`packetsReceived`. Any value can be `null` until the browser reports it (Tested).
- **`latency`** (receiver → server, legacy): `{ ms }` — the receiver's end-to-end estimate,
  displayed in the UI.
- Server stores these into `state.network_ms`, `state.jitter_buffer_ms`, `state.packet_loss_percent`,
  exposed via `/api/status` and the `latency_breakdown`.

## 5. `latency_breakdown` (9 stages)

`/api/status` → `latency_breakdown` (all values ms, `null` = Not measured):

| Stage | Source | Measured |
|---|---|---|
| `capture_ms` | server, cpal stream timestamps (`audio-engine.md` §3) | Tested: 14.9-16.2 ms |
| `processing_ms` | server, encode-task loop timing | Tested: 0.2-1.6 ms |
| `encoding_ms` | server, `encoder.encode()` duration | Tested: 0.08-1.5 ms |
| `network_ms` | receiver RTT/2 report | Tested: ~0.0005 ms (loopback) |
| `jitter_buffer_ms` | receiver jitter report | Tested: ~0.03 ms |
| `webrtc_receive_ms` | — | **Not measured** (null) |
| `audio_output_ms` | — | **Not measured** (null) |
| `receiver_ms` | — | **Not measured** (null) |
| `total_ms` | — | **Not measured** (null) |

Policy: only stages with a real measurement are populated; everything else stays `null` — never
fabricated (`diagnostics.md`).

## 6. Packet loss vs audio dropouts — two different counters

| Metric | Meaning | Source |
|---|---|---|
| `packet_loss_percent` | RTP packets lost on the WebRTC path, as reported by the browser (`packetsLost` / `packetsReceived`) | receiver → `latency_report` |
| `audio dropouts` | server-side capture stream errors (WASAPI `Xrun`, device invalidated, etc.) | server `state.stats.dropouts` |
| `queue drops` | chunks dropped because the encode channel was full | server `state.dropped` |

A dropout is a server capture-stream problem; packet loss is a network problem. Both are reported
independently and neither is derived from the other (Tested).
