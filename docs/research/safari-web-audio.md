# Research: Safari WebRTC / Web Audio on iOS (Aug 2026)

Status: **Verified** (WebKit/Apple docs + bug trackers, Aug 2026)
Related: `../decisions/ADR-002-webrtc-transport.md`, `../architecture/networking.md`

Version context: current stable **iOS 26 / Safari 26.6** (2026-07-27). iOS 18 still maintained (18.7.x);
iOS 17 EOL (Nov 2024). The receiver page is served over plain **HTTP** from the PC — fine for WebRTC.
Secure-context-only APIs (`setSinkId`, `enumerateDevices`, `MediaRecorder`) won't work over HTTP — we do
not need them for receive-only audio.

## Verified facts

1. **Receive-only WebRTC works with no permission.** `RTCPeerConnection` + `addTransceiver('audio',
   {direction:'receiveonly'})` is fully supported; receiving requires no `getUserMedia`, no mic
   permission prompt, no camera. (WebKit WebRTC autoplay rules; community confirmation 2024.)
2. **Play via an `<audio>` element, not AudioContext.** `audio.srcObject = stream` plays remote WebRTC
   audio directly. AudioContext is only needed for gain/analysis and adds a 48k→44.1k resample on iOS
   (historically buggy/distorting). The `<audio>` element is lower latency.
3. **Autoplay policy: a user gesture is required.** MediaStream audio starts only after a gesture
   (or if the page is already capturing/playing). AudioBridge must gate playback behind an explicit
   "Connect" tap. `AudioContext.resume()` inside the gesture fixes a suspended context.
4. **Backgrounding/lock reality:**
   - Audio routed through **AudioContext suspends the moment Safari backgrounds or the phone locks** —
     playback stops; `resume()` may fail. `navigator.audioSession.type='playback'` does NOT prevent this.
   - Audio played via an **`<audio>`/`<video>` element continues in the background and on the lock
     screen** (iOS 14.5+ "WebRTC background streaming", treated as normal media playback).
   - **Conclusion:** the receiver MUST use a single `<audio>` element created before backgrounding.
5. **No LAN device-discovery API exists in Safari.** No Network Service Discovery API shipped; mDNS/DNS-SD
   browsing is native-app-only (`NSNetService`/`DNSServiceRef` + `NSLocalNetworkUsageDescription`).
   WebRTC mDNS ICE-candidate obfuscation is a *privacy* feature (browser hides its own IP as
   `*.local` in SDP), not discovery. **QR code + manual URL entry is the only reliable flow.**
6. **LAN host-only ICE works without TURN.** On the same subnet both peers' mDNS-obfuscated host
   candidates resolve via multicast mDNS; no STUN/TURN needed. No special permission for a web page to
   receive from a private-LAN IP.
7. **Stats:** `getStats()` works (Map-like report; `forEach`). Receive-only audio exposes `inbound-rtp`
   with `packetsReceived`, `bytesReceived`, `packetsLost`, `jitter`. RTT lives on the ICE
   `candidate-pair` (`currentRoundTripTime`). Safari implements roughly half the stats spec
   (156/310 vs Chrome 203) — do not rely on exotic stats.
8. **Interruption signals:** phone call/Siri drives AudioContext to a WebKit-specific `interrupted`
   state (`statechange` fires; returns to `running` after). `visibilitychange` fires on background,
   `pagehide` on navigation. No dedicated web interrupt event beyond these + element `pause`/`play`.

## Unverified / needs testing on iOS 26

- **Offerer vs answerer:** community reports suggest Safari receive-only is most reliable when Safari
  *initiates* the offer; Safari-as-answerer to a PC `sendonly` offer has occasionally needed the right
  transceiver direction. **Plan: test both signaling directions in Phase 3.** (kirsle.net, 2024)
- **`setSinkId`:** MDN lists support "Safari on iOS 18.4+", but LiveKit (Oct 2025) reports iOS output-device
  switching is unreliable ("works most reliably via system controls"). Do not build UI around it.
- **`audioLevel`/`totalAudioEnergy` on `inbound-rtp`:** historically not populated for remote streams on
  Safari. May be absent.
- **`jitterBufferDelay`/`totalPlayoutDelay`:** missing in iOS Safari per WebKit bug 212668; status on
  iOS 26 **unverified**. Fall back to RTT-based estimates; label honestly.
- **Exact AudioContext sample rate on iOS 26** (historically 44.1 kHz) — irrelevant if we use `<audio>`.
- **Media-element background playback regressions when switching src/track while backgrounded**
  (bugs 229688/261554): likely irrelevant for one continuous stream; untested on iOS 26.

## Design implications for AudioBridge

- Receive-only WebRTC, no permissions asked, HTTP serving is fine.
- Single `<audio>` element (created early, before backgrounding) + user-gesture Connect button.
- Volume via the element's `volume` property (no GainNode needed) — works and survives backgrounding.
- QR + manual URL; keep a fallback always.
- Stats-based latency estimate with explicit caveats (RTT/2 + ptime + calibrated constants).

## Sources

- WebKit *A Closer Look Into WebRTC* (autoplay rules): https://webkit.org/blog/7763/a-closer-look-into-webrtc/
- *New Video Policies for iOS*: https://webkit.org/blog/6784/new-video-policies-for-ios/
- WebKit bugs 154538 / 215314 (AudioContext resample/distortion; element vs context playback)
- WebKit bugs 231105 / 261554 (background audio: AudioContext suspended; media-element continues)
- Brave issue 4031 (confirms iOS 14.5+ WebRTC background streaming): https://github.com/brave/brave-ios/issues/4031
- Apple DNSService docs (discovery is native-only): https://developer.apple.com/documentation/dnssd
- kirsle.net *Journey to get WebRTC working well in Safari* (2024, community)
- webrtcHacks *Guide to Safari WebRTC* (stats gap 156/310)
- MDN `RTCStatsReport`, `BaseAudioContext.state`, `HTMLMediaElement.setSinkId`
- LiveKit components-js issue #1216 (iOS output-device switching unreliable)
