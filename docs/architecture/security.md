# Security

Status: **Tested** (Phase 4: pairing token in URL query, loopback-only QR, origin allowlist);
threat-relevant research facts are **Verified** (`../research/safari-web-audio.md`,
`../research/local-network-discovery.md`).
Related: `networking.md`, `signaling.md`, `overview.md`, `../decisions/ADR-003-device-discovery.md`.

## 1. Threat model - the LAN is not trusted

AudioBridge assumes the local network is shared and not trustworthy:

- Any device on the LAN can scan for open ports, reach the HTTP server, or attempt the WebSocket
  endpoint.
- Wi-Fi is the common medium; a compromised device on the network could sniff or inject.
- The phone itself could be lost, borrowed, or used by someone else.
- There is **no authentication infrastructure** (no accounts, no PKI) and none is planned - the
  product is LAN-only by design.

What is protected: the **audio session** (nobody else should be able to join, start, or observe it)
and the **PC's control surface** (nobody should be able to reconfigure capture or trigger behavior on
the host).

## 2. Protections

### 2.1 Pairing token

- At server start the desktop app generates a 10-character alphanumeric **pairing token** and embeds
  it in the receiver URL and QR code (ADR-003; `../research/local-network-discovery.md`). Scanning the
  QR *is* the pairing step - zero typing, and the token is never transmitted separately from the flow.
- The token travels in the URL query string: `http://<lan-ip>:8765/?token=XXX` (receiver page) and
  `ws://<host>/ws?token=XXX` (WebSocket). The server prints the pairing URL at startup and serves the
  same URL as a QR code at `GET /qr` (loopback-only, section 2.3).
- The token is **validated on WebSocket connect** before any hello/SDP/ICE exchange or state change
  (`signaling.md`), using a constant-time comparison (`subtle`). A missing token closes the socket
  with code **4001** ("missing pairing token"); a wrong token closes with code **4002** ("invalid
  pairing token").
- The token is generated once at server start and stays valid for the server's lifetime. **Rotation
  per pairing is future work** - today a server restart issues a new token and invalidates the old
  one.
- Trade-off: the token travels in a URL over plain HTTP. On a LAN this is comparable to a printed
  passphrase: it defends against casual interception and against anyone who does not know the current
  URL, but not against an active on-path attacker. That is accepted because the media itself is
  encrypted end to end (section 2.4).

### 2.2 Origin-header allowlist

- The WebSocket endpoint checks the `Origin` header against an allowlist **before upgrading**: the
  origin's host must match the request `Host` header, or be `localhost` / `127.0.0.1` / `::1`.
  Missing `Origin` (curl, native clients) is allowed. Cross-origin connections from other web pages
  are rejected with HTTP 403 before the upgrade.
- Rationale: an attacker cannot read the token from the QR, but a malicious web page on the phone
  could otherwise open a WebSocket connection from a browser context. Origin checking is the standard
  cross-site WebSocket hijacking (CSWSH) mitigation.
- Caveat: `Origin` is advisory and spoofable by non-browser clients. It complements, not replaces, the
  token.

### 2.3 Bind to LAN interfaces

- The listener binds to `0.0.0.0` (all interfaces) so the phone can reach it on the LAN
  (`networking.md`). The **QR endpoint is loopback-only**: `GET /qr` answers only connections whose
  peer address is loopback (`127.0.0.1` / `::1`) and returns 403 otherwise, so the token is never
  handed out to other LAN devices over plain HTTP.
- The **control API is loopback-only** (Phase 5): `/api/status`, `/api/settings`, `/api/disconnect`,
  and `/api/volume` answer only loopback peers (403 otherwise), so no LAN device can read the token,
  change settings, or disconnect a session. `/api/state` is the single public endpoint and deliberately
  omits the token, pairing URL, and settings.
- Firewall: inbound TCP+UDP allowed only for the app's program path, scoped to the **private profile**
  (`networking.md`). Public/guest profiles stay blocked by default.

### 2.4 Media encryption - DTLS-SRTP

- WebRTC's DTLS-SRTP encrypts the audio payload end to end (browser to PC) and is a **mandatory** part
  of the stack - there is no plaintext mode to disable. Even though signaling and the receiver page
  ride plain HTTP, the audio stream itself is encrypted between the two endpoints (**Verified**,
  `../research/webrtc.md`).
- This is the primary privacy property for the audio: an on-LAN sniffer sees RTP but not the program's
  sound.

### 2.5 No cloud, no telemetry, no persistence

- **No cloud/telemetry:** the binary makes no outbound connections at all by design. Nothing phones
  home, no usage stats, no update pings, no analytics.
- **Audio stays on the LAN (privacy statement):** captured system audio is encoded and sent only to
  the connected receiver. It is never written to disk, never uploaded, and never exposed to a third
  party. A user-facing privacy statement ("audio never leaves your network") is planned for the README
  and desktop UI (roadmap).
- Session data (SDP, ICE) lives in memory only, is scoped to the session, and is dropped on
  disconnect. The pairing token also lives in memory only and is regenerated on every server start.

## 3. Firewall rule rationale

Mechanics are in `networking.md`. Security rationale: an inbound allow rule is required for the product
to work at all (the phone must reach TCP 8765 and the WebRTC UDP sockets), and the *shape* of the rule
minimizes the blast radius:

- program-scoped, not port-scoped: closed whenever the app is closed;
- private profile only: public Wi-Fi and guest networks remain locked down.

## 4. Explicit non-goals

- **No cloud authentication.** No accounts, passwords, or cloud identity. Pairing is the token in the
  URL; there is no IAM story and none is wanted for a LAN appliance.
- **No HTTPS on the control plane.** Signaling is plain HTTP; the media is protected by WebRTC's
  mandatory DTLS-SRTP. Serving TLS from the PC would mean certificate management on every device and
  solves a problem the token already addresses at this threat level. If this changes, it is a product
  decision, not a pipeline detail.
- **No persistence of secrets.** No stored credentials, no keychains, no token files.
- **No OS hardening.** The app does not attempt to sandbox itself or defend the rest of the Windows
  session; the threat model is limited to the LAN-facing surface.
- **No anti-tamper / DRM.** Protecting copyrighted content is out of scope; loopback already excludes
  DRM-protected streams (`../research/windows-audio.md`).

## 5. Residual risks

These are **Assumed** acceptable for a consumer LAN product and re-examined as phases complete:

- An active on-path attacker on the LAN could attempt to proxy or replace served content (would
  require a compromised device on the same network).
- Token sniffing on a hostile Wi-Fi medium (mitigated by DTLS-SRTP protecting the actual audio).
- A malicious local user on the PC itself is out of scope - same trust domain as the installer.
