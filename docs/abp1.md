# ABP/1 — AudioBridge Protocol, version 1

**Status:** implementable specification for the native iOS receiver. Normative keywords per RFC 2119.
**Transport:** UDP unicast, one Opus packet per datagram, no RTP, no fragmentation.
**Crypto:** HMAC-SHA256, HKDF-SHA256, AES-256-GCM (ring 0.17 / CryptoKit).
**Scope:** audio + session control. HTTP/WS remains the control plane (status, settings, volume, sources).

---

## 0. Constants

| Name | Value | Notes |
|---|---|---|
| `ABP_MAGIC` | `0xAB50` | first two bytes, big-endian |
| `ABP_VERSION` | `1` | header version |
| `HEADER_LEN` | `16` | bytes |
| `TAG_LEN` | `16` | AES-GCM tag |
| `MAX_UDP_PAYLOAD` | `1152` | keeps IPv4/IPv6 inside a 1200-byte MTU (1200−40−8) |
| `MAX_PLAINTEXT` | `1120` | `1152 − 16 − 16` |
| `MAX_OPUS_PAYLOAD` | `1120` | real frames are ≤ 640 at 256 kbps/20 ms |
| `AUDIO_PORT` | `47832` | default, configurable |
| `SAMPLE_RATE` | `48000` | fixed, stereo |
| `FRAME_MS` | `10` or `20` | Low=10; Balanced/Music=20 |
| `MAX_SESSIONS` | `8` | ABP sessions only |
| `KEEPALIVE_MS` | `5000` | client → server |
| `EXPIRY_MS` | `15000` | 3 missed keepalives |
| `SESSION_LIFETIME_S` | `43200` | 12 h, then re-handshake |
| `HANDSHAKE_TTL_MS` | `10000` | CHALLENGED entries |
| `ESTABLISHED_TTL_MS` | `30000` | keep ACCEPT cache for retransmit |
| `REPLAY_WINDOW` | `64` | packets, per window |
| `NACK_RING` | `64` | server retransmit cache, per session |

> **Doc divergence:** §5.6 of the design doc says keepalive 1 s / expiry 5 s. Phase 3 constraints supersede it: **5 s / 15 s**. Implementers must use the values above.

---

## 1. Framing

### 1.1 Datagram

```
+----------------+---------------------+----------------+
| header 16 B    | ciphertext N B      | GCM tag 16 B   |   encrypted kinds
+----------------+---------------------+----------------+
+----------------+---------------------+
| header 16 B    | payload N B         |                   plaintext kinds
+----------------+---------------------+
```

`len(datagram) = 16 + payload_len + 16` (encrypted) or `16 + payload_len` (plaintext).
`payload_len` is the **plaintext** length. A datagram shorter than 32 B or longer than 1152 B is dropped.

### 1.2 Header (16 bytes, all big-endian)

| Off | Size | Field | Semantics |
|---|---|---|---|
| 0 | 2 | `magic` | `0xAB50` |
| 2 | 1 | `version` | `1` |
| 3 | 1 | `kind` | table 1.3 |
| 4 | 4 | `session` | `0` in HELLO; `handshake_id` in CHALLENGE/AUTH; `session_id` otherwise |
| 8 | 2 | `seq` | audio: packet sequence; control: `0`; handshake: `0` |
| 10 | 4 | `timestamp` | audio: 48 kHz media time; control: control counter; handshake: `0` |
| 14 | 2 | `payload_len` | plaintext length |

The design doc's byte 3 "flags" is **replaced by `kind`**. There is no flags byte in v1.

### 1.3 Kinds

| Kind | Name | Dir | Key | Payload |
|---|---|---|---|---|
| `0x01` | AUDIO | S→C | `K_audio` | 1..1120 |
| `0x10` | HELLO | C→S | — | 29..61 |
| `0x11` | CHALLENGE | S→C | — | 68 |
| `0x12` | AUTH | C→S | — | 72 |
| `0x13` | ACCEPT | S→C | `K_ctrl_s2c` | 32 |
| `0x1F` | ERROR | S→C | — | 5..64 |
| `0x20` | KEEPALIVE | C→S | `K_ctrl_c2s` | 12 |
| `0x21` | KEEPALIVE_ACK | S→C | `K_ctrl_s2c` | 24 |
| `0x22` | BYE | both | direction key | 2..66 |
| `0x23` | NACK | C→S | `K_ctrl_c2s` | 3..65 |

`0x02–0x0F` reserved media, `0x14–0x1E` reserved handshake, `0x24–0x2F` reserved control. Unknown kinds are dropped silently.

### 1.4 Validation order

1. `32 ≤ len ≤ 1152`, magic, version.
2. Kind known and allowed in that direction.
3. Length consistency: encrypted `len == 32 + payload_len`; plaintext `len == 16 + payload_len`.
4. Handshake kinds: rate limit, then field validation.
5. Encrypted kinds: session lookup by `session_id`, source address match, AEAD open with AAD = the **16 received header bytes**, then replay window.
6. Never update replay state before the tag verifies.

Plaintext handshake packets from an unknown source are processed only if structurally valid; malformed packets are dropped without a response (no reflection).

---

## 2. Handshake

Sequence:

