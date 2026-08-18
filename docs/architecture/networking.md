# Networking

Status: **Not yet tested** (port/interface specifics are implementation); topology and constraints
**Verified** via research (`../research/safari-web-audio.md`,
`../research/local-network-discovery.md`).
Related: `overview.md`, `signaling.md`, `security.md`, `audio-pipeline.md`,
`../decisions/ADR-002-webrtc-transport.md`, `../decisions/ADR-003-device-discovery.md`.

## 1. Topology - phone and PC, and nothing else

- The phone and the PC are on the same LAN. The only two parties are the phone (Safari) and the PC
  (the AudioBridge binary).
- **No internet is involved at any point:** no cloud signaling, no STUN/TURN, no public-IP traversal,
  no telemetry. All traffic stays on the local network (`security.md`).
- Consequences:
  - There is no NAT boundary between the two hosts, so NAT traversal is unnecessary by construction.
  - LAN-only operation means the app must fail *gracefully and clearly* when the phone is elsewhere
    (e.g., on cellular): the receiver page should explain the situation instead of hanging
    (**Not yet tested** - Phase 6).
  - Because SDP/ICE exchange happens over the same local socket, there is no dependency on external
    connectivity for signaling either.

## 2. One TCP port serves everything

- The binary listens on a **single TCP port, default 8765** (`--port` overridable), serving two
  things over one socket:
  - **HTTP static files** - the embedded Next.js export with SPA fallback via tower-http `ServeDir`;
    the phone loads `/receiver` from `http://<ip>:8765`.
  - **WebSocket signaling** at **`/ws`** - pairing, SDP/ICE, state, heartbeats (`signaling.md`).
- Sharing one port keeps the firewall story simple (one TCP rule) and matches the single-process
  design.
- **Plain HTTP is intentional and fine** (**Verified**, `safari-web-audio.md`): WebRTC media works
  from insecure origins, and the receiver uses no secure-context-only APIs (`setSinkId`,
  `enumerateDevices`, `MediaRecorder` are all unnecessary for receive-only audio).
- LAN IPs are not routable from the internet by construction; the pairing token additionally protects
  the control plane (`security.md`).

## 3. WebRTC media over UDP

- Media (RTP/RTCP) flows over **ephemeral UDP** negotiated by ICE, with **host candidates only**:
  the only two hosts are on the same subnet, and host-only ICE works there without STUN or TURN
  (**Verified**, `safari-web-audio.md`).
- **No TURN, no STUN, no relay.** A relay candidate appearing in a session is a bug, not a feature.
- **mDNS ICE obfuscation is expected and fine.** Safari hides its own address in SDP as a `*.local`
  name and resolves it over multicast mDNS (**Verified**). It is a privacy feature, not discovery -
  AudioBridge never relies on it to find hosts (`../research/local-network-discovery.md`).
- RTX + NACK cover Wi-Fi loss (`../research/webrtc.md`); the SDP advertises Opus `stereo:1` and
  `fec_enabled:1` (`audio-pipeline.md`).

## 4. Local IP enumeration and default-address selection

- The host enumerates non-loopback interfaces at startup (**Verified** trivial via socket bind /
  adapter enumeration, `local-network-discovery.md`).
- All reachable addresses are shown in the desktop UI; one is selected as the **default**:
  - Preference: the primary Wi-Fi or Ethernet interface that is up, has a private IPv4 address, and is
    not a virtual adapter (VM/Docker/VPN) (**Assumed** sensible heuristics, refined in Phase 4 when
    real multi-adapter setups are tested).
  - IPv4 is preferred for v1 (typed URLs without bracket escaping); IPv6 is **Not yet tested** and out
    of scope unless a Phase 4/6 tester needs it.
- The QR code encodes `http://<default-ip>:<port>/` including the pairing token, generated at display
  time (ADR-003, `security.md`). Manual entry of the same address is always available.

## 5. Firewall implications

- Windows Firewall will block an inbound TCP listener - and the WebRTC UDP sockets - on first run,
  which prevents the phone from loading anything. AudioBridge must add an inbound allow rule.
- **Implemented (Phase 7, netsh):**
  - `netsh advfirewall firewall add rule name="AudioBridge" dir=in action=allow
    program="<path to exe>" profile=private`
  - Scoped to the **private profile** and the **program path**, not a raw port.
  - **Rationale:** the app needs inbound TCP/UDP only for local streaming. Scoping to the private
    profile keeps the rule off public/guest networks; scoping to the program path (not
    `localport=8765`) means the rule travels with the app, survives port changes, and is closed when
    the app is not running.
  - The rule is added automatically at first run (self-elevated UAC prompt, best-effort) and via the
    `--install-firewall` / `--remove-firewall` flags; `scripts/install.ps1` runs `--install-firewall`
    during install and the generated `uninstall.ps1` runs `--remove-firewall`. `AUDIOBRIDGE_SKIP_FIREWALL=1`
    disables the first-run check for automated runs. README explains the UAC prompt.
- Trade-off considered: a raw-port rule (`localport=8765, protocol=TCP`). Rejected because it opens
  the port even when AudioBridge is closed and breaks if the user changes the port.
- If elevation is declined, the app should detect "phone cannot connect" and point at the firewall
  explicitly (**Not yet tested** - Phase 7).
