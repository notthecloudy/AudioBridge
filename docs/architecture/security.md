# Security

Status: **Not yet tested** (mechanisms specified here are Phase 3/4 work); threat-relevant research
facts are **Verified** (`../research/safari-web-audio.md`, `../research/local-network-discovery.md`).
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

### 2.1 Pairing code + session token

- At display time the desktop app generates a **session token** and embeds it in the receiver URL and
  QR code (ADR-003; `../research/local-network-discovery.md`). Scanning the QR *is* the pairing step -
  zero typing, and the token is never transmitted separately from the flow.
- The token is **validated on WebSocket connect** before any SDP/ICE exchange or state change
  (`signaling.md`). A wrong or expired token gets a human-readable rejection.
- Tokens are single-session and rotated per pairing; a new QR invalidates the old token.
- Trade-off: the token travels in a URL over plain HTTP. On a LAN this is comparable to a printed
  passphrase: it defends against casual interception and against anyone who does not know the current
  URL, but not against an active on-path attacker. That is accepted because the media itself is
  encrypted end to end (section 2.4).

### 2.2 Origin-header allowlist

- The WebSocket endpoint checks the `Origin` header against an allowlist: the host's own origins on the
  serving port (any LAN IP the app binds) plus `localhost`. Cross-origin connections from other web
  pages are rejected.
- Rationale: an attacker cannot read the token from the QR, but a malicious web page on the phone
  could otherwise open a WebSocket connection from a browser context. Origin checking is the standard
  cross-site WebSocket hijacking mitigation.
- Caveat: `Origin` is advisory and spoofable by non-browser clients. It complements, not replaces, the
  token.

### 2.3 Bind to LAN interfaces

- The listener binds to the enumerated LAN interfaces (plus `localhost`), **not** `0.0.0.0` on every
  adapter (`networking.md`). This keeps the service off public and guest networks unless the user
  explicitly widens it.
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
  party. This is stated in the README and on the desktop UI ("Audio never leaves your network").
- Session data (token, SDP, ICE) lives in memory only, is scoped to the session, and is dropped on
  disconnect.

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
