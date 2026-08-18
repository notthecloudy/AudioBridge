# Signaling (WebSocket Control Plane)

Status: **Tested** (Phase 4: pairing token in URL query, close codes 4001/4002, origin validation);
parts describing `welcome`/`bye`/server-initiated offers remain **Not yet tested** (future phases).
Related: `../research/safari-web-audio.md`, `../research/webrtc.md`, `networking.md`, `security.md`,
`overview.md`, `../decisions/ADR-002-webrtc-transport.md`.

## 1. Role

WebSockets carry only control traffic - never audio. Per ADR-002, WebRTC (Opus over RTP) is the only
audio transport; the `/ws` channel handles pairing, SDP/ICE exchange, state, and diagnostics. The
socket lives on the same TCP port as the static files (`networking.md`).

Pairing is done by the **pairing token in the URL query string**: the receiver page opens
`ws://<host>/ws?token=XXX` (`security.md`). The token is validated on connect, before any message is
sent; a missing or wrong token closes the socket with code 4001/4002 (section 7).

All messages are JSON objects with a `type` field. Errors carry a `message` string that is
**human-readable** and shown verbatim in the UI - never a stack trace or raw protocol dump.

## 2. Messages

### Client to server

| type | purpose | payload |
|---|---|---|
| `offer` | client-initiated SDP offer | `sdp` |
| `ice` | ICE candidate | `candidate` |
| `identify` | announce the receiver device name | `device` (e.g. "iPhone", "Windows") |
| `latency` | report measured end-to-end latency | `ms` (from receiver `getStats`, ~1 s cadence) |

### Server to client

| type | purpose | payload |
|---|---|---|
| `hello` | session established | `ptime` (20 stable / 10 low-latency), `mode` (`stable` / `low_latency`), `buffer_ms` |
| `answer` | answer to a client offer | `sdp` |
| `ice` | ICE candidate | `candidate` |
| `state` | server-side status | `state` in `playing` / `stopped` / `error` + `message` |
| `stats` | periodic capture stats | capture counters (frames, rms, peak, dropouts, dropped) |
| `error` | protocol or session error | `message` (human-readable), optional stable `code` |
| `volume` | desktop-initiated volume change | `value` (0..1) |
| `disconnect` | desktop-initiated disconnect | - |
| `device_changed` | capture device switched on the PC | - |

Implemented today: the client sends `offer`, `ice`, `identify`, and `latency`; the server sends
`hello`, `answer`, `ice`, `state`, `stats`, `error`, `volume`, `disconnect`, and `device_changed`.
`welcome`, `bye`, server-initiated `offer`, and client `state` are **Not yet tested** (future
phases).

`welcome` carries the **PC name** so the phone can confirm it is talking to the right machine; the
receiver page shows it under the Connect button (the ADR-003 consequence: graceful "wrong/stale URL"
guidance).

## 3. Session lifecycle

```
pair -> negotiate -> connected -> streaming -> disconnect
```

1. **Pair.** The server generates a pairing token at startup and embeds it in the receiver URL and QR
   (`security.md`). The phone opens `http://<lan-ip>:8765/?token=...`; on Connect it opens the
   WebSocket at `ws://<host>/ws?token=...`.
2. **Negotiate.** The server validates the token (before any hello/SDP/ICE or state change). Then SDP/ICE
   exchange runs: trickled candidates flow until gathering completes on both sides.
3. **Connected.** `connected` is reached once a usable candidate pair exists; the server starts sending
   audio.
4. **Streaming.** The receiver plays via the `<audio>` element; periodic `state` updates and
   diagnostics travel over the same socket.
5. **Disconnect.** Either side closes the socket or the connection drops; the server tears down the
   session. The token is not released per session - it stays valid until the server restarts (no
   rotation yet, `security.md`).

State is server-authoritative for the media path: the server's `state` is the single source of truth
for `playing` / `stopped` / `error`. The client's `state` reports what the receiver itself observed
(for example `autoplay_blocked`).