```
client                                      server
  HELLO(cn, t0, proto, mode, name)  ───────►
  ◄──── CHALLENGE(cn, sn, t0_echo, t1, t2, epoch, ver, mode, frame_ms, flags)
  AUTH(cn, sn, hmac, t3)            ───────►
  ◄──── ACCEPT(session, epoch, t2, params)     [AEAD K_ctrl_s2c, ctr=1]
  AUDIO(seq, ts, opus)              ◄────────
  KEEPALIVE(t0)                     ───────►
  ◄──── KEEPALIVE_ACK(t0, t1, t2)              [AEAD K_ctrl_s2c]
```

### 2.1 HELLO (0x10)

Header: `session=0, seq=0, timestamp=0`.

| Off | Size | Field | Rules |
|---|---|---|---|
| 0 | 16 | `client_nonce` | CSPRNG, fresh per handshake attempt, never reused |
| 16 | 8 | `t0_us` | client monotonic µs at send; **fresh on every retransmit** |
| 24 | 1 | `proto_min` | `1` |
| 25 | 1 | `proto_max` | `1` |
| 26 | 1 | `mode` | 0=Low, 1=Balanced, 2=Music; hint only |
| 27 | 1 | `flags` | bit0 NACK-capable, bit1 FEC-capable, bit2 prefers 10 ms |
| 28 | 1 | `name_len` | 0..32 |
| 29 | `name_len` | `name` | UTF-8, no NUL, no control chars |

Retransmits: same `client_nonce`, **new `t0_us`**. The server deduplicates on `(source SocketAddr, client_nonce)`.

### 2.2 CHALLENGE (0x11)

Header: `session=handshake_id` (random nonzero u32), `seq=0, timestamp=0`.

| Off | Size | Field | Rules |
|---|---|---|---|
| 0 | 16 | `client_nonce` | echo; client MUST verify |
| 16 | 16 | `server_nonce` | CSPRNG, fresh per handshake entry |
| 32 | 8 | `t0_us` | echo of the HELLO this responds to |
| 40 | 8 | `t1_us` | server receive time of that HELLO |
| 48 | 8 | `t2_us` | server send time of this CHALLENGE |
| 56 | 8 | `stream_epoch_server_us` | advisory; ACCEPT value is authoritative |
| 64 | 1 | `version` | `1` |
| 65 | 1 | `mode` | server-selected |
| 66 | 1 | `frame_ms` | 10 or 20 |
| 67 | 1 | `flags` | bit0 audio available, bit1 FEC on, bit2 NACK service, bit3 control TLS |

On a duplicate HELLO the server keeps `handshake_id` and `server_nonce` but regenerates `t0_echo/t1/t2` and resends. This removes retransmit bias from the offset estimate.

### 2.3 AUTH (0x12)

Header: `session=handshake_id`, `seq=0, timestamp=0`.

| Off | Size | Field | Rules |
|---|---|---|---|
| 0 | 16 | `client_nonce` | echo; must equal entry |
| 16 | 16 | `server_nonce` | echo; must equal entry |
| 32 | 32 | `auth_hmac` | §3.1 |
| 64 | 8 | `t3_us` | client receive time of CHALLENGE; **metrics only, not authentication** |

Any verification failure (HMAC, nonce echo) returns `AUTH_FAILED`; the response never distinguishes token from nonce.

### 2.4 ACCEPT (0x13)

Header: `session=session_id`, `seq=0`, `timestamp=1` (control counter 1), encrypted with `K_ctrl_s2c`.

| Off | Size | Field | Rules |
|---|---|---|---|
| 0 | 4 | `session_id` | nonzero, equals header |
| 4 | 8 | `stream_epoch_server_us` | authoritative epoch (§5) |
| 12 | 8 | `t2_us` | server send time |
| 20 | 1 | `mode` | 0/1/2 |
| 21 | 1 | `frame_ms` | 10 or 20; advisory, TOC is authoritative |
| 22 | 2 | `max_datagram` | `1152` |
| 24 | 2 | `keepalive_ms` | `5000` |
| 26 | 2 | `expiry_ms` | `15000` |
| 28 | 4 | `session_lifetime_s` | `43200` |

**ACCEPT authenticates the server**: only a party holding the token can produce a valid tag. The client MUST NOT enter ESTABLISHED until the tag verifies and `header.session == payload.session_id`.

Retransmissions MUST resend the **exact cached datagram**; never re-encrypt with the same counter.

### 2.5 ERROR (0x1F)

Plaintext. Header: `session=0, seq=0, timestamp=0`.

| Off | Size | Field |
|---|---|---|
| 0 | 2 | `code` (table 2.7) |
| 2 | 1 | `retry_after_s` (0 = none) |
| 3 | 1 | `version_min` |
| 4 | 1 | `version_max` |
| 5 | 0..59 | `detail` UTF-8, no secrets |

### 2.6 State machines

**Client**

```
IDLE
 └─ send HELLO ─────────────────────────────► HELLO_SENT
      timer 500 ms, max 3 HELLOs (fresh t0 each)
      CHALLENGE (echo ok, version ok) ──────► CHALLENGED
         derive keys, compute offset, send AUTH ─► AUTH_SENT
            timer 1000 ms, max 5 AUTHs (identical bytes)
            ACCEPT tag ok ──────────────────► ESTABLISHED
            ERROR ──────────────────────────► FAILED(code)
            10 s total budget ───────────────► FAILED(timeout)
ESTABLISHED
   KEEPALIVE every 5 s; update offset from ACK
   BYE ─────────────────────────────────────► IDLE
   no valid packet for 15 s ────────────────► IDLE (re-handshake, backoff 1/2/4…30 s)
   lifetime 90 % elapsed ───────────────────► IDLE (proactive re-handshake)
```

