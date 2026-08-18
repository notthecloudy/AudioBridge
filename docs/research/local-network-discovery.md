# Research: Local-Network Device Discovery (Aug 2026)

Status: **Verified** (Apple docs, WebKit, W3C)
Related: `../decisions/ADR-003-device-discovery.md`, `../architecture/networking.md`

## Findings

1. **No discovery API exists in Safari.** The W3C Network Service Discovery API never shipped to Safari
   (or any major browser). mDNS/DNS-SD browsing from a web page is impossible:
   - `NSNetService` / `DNSServiceRef` are native-app-only (require `NSLocalNetworkUsageDescription`).
   - There is no `navigator`-level equivalent exposed to web content on iOS.
   - WebRTC's mDNS ICE-candidate obfuscation (`*.local` hostnames in SDP) is a **privacy** feature that
     hides the browser's own IP — it is NOT a discovery mechanism and cannot enumerate LAN hosts.

2. **The reliable flows are QR code and manual URL entry.**
   - The iPhone camera app natively scans QR codes containing URLs and offers to open them — zero friction.
   - Manual entry of `http://192.168.1.42:8765` always works as a fallback.
   - The QR code should encode the full receiver URL so scanning opens Safari directly.

3. **Optional enhancement — mDNS hostname for the PC.** The Windows app can advertise
   `audiobridge.local` (via a system mDNS responder, e.g. Windows 10+ built-in `dnssd`/Bonjour-style
   services or the `mdns-sd`/`libmdns` crate). Safari resolves `.local` names through the OS resolver.
   **Not verified** as reliable on all Windows setups (some require a third-party responder); treat as a
   convenience enhancement, never a dependency.

4. **Network enumeration of the PC's IPs is trivial on the host side** (bind sockets / enumerate
   adapters) — the host shows "connect here: http://ip:port" plus the QR code in the desktop UI.

5. **Phones may connect from any LAN the PC can reach.** Default device discovery scope = all non-loopback
   interfaces; show the most sensible address (primary Wi-Fi/Ethernet) and let the user copy/scan it.

## Recommendation (feeds ADR-003)

- **Primary:** QR code (encodes `http://<ip>:<port>/`), displayed in the desktop UI and copyable.
- **Fallback (mandatory):** manual URL entry on the phone; the desktop UI always shows the plain address.
- **Enhancement:** `audiobridge.local` mDNS advertisement if a responder is available; verify on real
  Windows setups before making it visible by default.
- **Pairing:** the pairing code/session token is embedded in the QR/URL by the desktop app at display
  time (see `../architecture/security.md`), so scanning still requires zero typing.

## Sources

- Apple DNSService docs: https://developer.apple.com/documentation/dnssd
- W3C Network Service Discovery API (never shipped to Safari)
- WebKit WebRTC mDNS obfuscation behavior (Safari/Chrome SDP `.local` candidates)
- Windows mDNS/DNS-SD service availability (Windows 10+ built-in mDNS via `dns-sd` tooling; third-party
  responders like Bonjour historically required for some setups) — mark as "Assumed, verify on target".

## Unverified

- Reliability of `.local` resolution in Safari from a Windows-advertised mDNS name (needs Phase 4 testing).
