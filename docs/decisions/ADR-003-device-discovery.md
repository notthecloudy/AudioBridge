# ADR-003: Device Discovery — QR Code + Manual URL (mDNS optional)

Status: **Accepted** (2026-08-18). Research: `../research/local-network-discovery.md`.

## Context

The phone must learn the PC's local URL. Safari has no LAN discovery API (W3C NSD never shipped;
mDNS/DNS-SD browsing is native-only), so discovery cannot be a dependency.

## Decision

- **Primary: QR code.** The desktop UI displays a QR encoding `http://<ip>:<port>/` (including the
  pairing token in the URL when pairing is active). iPhone camera → Safari → page opens → Connect.
- **Mandatory fallback: manual URL entry.** The desktop UI always shows the plain address with a
  copy button; the receiver page explains how to find the address if reached via a stale QR.
- **Enhancement (Phase 4, non-blocking):** advertise `audiobridge.local` via mDNS when a responder is
  available; show it in the UI only after verified on real Windows setups.
- **No dependency on discovery for a working product.** Every flow ends at the same receiver URL.
- The receiver URL may embed a session token (see `../architecture/security.md`); the QR is generated
  at display time so scanning remains zero-typing.

## Rationale

- Verified: no web-accessible discovery mechanism on iOS Safari; QR + manual entry are the only
  reliable paths; iPhone camera natively opens QR URLs.
- Keeping discovery optional preserves the core promise: launch → scan/type → connect.

## Consequences

- The desktop app must enumerate local IPs and pick a sensible default address (primary Wi-Fi/Ethernet).
- Receiver page must handle "wrong/stale URL" gracefully (show the current PC name/address guidance).
- mDNS advertisement, if added, must degrade silently when unavailable.