**Server**

```
on HELLO:
  rate-limit by source IP
  entry = table[(addr, client_nonce)]
  if entry: refresh t0_echo/t1/t2, resend CHALLENGE
  else: if pending ≥ 64 or per-IP ≥ 4 → ERROR NO_CAPACITY
        create entry (handshake_id, server_nonce), send CHALLENGE
on AUTH:
  entry = table[handshake_id]; must match addr and both nonces
  missing → ERROR UNKNOWN_HANDSHAKE
  HMAC fail → failures++; ≥3 delete; ERROR AUTH_FAILED (rate-limited)
  ok → if sessions ≥ 8 → ERROR NO_CAPACITY, delete entry
       else evict any session with same source addr
            create session, send ACCEPT, entry → ESTABLISHED (30 s)
on AUDIO/KEEPALIVE/NACK/BYE:
  session = table[session_id]; addr must match
  AEAD open, replay check, last_seen = now
expiry tick (1 s):
  sessions idle > 15 s → BYE(idle_timeout), delete
  CHALLENGED entries > 10 s → delete
  ESTABLISHED entries > 30 s → delete
```

### 2.7 Error codes

| Code | Name | When |
|---|---|---|
| `0x0001` | `BAD_VERSION` | no common version |
| `0x0002` | `BAD_PACKET` | malformed fields (usually silent) |
| `0x0003` | `UNKNOWN_HANDSHAKE` | handshake_id absent/expired |
| `0x0004` | `AUTH_FAILED` | any HMAC/nonce verification failure |
| `0x0005` | `RATE_LIMITED` | with `retry_after_s` |
| `0x0006` | `NO_CAPACITY` | 8 sessions or handshake table full |
| `0x0007` | `BUSY` | shutting down / capture unavailable |
| `0x0008` | `UNSUPPORTED_MODE` | mode > 2 |
| `0x0009` | `SESSION_UNKNOWN` | reserved; normally silent |
| `0x000A` | `SESSION_EXPIRED` | reserved; normally BYE |
| `0x000B` | `PROTOCOL_ERROR` | internal inconsistency |

### 2.8 Rate limits

| Resource | Limit |
|---|---|
| HELLO per source IP | 10 / 60 s, then drop 60 s |
| AUTH failures per source IP | 5 / 60 s, then `AUTH_FAILED` once, drop 60 s |
| Pending handshakes | 64 global, 4 per IP |
| ERROR responses | ≤ 1 / s / IP |
| Sessions | 8 |
| NACK | ≤ 1 per received audio packet, ≤ 32 seqs |

Use a **separate** limiter instance from the HTTP one; sharing lets an HTTP attacker block a UDP client behind the same NAT. CHALLENGE (84 B) is 1.65× HELLO (51 B); the global pending cap and per-IP limits bound reflection.

---

## 3. Keys, nonces, AEAD, replay

### 3.1 Token and AUTH HMAC

```
token_bytes = hex_decode(token_hex)            // exactly 32 bytes
auth_hmac   = HMAC-SHA256(key = token_bytes,
                          msg = client_nonce || server_nonce || "abp1")
```

`"abp1"` is ASCII `61 62 70 31`. HMAC over the **hex string** is wrong and is the most likely cross-implementation bug. Verify with `ring::hmac::verify` / `HMAC<SHA256>.isValidAuthenticationCode` (constant time).

### 3.2 HKDF

RFC 5869 with SHA-256:

```
salt        = client_nonce || server_nonce           // 32 bytes
PRK         = HMAC-SHA256(key = salt, msg = token_bytes)   // HKDF-Extract
K_audio     = HMAC-SHA256(key = PRK, msg = "abp1-audio"       || 0x01)
K_ctrl_c2s  = HMAC-SHA256(key = PRK, msg = "abp1-control-c2s" || 0x01)
K_ctrl_s2c  = HMAC-SHA256(key = PRK, msg = "abp1-control-s2c" || 0x01)
```

`L = 32 = HashLen`, so Expand is exactly one block; the trailing `0x01` is the HKDF counter. A generic HKDF with the same salt/info produces identical bytes (verified against OpenSSL).

Direction-separated control keys are mandatory: a shared control key with per-side counters starting at 1 would reuse a nonce across directions on the first keepalive.

### 3.3 AEAD nonce (12 bytes)

```
nonce = 00 00 00 00 00 00 || seq_be16 || timestamp_be32
```

| Kind | `seq` | `timestamp` | Uniqueness argument |
|---|---|---|---|
| AUDIO | packet seq | media ts | media ts strictly increases per encrypted frame; retransmits reuse ciphertext |
| ACCEPT | 0 | 1 | first and only use of `K_ctrl_s2c` counter 1 |
| KEEPALIVE/NACK/BYE (C→S) | 0 | control counter | counter increments per new packet |
| KEEPALIVE_ACK/BYE (S→C) | 0 | control counter | counter increments per new packet |

Control counters start at **1** and increment per new packet; `0` is reserved. A retransmission MUST resend the stored datagram, never re-encrypt.

### 3.4 AEAD

