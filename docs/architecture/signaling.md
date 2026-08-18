# Signaling (WebSocket Control Plane)

Status: **Not yet tested** (protocol specified here; to be exercised in Phase 3).
Related: `../research/safari-web-audio.md`, `../research/webrtc.md`, `networking.md`, `security.md`,
`overview.md`, `../decisions/ADR-002-webrtc-transport.md`.

## 1. Role

WebSockets carry only control traffic - never audio. Per ADR-002, WebRTC (Opus over RTP) is the only
audio transport; the `/ws` channel handles pairing, SDP/ICE exchange, state, and diagnostics. The
socket lives on the same TCP port as the static files (`networking.md`).

All messages are JSON objects with a `type` field. Errors carry a `message` string that is
**human-readable** and shown verbatim in the UI (for example: `"This session code is no longer valid.
Open the current QR code from the desktop app."`) - never a stack trace or raw protocol dump.

## 2. Messages

### Client to server

| type | purpose | payload |
|---|---|---|
| `hello` | identify on connect | `token`; `deviceInfo` (`ua`, `platform`, optional `screenSize`) for diagnostics and offer-direction choice |
| `offer` | client-initiated SDP offer | `sdp` |
| `answer` | answer to a server-initiated offer | `sdp` |
| `ice` | ICE candidate | `candidate` |
| `state` | client-side status | `state` in `playing` / `stopped` / `error` (with `message`) |
| `bye` | graceful disconnect | - |

### Server to client

| type | purpose | payload |
|---|---|---|
| `welcome` | session established | `token` (echoed), `pcName`, `state`, `addresses` (current URLs, for users who arrived via a stale link) |
| `offer` | server-initiated offer (PC-as-offerer) | `sdp` |
| `answer` | answer to a client offer | `sdp` |
| `ice` | ICE candidate | `candidate` |
| `state` | server-side status | `state` in `playing` / `stopped` / `error` + `message` |
| `error` | protocol or session error | `message` (human-readable), optional stable `code` |

`welcome` carries the **PC name** so the phone can confirm it is talking to the right machine; the
receiver page shows it under the Connect button (the ADR-003 consequence: graceful "wrong/stale URL"
guidance).

## 3. Session lifecycle

```
pair -> negotiate -> connected -> streaming -> disconnect
```

1. **Pair.** The desktop app embeds a session token in the receiver URL and QR at display time
   (`security.md`). The phone opens `/receiver?token=...`; on Connect it opens the WebSocket and sends
   `hello`.
2. **Negotiate.** The server validates the token (before any SDP/ICE or state change). Then SDP/ICE
   exchange runs: trickled candidates flow until gathering completes on both sides.
3. **Connected.** `connected` is reached once a usable candidate pair exists; the server starts sending
   audio.
4. **Streaming.** The receiver plays via the `<audio>` element; periodic `state` updates and
   diagnostics travel over the same socket.
5. **Disconnect.** Either side sends `bye` or the connection drops; the server tears down the session
   and releases the token.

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
- On a new pairing (new QR) the old token is invalidated; reconnecting with a stale token produces a
  clear error telling the user to scan the current QR (`security.md`).
- A signaling drop must **not** stop audio that is already flowing - media is independent UDP - so the
  receiver keeps playing and the UI shows "control connection lost, reconnecting..." (**Not yet
  tested** - Phase 6).

## 6. Offer directions

- **Safari-as-offerer (preferred):** the phone's `RTCPeerConnection` creates the offer (server
  transceiver `sendonly`, client `receiveonly`), sent via `offer`; the server answers. Community
  reports indicate Safari receive-only is most reliable when Safari initiates (**Verified** as
  reported, 2024; **Not yet tested** on iOS 26).
- **PC-as-offerer:** the server creates the offer; the phone answers.
- Both are implemented because reliability can depend on who offers; the Phase 3 spike decides the
  default, and `hello` device info informs the choice where it helps (`../research/safari-web-audio.md`).

## 7. Errors

Errors are JSON with `type: "error"`, a human-readable `message`, and an optional stable `code` for
programmatic handling. Non-exhaustive taxonomy:

| code | meaning | guidance shown |
|---|---|---|
| `invalid_token` | token missing, wrong, or expired | "Re-scan the current QR code from the desktop app." |
| `pairing_expired` | session ended | Re-pair via a fresh QR. |
| `offer_timeout` / `ice_timeout` | negotiation did not finish in time | Retry Connect. |
| `device_changed` | capture restarted (`audio-pipeline.md`) | Expect a brief gap; audio resumes automatically. |
| `autoplay_blocked` | receiver-side state | Tap Connect again (user gesture required). |

The desktop and phone UIs render `message` verbatim and never show raw protocol details.