## 4. Timeouts

| timer | value | behavior |
|---|---|---|
| connect | ~10 s | `hello` / token validation must complete within the window or the server closes the socket |
| ICE timeout | ~10-15 s | no usable candidate pair in time -> session torn down with a human-readable error |
| heartbeat | ~5 s | client pings; two missed -> server marks the session stale |
| stale-session cleanup | ~30 s | sessions with no heartbeat and no active media are reaped (frees the token for a new pairing) |

All timers are relative to message receipt on each side; no clock synchronization is required.

## 5. Reconnection

- The client reconnects to `/ws` **with the same token**. The server then either:
  - **resumes** the session if it is still alive (no renegotiation; audio may have briefly glitched),
    or
  - **renegotiates** if media state was torn down: fresh `hello`, `welcome`, then a new
    offer/answer.
- The token is generated at server start and does **not rotate per pairing yet**; a server restart
  issues a new token and invalidates the old one. Reconnecting with a stale token produces a clear
  error telling the user to scan the current QR (`security.md`). Per-pairing rotation is **future
  work**.
- **Implemented (Phase 6):** the receiver auto-reconnects with exponential backoff
  (1 s → 15 s cap, retry forever) on any close except 4001/4002; `visibilitychange` skips the
  backoff wait; a 12 s negotiation timeout falls back to the error state with Try again. The
  server pings every 15 s and closes sessions that stop ponging with code **4003** "session
  timeout" (stale-session reaping). A server restart mid-session therefore ends in 4002 with the
  guidance "The server restarted. Scan the QR code again to reconnect." (re-pair required by
  design, `security.md` §2.1).
- A signaling drop must **not** stop audio that is already flowing - media is independent UDP - so the
  receiver keeps playing and the UI shows "control connection lost, reconnecting..." (**Tested** -
  Phase 6, `../testing/reliability-matrix.md`).

## 6. Offer directions

- **Safari-as-offerer (preferred):** the phone's `RTCPeerConnection` creates the offer (server
  transceiver `sendonly`, client `receiveonly`), sent via `offer`; the server answers. Community
  reports indicate Safari receive-only is most reliable when Safari initiates (**Verified** as
  reported, 2024; **Not yet tested** on iOS 26).
- **PC-as-offerer:** the server creates the offer; the phone answers.
- Both are implemented because reliability can depend on who offers; the Phase 3 spike decides the
  default, and `hello` device info informs the choice where it helps (`../research/safari-web-audio.md`).

## 7. Errors

Pairing failures happen before any message is sent: the server closes the WebSocket with a dedicated
close code instead of an `error` message.

| close code | meaning | guidance shown |
|---|---|---|
| 4001 | token missing from `?token=` | "This page needs a pairing token. Scan the QR code in AudioBridge or open the full URL it shows." |
| 4002 | token wrong | "Pairing failed" with detail "wrong token" — or, if the receiver was previously connected, "The server restarted. Scan the QR code again to reconnect." |
| 4003 | session timeout (no heartbeat) | treated as a dead connection: auto-reconnect |

The receiver page shows `Pairing failed: <reason>` for 4001/4002 and does not auto-retry; the user
can tap Try again. Any other close (including 4003) triggers the auto-reconnect flow (§5).

Errors after pairing are JSON with `type: "error"`, a human-readable `message`, and an optional
stable `code` for programmatic handling. Non-exhaustive taxonomy:

| code | meaning | guidance shown |
|---|---|---|
| `invalid_token` | token missing, wrong, or expired | handled by close codes 4001/4002 before any message |
| `pairing_expired` | session ended | Re-pair via a fresh QR. |
| `offer_timeout` / `ice_timeout` | negotiation did not finish in time | Retry Connect. |
| `device_changed` | capture restarted (`audio-pipeline.md`) | Expect a brief gap; audio resumes automatically. |
| `autoplay_blocked` | receiver-side state | Tap Connect again (user gesture required). |

The desktop and phone UIs render `message` verbatim and never show raw protocol details.