- AES-256-GCM, 128-bit tag, 12-byte nonce.
- **AAD = the 16 header bytes exactly as received.** Do not normalize fields before verification.
- Wire form: `header || ciphertext || tag`.
- Verify tag before replay-window update; a forged packet must not poison the window.

### 3.5 Replay window

Two independent windows per session: **audio keyed by media timestamp**, **control keyed by control counter**. 64-bit bitmap.

```
struct Window { highest: u32, seen: u64, initialized: bool }

accept(v):
  if !initialized: highest=v; seen=1; initialized=true; return true
  diff = (v.wrapping_sub(highest)) as i32
  if diff > 0:
      seen = if diff >= 64 { 1 } else { (seen << diff) | 1 }
      highest = v
      return true
  d = -diff
  if d >= 64: return false
  bit = 1 << d
  if seen & bit != 0: return false
  seen |= bit
  return true
```

Initialize the client's `K_ctrl_s2c` window with `v=1` on ACCEPT. Initialize the audio window on the first audio packet. A 64-packet window covers 640 ms at 10 ms and 1.28 s at 20 ms.

Swift caveat: `UInt64 << 64` masks the shift; the `d >= 64` branch is required.

### 3.6 Key lifetime

Keys live for one session. The server sends `BYE(rekey_required)` at `session_lifetime_s`; the client re-handshakes. Token rotation affects new handshakes only; existing sessions continue until expiry.

---

## 4. Audio path

### 4.1 Payload

One complete Opus packet per datagram, no length prefix, 1..1120 bytes. 48 kHz stereo; `stereo` is in the Opus TOC, not a fmtp. libopus derives the frame duration via `opus_packet_get_nb_samples()`; the client MUST NOT assume `frame_ms` from ACCEPT after the first packet.

DTX packets (1–2 bytes) are valid audio, not loss.

### 4.2 Sequence and timestamp

- `seq` increments by 1 per **sent** datagram; retransmits reuse the original `seq`.
- Server-side frame drops (pump backlog) do **not** advance `seq`; they appear as a **timestamp jump**.
- Client interpretation:
  - `seq` gap with contiguous timestamps → network loss → FEC/NACK/PLC.
  - timestamp jump > one frame with no `seq` gap → server drop → insert PLC/silence for `(Δts / frame_samples) − 1` frames, then decode.
- Timestamps are 48 kHz samples, monotonic within a session, wrap-safe via serial arithmetic:

```
ts_ext += (wire_ts.wrapping_sub(last_low) as i32)   // first packet: ts_ext = wire_ts
```

### 4.3 Timestamp base at ACCEPT

```
current_media_ts = round((now_server − capture_origin) * 48 / 1000)
ts_base          = current_media_ts
wire_ts          = (media_ts − ts_base) as u32     // frames older than ts_base are skipped for this session
media_ts         = round(frame.timestamp_us * 48 / 1000)
```

Skipping at most the pipeline backlog (~150 ms) at session start is expected. `ts_base` is per session, so daemon uptime and 32-bit wrap do not affect the mapping.

### 4.4 NACK (0x23, optional client, required server)

Payload: `count:u8` (1..32) then `count × seq:u16 BE`.

- Client sends a NACK when a `seq` gap persists for one frame; retry once after 20 ms; then PLC.
- Server answers from a 64-entry ring of `(seq, full datagram)`; resends byte-identical datagrams, no re-encryption, no pacing.
- If CHALLENGE flag bit2 is 0, the client MUST NOT send NACK.
- A retransmit whose timestamp is still inside the replay window and whose bit is unset is accepted; a duplicate is rejected.

### 4.5 FEC and PLC

- If packet `N` is missing and `N+1` arrived: `opus_decode_float(dec, pkt[N+1], len, pcm, 5760, 1)` reconstructs `N`, then decode `N+1` normally.
- If both are missing: `opus_decode_float(dec, NULL, 0, pcm, frame_samples, 0)` for PLC, one call per lost frame.
- Never skip decoder calls on loss; the decoder state must advance.

### 4.6 Keepalive, BYE

**KEEPALIVE** (0x20): `t0_us:u64` + `reserved:u32=0` (12 B). Client sends every 5 s.
**KEEPALIVE_ACK** (0x21): `t0_echo:u64` + `t1_us:u64` + `t2_us:u64` (24 B). Server replies immediately; doubles as the offset refresh.
**BYE** (0x22): `reason:u16` + optional `detail`. Reasons: 1 client shutdown, 2 server shutdown, 3 capture reset, 4 rekey required, 5 protocol error, 6 idle timeout.

Server expiry: no valid packet from the client for 15 s. Client expiry: no valid packet from the server for 15 s. Send BYE twice on graceful teardown.

---

## 5. Timestamps, epoch, one-way latency

### 5.1 Clocks

- Server: `CLOCK_MONOTONIC` µs since daemon start (`Instant`). Never wall clock; NTP steps must not corrupt measurements.
- Client: `CLOCK_MONOTONIC_RAW` / `mach_absolute_time` µs. Same clock for `t0`, `t3`, and packet arrival.

### 5.2 Epoch mapping

`stream_epoch_server_us` in ACCEPT is the server-clock µs corresponding to `wire_ts = 0`:

```
stream_epoch_server_us = capture_origin_us + (ts_base * 125) / 6     // integer division
capture_server_us(ts)  = stream_epoch_server_us + (ts_ext * 125) / 6
```

`capture_origin_us` is the daemon-clock µs at which the capture backend started — the origin of `CapturedChunk.timestamp_us`. This origin is currently created inside `start_pipewire`/`start_cpal` (`capture.rs:285`, `capture.rs:208`) and is not exposed; it must be hoisted into `CaptureEngine` and shared with the ABP server.

### 5.3 Offset

```
offset = ((t1 − t0) + (t2 − t3)) / 2        // server_clock − client_clock
```

- `t0` = HELLO send (client), `t1` = HELLO receive (server), `t2` = CHALLENGE send (server), `t3` = CHALLENGE receive (client).
- `t0` is the **echoed** value in CHALLENGE, not necessarily the latest HELLO.
- `t2 − t1` MUST be < 100 ms; RTT = `(t3 − t0) − (t2 − t1)` MUST be < 500 ms, else discard the sample.
- Keep the minimum-RTT sample over the last 6 exchanges (30 s). Refresh on every KEEPALIVE_ACK.
- After sleep, interruption, route change, or media-services reset: discard the offset and re-measure; the first sample after wake is suspect.
- Do **not** sanity-check the absolute offset; client and server epochs are unrelated and may differ by days.

### 5.4 One-way latency

```
capture_client_us = capture_server_us(ts_ext) − offset
one_way_us        = t_recv_client − capture_client_us
network_us        = t_arrival_client − capture_client_us
buffer_dwell_us   = t_playout_client − t_arrival_client
```

`t_recv_client` is taken at the socket receive callback, before decoding. `t_playout_client` is the audio render host time (`AVAudioTime.hostTime` → seconds), not the decode time. Report p50/p95 over a 30 s ring (600 samples at 20 ms).

### 5.5 Budget

Native Balanced (20 ms frames): capture 5–10, assembly 20, encode 2–3, Wi-Fi 2–5, jitter buffer 20–30 (hard cap 60 under loss), output 5–10 → **54–78 ms** typical; p95 ≤ 90 ms holds only while the buffer ≤ ~30 ms. Low (10 ms) is ~10 ms cheaper. This is why the native target is 20–30 ms, not 40 or 80.

---

## 6. QR schema and pairing

### 6.1 URI

```
audiobridge://pair?v=1&host=192.168.1.10&audio=47832&control=8765&tls=0&token=<64 hex>
```

| Param | Required | Rules |
|---|---|---|
| `v` | yes | decimal `1`; `>1` → "update the app"; missing/other → malformed |
| `host` | yes | 1..255 chars `[A-Za-z0-9.-]`, no leading/trailing `.` or `-`; IPv4 literal or DNS name. IPv6 is manual-entry only in v1. No scheme, port, or path. |
| `audio` | yes | UDP port 1..65535 |
| `control` | yes | TCP port 1..65535 |
| `tls` | yes | `0` or `1` |
| `token` | yes | exactly 64 hex chars; case-insensitive on parse, lowercase on emit |

- Params are `application/x-www-form-urlencoded`; percent-decode values; `+` is literal, not space.
- Duplicate keys → reject. Unknown keys → ignore.
- Order is not significant; the daemon emits `v, host, audio, control, tls, token` for stable QR density.
- Total URI ≤ 512 bytes.
- The token is a bearer secret: never log it, never include it in crash reports.

### 6.2 Daemon emission

- New `/pair/ios.svg` (or `/pair.svg?fmt=abp`) rendering the URI above; `/pair.svg` stays the PWA URL.
- `/pair` shows both QRs: "iPhone app" and "Browser".
- `audiobridge pair` prints both URIs.
- Emit the iOS QR only if the UDP socket bound successfully.
- Choose `host` from the local address on the **same subnet as the requesting peer** when `ConnectInfo` is available; `lan_host()` (default-route probe) picks the wrong interface on multi-NIC/VPN hosts.

### 6.3 Pairing flow

1. Daemon loads/generates the 32-byte token; binds UDP `audio_port`.
2. User opens `/pair?token=…` (authenticated) or runs `audiobridge pair`.
3. App scans the QR (camera, photo library via Vision, or manual entry).
4. App validates §6.1, stores:
   - token → Keychain, `kSecClassGenericPassword`, service `dev.audiobridge.token`, account `host:audio`, `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`;
   - `{host, audio, control, tls, name, lastSeen}` → UserDefaults; **never the token**.
5. App handshakes. `AUTH_FAILED` → "token rejected; re-scan the QR". `NO_CAPACITY` → retry with backoff.
6. Manual entry accepts host (IPv4/IPv6/DNS), both ports, TLS, token; same validation.
7. Token rotation invalidates stored tokens; the app prompts to re-pair.

---

## 7. Conformance vectors

All values below were verified with two independent implementations (`cryptography` 48.0.1 and OpenSSL 3 / PyCryptodome 4.6).

### 7.1 Inputs

```
token_hex      = 00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff
token_bytes    = 00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff  (32 B)
client_nonce   = 0102030405060708090a0b0c0d0e0f10
server_nonce   = a0a1a2a3a4a5a6a7a8a9aaabacadaeaf
handshake_id   = 0x11223344
session_id     = 0x55667788
t0             = 1_000_000   (0x00000000000F4240)
t1             = 1_000_352   (0x00000000000F43A0)
t2             = 1_000_376   (0x00000000000F43B8)
t3             = 1_001_000   (0x00000000000F4628)
stream_epoch   = 983_040     (0x00000000000F0000)
```

### 7.2 HMAC and HKDF

```
auth_msg       = 0102030405060708090a0b0c0d0e0f10
                 a0a1a2a3a4a5a6a7a8a9aaabacadaeaf
                 61627031
auth_hmac      = 15809b0d4e251be8d77cbfb2a86ea331bdb28395c3d02946a1f7284efe9f17f7

hkdf_salt      = 0102030405060708090a0b0c0d0e0f10a0a1a2a3a4a5a6a7a8a9aaabacadaeaf
hkdf_prk       = 09c237a46f94c0139e94a34ca642f239d5e2694a9c63fcf6d39e13257f29b1aa
k_audio        = 939d797fe7097767d045df1cc0646947a1568ee8c1d3751580f7c2882ec27ddb
k_ctrl_c2s     = e62fdb35ff6b4fa712cac799f261eaaf40a3594b11cc775b00c685203f879dd7
k_ctrl_s2c     = 2d31bfe619c19ea977eecd30f9d13c49393d3bede178fe13db417a4b9af6307e
```

### 7.3 Packets

**HELLO** (name `"iPhone"`):
```
ab5001100000000000000000000000230102030405060708090a0b0c0d0e0f1000000000000f424001010103066950686f6e65
```

**CHALLENGE**:
```
ab5001111122334400000000000000440102030405060708090a0b0c0d0e0f10a0a1a2a3a4a5a6a7a8a9aaabacadaeaf00000000000f424000000000000f43a000000000000f43b800000000000f000001011407
```

**AUTH**:
```
ab5001121122334400000000000000480102030405060708090a0b0c0d0e0f10a0a1a2a3a4a5a6a7a8a9aaabacadaeaf15809b0d4e251be8d77cbfb2a86ea331bdb28395c3d02946a1f7284efe9f17f700000000000f4628
```

**ACCEPT** (`K_ctrl_s2c`, nonce `000000000000000000000001`, AAD = header):
```
header    = ab500113556677880000000000010020
plaintext = 5566778800000000000f000000000000000f43b80114048013883a980000a8c0
ct        = 05b79114178a35105683924c5099a7228cdb0d2774b6b83e56a67fd2ea303a1c
tag       = c0501483274f21ece0db1ecbab3a670a
packet    = ab50011355667788000000000001002005b79114178a35105683924c5099a7228cdb0d2774b6b83e56a67fd2ea303a1cc0501483274f21ece0db1ecbab3a670a
```

**AUDIO** (`K_audio`, seq=1, ts=480, nonce `0000000000000001000001e0`):
```
header    = ab500101556677880001000001e00014
plaintext = f8fffe000102030405060708090a0b0c0d0e0f10
ct        = 24383fbfca385c42e1cfeabf6de0ac0f46b5c672
tag       = 35bbf68ae1ba3c7f29925a0b28cb72b8
packet    = ab500101556677880001000001e0001424383fbfca385c42e1cfeabf6de0ac0f46b5c67235bbf68ae1ba3c7f29925a0b28cb72b8
```

**AUDIO seq=2, ts=960**:
```
ab500101556677880002000003c000140ccb595c560fc932fe935eb4cf783d7eb41b3de1550d19a3a77ab5e0f5a4256d2c8a92ff
```

**KEEPALIVE** (`K_ctrl_c2s`, ctr=1, t0=1_000_448):
```
header    = ab50012055667788000000000001000c
plaintext = 00000000000f440000000000
ct        = 4dd97f75fd05b62366a1600e
tag       = 67cd71eea4487b2b936e8bcefadedd43
packet    = ab50012055667788000000000001000c4dd97f75fd05b62366a1600e67cd71eea4487b2b936e8bcefadedd43
```

**KEEPALIVE_ACK** (`K_ctrl_s2c`, ctr=2):
```
header    = ab500121556677880000000000020018
plaintext = 00000000000f440000000000000f461400000000000f462c
ct        = 0d743ffa3eb44888282a38ecd81df47a9808bc3067d560fc
tag       = 95788a5d66243666b2303c85eba2e8f3
packet    = ab5001215566778800000000000200180d743ffa3eb44888282a38ecd81df47a9808bc3067d560fc95788a5d66243666b2303c85eba2e8f3
```

**NACK** (`K_ctrl_c2s`, ctr=2, missing 4,5,9):
```
header    = ab500123556677880000000000020007
plaintext = 03000400050009
ct        = d5bd7c63530deb
tag       = 4756db2c3f3862b9bc3037d8c371fce1
packet    = ab500123556677880000000000020007d5bd7c63530deb4756db2c3f3862b9bc3037d8c371fce1
```

### 7.4 Latency example

```
offset = ((1_000_352 − 1_000_000) + (1_000_376 − 1_001_000)) / 2 = −136 µs
RTT    = (1_001_000 − 1_000_000) − (1_000_376 − 1_000_352)       = 976 µs
capture_server(480) = 983_040 + (480 × 125) / 6 = 993_040 µs
capture_client      = 993_040 − (−136)          = 993_176 µs
one_way(t_recv=1_001_000)                       = 7_824 µs
```

### 7.5 Replay example

```
window: highest=100, seen=0x1
accept 101 → true,  seen=0x3
accept 103 → true,  seen=0xD
accept 102 → true,  seen=0xF
accept 102 → false (duplicate)
accept  50 → true,  seen=0x002000000000000F   (53 back, inside 64)
```

### 7.6 Test harness

- Put the vectors in `docs/abp1-vectors.json`; generate them from a Rust test, consume them from Swift XCTest. Hard-coding the same constants in both suites is acceptable if the JSON is not wired up.
- Rust tests: header round-trip, HMAC, PRK, three keys, every packet above, tag-failure on a flipped bit, replay table, handshake state machine, rate limiter.
- Swift tests: decrypt the Rust-generated ACCEPT/AUDIO/KEEPALIVE_ACK bytes; encrypt the same plaintexts and compare byte-for-byte; replay table.
- Fuzz `Header::parse` and `open_in_place`; no panics on arbitrary input.

---

## 8. Implementation notes

### 8.1 Rust (ring 0.17, tokio)

- New crate `crates/abp` with pure framing/crypto (`Header`, `Keys`, `ReplayWindow`, `seal`, `open`), no tokio. The daemon wires it to `tokio::net::UdpSocket`. This keeps the vectors testable without a runtime.
- HMAC: `ring::hmac::Key::new(HMAC_SHA256, token_bytes)`, `hmac::verify`.
- HKDF: `hkdf::Salt::new(HKDF_SHA256, salt).extract(ikm)`, then `prk.expand(&[info], Len(32))` with a `KeyType` impl; `OkM::fill(&mut [u8;32])`.
- AEAD: `LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key))`; `seal_in_place_separate_tag` into `header || ct || tag`; `open_in_place` on `&mut datagram[16..]`.
- Nonce: `[0u8;6] ++ seq.to_be_bytes() ++ ts.to_be_bytes()`.
- Session table `HashMap<u32, Session>`; handshake table keyed by `handshake_id` plus `(SocketAddr, [u8;16])`. Single `select!` task is enough for 8 sessions; use `try_send_to` and drop on `WouldBlock` rather than letting one slow client await.
- Cache the ACCEPT datagram bytes; retransmit verbatim.
- Cache the last 64 audio datagrams per session in a ring indexed by `seq % 64`, validating the stored seq.
- Expiry tick every 1 s; prune rate-limiter maps.
- Zeroize keys on session drop (`zeroize`), optional but cheap.

### 8.2 Swift (CryptoKit, Network.framework, libopus)

- `HMAC<SHA256>.authenticationCode(for:using:)`, `isValidAuthenticationCode` (constant time).
- `HKDF<SHA256>.deriveKey(inputKeyMaterial:salt:info:outputByteCount:)`; `salt` is `Data`, `info` is `Data("abp1-audio".utf8)`.
- `AES.GCM.seal(_:using:nonce:authenticating:)` with `AES.GCM.Nonce(data:)` (12 B) and the header as AAD; `AES.GCM.open` throws on tag failure.
- `SymmetricKey(data:)` for the 32-byte token; decode hex first.
- `NWConnection` over `NWParameters.udp`; `serviceClass = .interactiveVoice`; serial `DispatchQueue`; `receiveMessage(maximumLength: 2048)` in a loop; each datagram is one message.
- Never decode on the main thread. Decode on the network queue, push PCM into a lock-free ring, and pull from the `AVAudioSourceNode` render block. The render block must not allocate or lock; zero-fill on underrun.
- `AVAudioSession` `.playback`, 48 kHz, preferred IO buffer 5 ms, `UIBackgroundModes: audio`.
- `opus_decoder_create(48000, 2, &err)`, `opus_decode_float`, `opus_packet_get_nb_samples`. FEC: decode the next packet with `decode_fec=1`; PLC: `opus_decode_float(dec, NULL, 0, …)`.
- Jitter buffer: prebuffer **one frame at 20 ms / two at 10 ms** (both ≈ 20 ms), adaptive 20–30 ms, hard cap 60 ms under measured loss. The doc's "2-frame prebuffer" at 20 ms is 40 ms and would blow the p95 gate.
- Drift: drop or insert one frame when the ring drifts outside target bounds; never change playback rate.
- Handle interruption, route change, media-services reset: rebuild the engine and re-handshake if the socket died.
- Endianness: assemble header fields byte-by-byte or use `.bigEndian` explicitly. Swift's `<<` masks shift amounts; branch on `>= 64`.
- Keychain: `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`; UserDefaults for bridge metadata only.

### 8.3 Integration points in this repo

1. **`crates/daemon/src/pump.rs` — the critical gap.** `connected` (line 83) and the fanout guard (line 159) only consider WebRTC `tracks`. With only an iOS client, `tracks` is empty, so the capture task discards frames and the fanout returns early: ABP would never receive audio. Change both predicates to include ABP sessions, and always broadcast the encoded frame to the ABP sender:
   ```rust
   let connected = !capture_tracks.read().await.is_empty() || abp_clients.load(Relaxed) > 0;
   ```
   In the fanout, replace `if fanout_tracks.read().await.is_empty() { … continue; }` with a check over both sinks, and after `write_to_tracks` do `let _ = abp_tx.send(encoded.clone());`. `EncodedFrame` is already `Clone`-able via `Bytes`; `timestamp_us` already exists (line 32, currently `#[allow(dead_code)]`) and is exactly the ABP capture timestamp.
2. **`crates/daemon/src/capture.rs`** — expose the capture origin. `timestamp_us` is `started.elapsed()` (lines 242, 285) but `started` is local to the backend. Add `origin: Instant` to `CaptureEngine` and a generation counter; the ABP server needs the origin to compute `stream_epoch_server_us`. On restart, bump the generation and tear down all sessions.
3. **`crates/daemon/src/config.rs`** — add `audio: bool` (default true in Phase 3, false before), `audio_port: u16` (47832), `--audio-port`, `--no-audio`, `AUDIOBRIDGE_AUDIO_PORT`.
4. **`crates/daemon/src/main.rs`** — `mod abp;`, bind the UDP socket on `(config.bind, config.audio_port)`, spawn `abp::serve(...)` with the token, capture clock, broadcast receiver, and metrics. If the bind fails, log and keep the web path.
5. **`crates/daemon/src/token.rs`** — add `token_bytes() -> [u8;32]` (hex decode); do not HMAC the string.
6. **`crates/daemon/src/pairing.rs`** — add `abp_uri(host, audio, control, tls, token)` and a second QR. The pairing host should prefer the local IP on the peer's subnet.
7. **`crates/daemon/src/metrics.rs`** — add `abp_sessions`, `abp_handshakes`, `abp_auth_failures`, `abp_rate_limited`, `abp_packets_sent`, `abp_send_errors`, `abp_nacks`, `abp_retransmits`, `abp_replay_drops`, `abp_aead_failures`.
8. **`crates/core`** — do not reuse `AudioPacket` (the 15-byte legacy format). ABP has its own header. `PROTOCOL_VERSION = 1` in core is unrelated; do not conflate.

◪ The WebRTC path's `stereo=1` fmtp problem does not apply here: ABP carries raw Opus, and the TOC already declares stereo. This is a concrete advantage of the native transport.

◪ Also note the existing idle-capture behavior: `pump.rs` returns before computing RMS/peak when no WebRTC tracks are present, and the capture task skips assembly while `connected` is false. Once ABP sessions count as connected, both paths stay live; verify Health meters with an iOS-only client.

### 8.4 Edge cases checklist

| Case | Required behavior |
|---|---|
| Token rotation | new handshakes use the new token; old sessions live until expiry; client re-pairs |
| Capture restart | bump generation, BYE(capture_reset) all sessions, new epoch |
| Mode switch mid-session | allowed; frame duration from Opus TOC; `frame_ms` in ACCEPT is advisory |
| Daemon restart | all sessions die; client re-handshakes |
| Phone sleep/wake | discard offset, re-measure; re-handshake if the socket died |
| NAT rebinding | strict address binding; drop, client times out in 15 s and re-handshakes |
| Multi-NIC / VPN | QR must use the peer-subnet IP; manual host override |
| IPv6 | manual entry; UDP payload ≤ 1152 |
| Firewall | allow UDP 47832; Windows installer rule |
| DTX | 1–2 byte packets are audio, not loss |
| Reordered packets | order by timestamp; replay window accepts unseen older packets |
| Duplicate packets | replay window drops after tag verify |
| Server-side frame drop | timestamp jump, no seq gap → PLC/silence for the gap |
| Send `WouldBlock` | drop datagram, count; client NACKs |
| Handshake retransmit | identical nonces, fresh `t0`; server refreshes t1/t2 |
| ACCEPT retransmit | byte-identical cached datagram, never re-encrypt |
| Session table full | NO_CAPACITY at AUTH; client backs off |
| Stale session from same phone | new session evicts the old address match |
| HMAC over hex string | wrong; decode the token first |
| HKDF salt/IKM swap | wrong; salt = nonces, IKM = token |
| Shift by ≥ 64 in Swift | masked; branch explicitly |
| Replay poisoning | verify tag before updating the window |
| AAD mutation | tag failure; use the received header verbatim |

---

## 9. Deviations from the design doc (read this before implementing)

1. **Keepalive/expiry:** doc §5.6 says 1 s / 5 s. This spec uses **5 s / 15 s** per Phase 3 constraints.
2. **Header byte 3:** doc says "flags". This spec uses **`kind`**; no flags byte.
3. **AEAD:** doc allows ChaCha20-Poly1305. This spec fixes **AES-256-GCM** because ring and CryptoKit both provide it natively and the constraint requires it.
4. **Handshake transport:** over UDP with retransmits, not the HTTP/WS control plane.
5. **Prebuffer:** "2-frame prebuffer" at 20 ms is 40 ms, over the 20–30 ms target. Use **1 frame at 20 ms / 2 at 10 ms**.
6. **Session lifetime:** 12 h cap is new; it bounds key lifetime and keeps the 48 kHz timestamp serial arithmetic inside 2³¹ samples.
7. **Control counter:** carried in the `timestamp` field for control packets; `seq=0`. This is an explicit field overload, documented in §1.2 and §3.3.
8. **Token handling:** the 64-hex token is decoded to 32 bytes before HMAC/HKDF. The QR carries the hex form; the wire never carries either form.
9. **AUTH_FAILED vs UNKNOWN_HANDSHAKE:** the token-vs-nonce distinction is never revealed, but a missing handshake entry gets `UNKNOWN_HANDSHAKE` so the client can retry HELLO. This is a deliberate, low-value oracle.
10. **Per-device tokens / short pairing codes** are Phase 1B. If a short code is ever introduced, replace the raw HMAC with a PAKE (SPAKE2) or an online-verified, rate-limited scheme; a raw HMAC over a 6-digit code is an offline oracle.
