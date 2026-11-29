//! Control payload layouts and audio framing helpers (§1.3, §2, §4).

use crate::header::{HEADER_LEN, Kind, MAX_DATAGRAM, MAX_PLAINTEXT, TAG_LEN};

pub const MAX_NAME: usize = 32;
pub const MAX_NACK_SEQS: usize = 32;
pub const MAX_ERROR_DETAIL: usize = 59;
pub const MAX_BYE_DETAIL: usize = 64;

pub const CHALLENGE_FLAG_AUDIO: u8 = 1 << 0;
pub const CHALLENGE_FLAG_FEC: u8 = 1 << 1;
pub const CHALLENGE_FLAG_NACK: u8 = 1 << 2;
pub const CHALLENGE_FLAG_TLS: u8 = 1 << 3;

pub const HELLO_FLAG_NACK: u8 = 1 << 0;
pub const HELLO_FLAG_FEC: u8 = 1 << 1;
pub const HELLO_FLAG_PREFERS_10MS: u8 = 1 << 2;

pub mod codes {
    pub const BAD_VERSION: u16 = 0x0001;
    pub const BAD_PACKET: u16 = 0x0002;
    pub const UNKNOWN_HANDSHAKE: u16 = 0x0003;
    pub const AUTH_FAILED: u16 = 0x0004;
    pub const RATE_LIMITED: u16 = 0x0005;
    pub const NO_CAPACITY: u16 = 0x0006;
    pub const BUSY: u16 = 0x0007;
    pub const UNSUPPORTED_MODE: u16 = 0x0008;
    pub const SESSION_UNKNOWN: u16 = 0x0009;
    pub const SESSION_EXPIRED: u16 = 0x000A;
    pub const PROTOCOL_ERROR: u16 = 0x000B;
}

pub mod bye {
    pub const CLIENT_SHUTDOWN: u16 = 1;
    pub const SERVER_SHUTDOWN: u16 = 2;
    pub const CAPTURE_RESET: u16 = 3;
    pub const REKEY_REQUIRED: u16 = 4;
    pub const PROTOCOL_ERROR: u16 = 5;
    pub const IDLE_TIMEOUT: u16 = 6;
}

/// Bounds-checked big-endian reader.
struct Reader<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, position: 0 }
    }

    fn u8(&mut self) -> Option<u8> {
        let value = *self.data.get(self.position)?;
        self.position += 1;
        Some(value)
    }

    fn u16(&mut self) -> Option<u16> {
        let bytes = self.take(2)?;
        Some(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> Option<u32> {
        let bytes = self.take(4)?;
        Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn u64(&mut self) -> Option<u64> {
        let bytes = self.take(8)?;
        Some(u64::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let end = self.position.checked_add(count)?;
        let slice = self.data.get(self.position..end)?;
        self.position = end;
        Some(slice)
    }

    fn rest(&mut self) -> &'a [u8] {
        let slice = &self.data[self.position..];
        self.position = self.data.len();
        slice
    }
}

fn utf8_detail(data: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(data).ok()?;
    if text
        .bytes()
        .any(|byte| byte == 0 || byte < 0x20 || byte == 0x7f)
    {
        return None;
    }
    Some(text.to_owned())
}

/// Build the 16-byte header for a payload. Returns `None` when the payload is
/// too large for the field or the datagram budget.
pub fn header(
    kind: Kind,
    session: u32,
    seq: u16,
    timestamp: u32,
    payload_len: usize,
) -> Option<[u8; HEADER_LEN]> {
    if payload_len > MAX_PLAINTEXT || payload_len > usize::from(u16::MAX) {
        return None;
    }
    let total = HEADER_LEN + payload_len + if kind.is_encrypted() { TAG_LEN } else { 0 };
    if total > MAX_DATAGRAM {
        return None;
    }
    Some(
        crate::header::Header {
            kind,
            session,
            seq,
            timestamp,
            payload_len: payload_len as u16,
        }
        .serialize(),
    )
}

/// HELLO (0x10), §2.1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    pub client_nonce: [u8; 16],
    pub t0_us: u64,
    pub proto_min: u8,
    pub proto_max: u8,
    pub mode: u8,
    pub flags: u8,
    pub name: String,
}

impl Hello {
    pub fn decode(payload: &[u8]) -> Option<Self> {
        if !(29..=61).contains(&payload.len()) {
            return None;
        }
        let mut reader = Reader::new(payload);
        let client_nonce = reader.array::<16>()?;
        let t0_us = reader.u64()?;
        let proto_min = reader.u8()?;
        let proto_max = reader.u8()?;
        let mode = reader.u8()?;
        let flags = reader.u8()?;
        let name_len = usize::from(reader.u8()?);
        if name_len > MAX_NAME || payload.len() != 29 + name_len {
            return None;
        }
        let name = utf8_detail(reader.take(name_len)?)?;
        Some(Self {
            client_nonce,
            t0_us,
            proto_min,
            proto_max,
            mode,
            flags,
            name,
        })
    }

    pub fn encode(&self) -> Option<Vec<u8>> {
        let name = self.name.as_bytes();
        if name.len() > MAX_NAME {
            return None;
        }
        if name
            .iter()
            .any(|byte| *byte == 0 || *byte < 0x20 || *byte == 0x7f)
        {
            return None;
        }
        let mut out = Vec::with_capacity(29 + name.len());
        out.extend_from_slice(&self.client_nonce);
        out.extend_from_slice(&self.t0_us.to_be_bytes());
        out.push(self.proto_min);
        out.push(self.proto_max);
        out.push(self.mode);
        out.push(self.flags);
        out.push(name.len() as u8);
        out.extend_from_slice(name);
        Some(out)
    }

    /// Encode a complete plaintext HELLO datagram.
    pub fn datagram(&self) -> Option<Vec<u8>> {
        let payload = self.encode()?;
        let header = header(Kind::Hello, 0, 0, 0, payload.len())?;
        let mut out = Vec::with_capacity(header.len() + payload.len());
        out.extend_from_slice(&header);
        out.extend_from_slice(&payload);
        Some(out)
    }
}

/// CHALLENGE (0x11), §2.2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Challenge {
    pub client_nonce: [u8; 16],
    pub server_nonce: [u8; 16],
    pub t0_us: u64,
    pub t1_us: u64,
    pub t2_us: u64,
    pub stream_epoch_server_us: u64,
    pub version: u8,
    pub mode: u8,
    pub frame_ms: u8,
    pub flags: u8,
}

impl Challenge {
    pub fn decode(payload: &[u8]) -> Option<Self> {
        if payload.len() != 68 {
            return None;
        }
        let mut reader = Reader::new(payload);
        Some(Self {
            client_nonce: reader.array::<16>()?,
            server_nonce: reader.array::<16>()?,
            t0_us: reader.u64()?,
            t1_us: reader.u64()?,
            t2_us: reader.u64()?,
            stream_epoch_server_us: reader.u64()?,
            version: reader.u8()?,
            mode: reader.u8()?,
            frame_ms: reader.u8()?,
            flags: reader.u8()?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(68);
        out.extend_from_slice(&self.client_nonce);
        out.extend_from_slice(&self.server_nonce);
        out.extend_from_slice(&self.t0_us.to_be_bytes());
        out.extend_from_slice(&self.t1_us.to_be_bytes());
        out.extend_from_slice(&self.t2_us.to_be_bytes());
        out.extend_from_slice(&self.stream_epoch_server_us.to_be_bytes());
        out.push(self.version);
        out.push(self.mode);
        out.push(self.frame_ms);
        out.push(self.flags);
        out
    }

    /// Complete plaintext CHALLENGE datagram for `handshake_id`.
    pub fn datagram(&self, handshake_id: u32) -> Option<Vec<u8>> {
        let payload = self.encode();
        let header = header(Kind::Challenge, handshake_id, 0, 0, payload.len())?;
        let mut out = Vec::with_capacity(header.len() + payload.len());
        out.extend_from_slice(&header);
        out.extend_from_slice(&payload);
        Some(out)
    }
}

/// AUTH (0x12), §2.3.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Auth {
    pub client_nonce: [u8; 16],
    pub server_nonce: [u8; 16],
    pub auth_hmac: [u8; 32],
    pub t3_us: u64,
}

impl Auth {
    pub fn decode(payload: &[u8]) -> Option<Self> {
        if payload.len() != 72 {
            return None;
        }
        let mut reader = Reader::new(payload);
        Some(Self {
            client_nonce: reader.array::<16>()?,
            server_nonce: reader.array::<16>()?,
            auth_hmac: reader.array::<32>()?,
            t3_us: reader.u64()?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(72);
        out.extend_from_slice(&self.client_nonce);
        out.extend_from_slice(&self.server_nonce);
        out.extend_from_slice(&self.auth_hmac);
        out.extend_from_slice(&self.t3_us.to_be_bytes());
        out
    }

    pub fn datagram(&self, handshake_id: u32) -> Option<Vec<u8>> {
        let payload = self.encode();
        let header = header(Kind::Auth, handshake_id, 0, 0, payload.len())?;
        let mut out = Vec::with_capacity(header.len() + payload.len());
        out.extend_from_slice(&header);
        out.extend_from_slice(&payload);
        Some(out)
    }
}

/// ACCEPT (0x13) plaintext, §2.4.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accept {
    pub session_id: u32,
    pub stream_epoch_server_us: u64,
    pub t2_us: u64,
    pub mode: u8,
    pub frame_ms: u8,
    pub max_datagram: u16,
    pub keepalive_ms: u16,
    pub expiry_ms: u16,
    pub session_lifetime_s: u32,
}

impl Accept {
    pub fn decode(payload: &[u8]) -> Option<Self> {
        if payload.len() != 32 {
            return None;
        }
        let mut reader = Reader::new(payload);
        Some(Self {
            session_id: reader.u32()?,
            stream_epoch_server_us: reader.u64()?,
            t2_us: reader.u64()?,
            mode: reader.u8()?,
            frame_ms: reader.u8()?,
            max_datagram: reader.u16()?,
            keepalive_ms: reader.u16()?,
            expiry_ms: reader.u16()?,
            session_lifetime_s: reader.u32()?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(32);
        out.extend_from_slice(&self.session_id.to_be_bytes());
        out.extend_from_slice(&self.stream_epoch_server_us.to_be_bytes());
        out.extend_from_slice(&self.t2_us.to_be_bytes());
        out.push(self.mode);
        out.push(self.frame_ms);
        out.extend_from_slice(&self.max_datagram.to_be_bytes());
        out.extend_from_slice(&self.keepalive_ms.to_be_bytes());
        out.extend_from_slice(&self.expiry_ms.to_be_bytes());
        out.extend_from_slice(&self.session_lifetime_s.to_be_bytes());
        out
    }
}

/// ERROR (0x1F) plaintext, §2.5.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorPacket {
    pub code: u16,
    pub retry_after_s: u8,
    pub version_min: u8,
    pub version_max: u8,
    pub detail: String,
}

impl ErrorPacket {
    pub fn new(
        code: u16,
        retry_after_s: u8,
        version_min: u8,
        version_max: u8,
        detail: &str,
    ) -> Self {
        Self {
            code,
            retry_after_s,
            version_min,
            version_max,
            detail: detail.to_owned(),
        }
    }

    pub fn decode(payload: &[u8]) -> Option<Self> {
        if !(5..=64).contains(&payload.len()) {
            return None;
        }
        let mut reader = Reader::new(payload);
        let code = reader.u16()?;
        let retry_after_s = reader.u8()?;
        let version_min = reader.u8()?;
        let version_max = reader.u8()?;
        let detail = utf8_detail(reader.rest())?;
        Some(Self {
            code,
            retry_after_s,
            version_min,
            version_max,
            detail,
        })
    }

    /// Complete plaintext ERROR datagram. Detail is padded with spaces so the
    /// datagram meets the global 32-byte minimum (§1.1) even with no detail:
    /// 16 header + 5 fixed + 11 padding = 32.
    pub fn datagram(&self) -> Option<Vec<u8>> {
        let mut detail = self.detail.as_bytes().to_vec();
        detail.truncate(MAX_ERROR_DETAIL);
        if detail.len() < 11 {
            detail.resize(11, b' ');
        }
        let mut payload = Vec::with_capacity(5 + detail.len());
        payload.extend_from_slice(&self.code.to_be_bytes());
        payload.push(self.retry_after_s);
        payload.push(self.version_min);
        payload.push(self.version_max);
        payload.extend_from_slice(&detail);
        let header = header(Kind::Error, 0, 0, 0, payload.len())?;
        let mut out = Vec::with_capacity(header.len() + payload.len());
        out.extend_from_slice(&header);
        out.extend_from_slice(&payload);
        Some(out)
    }
}

/// KEEPALIVE (0x20), §4.6.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keepalive {
    pub t0_us: u64,
}

impl Keepalive {
    pub fn decode(payload: &[u8]) -> Option<Self> {
        if payload.len() != 12 {
            return None;
        }
        let mut reader = Reader::new(payload);
        let t0_us = reader.u64()?;
        let _reserved = reader.u32()?;
        Some(Self { t0_us })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(12);
        out.extend_from_slice(&self.t0_us.to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
        out
    }
}

/// KEEPALIVE_ACK (0x21), §4.6.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeepaliveAck {
    pub t0_echo: u64,
    pub t1_us: u64,
    pub t2_us: u64,
}

impl KeepaliveAck {
    pub fn decode(payload: &[u8]) -> Option<Self> {
        if payload.len() != 24 {
            return None;
        }
        let mut reader = Reader::new(payload);
        Some(Self {
            t0_echo: reader.u64()?,
            t1_us: reader.u64()?,
            t2_us: reader.u64()?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(24);
        out.extend_from_slice(&self.t0_echo.to_be_bytes());
        out.extend_from_slice(&self.t1_us.to_be_bytes());
        out.extend_from_slice(&self.t2_us.to_be_bytes());
        out
    }
}

/// BYE (0x22), §4.6.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bye {
    pub reason: u16,
    pub detail: String,
}

impl Bye {
    pub fn new(reason: u16, detail: &str) -> Self {
        Self {
            reason,
            detail: detail.to_owned(),
        }
    }

    pub fn decode(payload: &[u8]) -> Option<Self> {
        if !(2..=66).contains(&payload.len()) {
            return None;
        }
        let mut reader = Reader::new(payload);
        let reason = reader.u16()?;
        let detail = utf8_detail(reader.rest())?;
        Some(Self { reason, detail })
    }

    pub fn encode(&self) -> Option<Vec<u8>> {
        let mut detail = self.detail.as_bytes().to_vec();
        if detail.len() > MAX_BYE_DETAIL {
            return None;
        }
        let mut out = Vec::with_capacity(2 + detail.len());
        out.extend_from_slice(&self.reason.to_be_bytes());
        out.append(&mut detail);
        Some(out)
    }
}

/// NACK (0x23), §4.4: `count:u8` (1..32) then `count × seq:u16 BE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nack {
    pub seqs: Vec<u16>,
}

impl Nack {
    pub fn decode(payload: &[u8]) -> Option<Self> {
        if !(3..=65).contains(&payload.len()) {
            return None;
        }
        let count = usize::from(payload[0]);
        if count == 0 || count > MAX_NACK_SEQS || payload.len() != 1 + count * 2 {
            return None;
        }
        let mut seqs = Vec::with_capacity(count);
        for index in 0..count {
            let offset = 1 + index * 2;
            seqs.push(u16::from_be_bytes([payload[offset], payload[offset + 1]]));
        }
        Some(Self { seqs })
    }

    pub fn encode(&self) -> Option<Vec<u8>> {
        if self.seqs.is_empty() || self.seqs.len() > MAX_NACK_SEQS {
            return None;
        }
        let mut out = Vec::with_capacity(1 + self.seqs.len() * 2);
        out.push(self.seqs.len() as u8);
        for seq in &self.seqs {
            out.extend_from_slice(&seq.to_be_bytes());
        }
        Some(out)
    }
}

/// `round(frame.timestamp_us * 48 / 1000)` (§4.3), half-up.
pub fn media_timestamp(timestamp_us: u64) -> u64 {
    let samples = (u128::from(timestamp_us) * 48 + 500) / 1000;
    u64::try_from(samples).unwrap_or(u64::MAX)
}

/// `(media_ts − ts_base) as u32`; frames older than the session base are
/// skipped.
pub fn wire_timestamp(media_ts: u64, ts_base: u64) -> Option<u32> {
    let delta = media_ts.checked_sub(ts_base)?;
    Some(delta as u32)
}

/// `stream_epoch_server_us = origin_us + ts_base * 125 / 6` (§5.2).
pub fn stream_epoch_us(origin_us: u64, ts_base: u64) -> u64 {
    origin_us.saturating_add(ts_base.saturating_mul(125) / 6)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn unhex(value: &str) -> Vec<u8> {
        let clean: Vec<u8> = value
            .bytes()
            .filter(|byte| !byte.is_ascii_whitespace())
            .collect();
        clean
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                let high = (pair[0] as char).to_digit(16).unwrap() as u8;
                let low = (pair[1] as char).to_digit(16).unwrap() as u8;
                (high << 4) | low
            })
            .collect()
    }

    const CLIENT_NONCE: [u8; 16] = [
        0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
        0x10,
    ];
    const SERVER_NONCE: [u8; 16] = [
        0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xab, 0xac, 0xad, 0xae,
        0xaf,
    ];
    const AUTH_HMAC: [u8; 32] = [
        0x15, 0x80, 0x9b, 0x0d, 0x4e, 0x25, 0x1b, 0xe8, 0xd7, 0x7c, 0xbf, 0xb2, 0xa8, 0x6e, 0xa3,
        0x31, 0xbd, 0xb2, 0x83, 0x95, 0xc3, 0xd0, 0x29, 0x46, 0xa1, 0xf7, 0x28, 0x4e, 0xfe, 0x9f,
        0x17, 0xf7,
    ];

    #[test]
    fn hello_round_trips_the_vector() {
        let datagram = unhex(
            "ab5001100000000000000000000000230102030405060708090a0b0c0d0e0f1000000000000f424001010103066950686f6e65",
        );
        let header =
            crate::header::Header::parse(&datagram, crate::header::Direction::ClientToServer)
                .unwrap();
        assert_eq!(header.kind, Kind::Hello);
        let hello = Hello::decode(&datagram[16..]).unwrap();
        assert_eq!(hello.client_nonce, CLIENT_NONCE);
        assert_eq!(hello.t0_us, 1_000_000);
        assert_eq!(hello.proto_min, 1);
        assert_eq!(hello.proto_max, 1);
        assert_eq!(hello.mode, 1);
        assert_eq!(hello.flags, 3);
        assert_eq!(hello.name, "iPhone");
        assert_eq!(hex(&hello.datagram().unwrap()), hex(&datagram));
    }

    #[test]
    fn challenge_round_trips_the_vector() {
        let datagram = unhex(
            "ab5001111122334400000000000000440102030405060708090a0b0c0d0e0f10a0a1a2a3a4a5a6a7a8a9aaabacadaeaf00000000000f424000000000000f43a000000000000f43b800000000000f000001011407",
        );
        let header =
            crate::header::Header::parse(&datagram, crate::header::Direction::ServerToClient)
                .unwrap();
        assert_eq!(header.session, 0x1122_3344);
        let challenge = Challenge::decode(&datagram[16..]).unwrap();
        assert_eq!(challenge.client_nonce, CLIENT_NONCE);
        assert_eq!(challenge.server_nonce, SERVER_NONCE);
        assert_eq!(challenge.t0_us, 1_000_000);
        assert_eq!(challenge.t1_us, 1_000_352);
        assert_eq!(challenge.t2_us, 1_000_376);
        assert_eq!(challenge.stream_epoch_server_us, 983_040);
        assert_eq!(challenge.version, 1);
        assert_eq!(challenge.mode, 1);
        assert_eq!(challenge.frame_ms, 20);
        assert_eq!(challenge.flags, 7);
        assert_eq!(
            hex(&challenge.datagram(0x1122_3344).unwrap()),
            hex(&datagram)
        );
    }

    #[test]
    fn auth_round_trips_the_vector() {
        let datagram = unhex(
            "ab5001121122334400000000000000480102030405060708090a0b0c0d0e0f10a0a1a2a3a4a5a6a7a8a9aaabacadaeaf15809b0d4e251be8d77cbfb2a86ea331bdb28395c3d02946a1f7284efe9f17f700000000000f4628",
        );
        let header =
            crate::header::Header::parse(&datagram, crate::header::Direction::ClientToServer)
                .unwrap();
        assert_eq!(header.session, 0x1122_3344);
        let auth = Auth::decode(&datagram[16..]).unwrap();
        assert_eq!(auth.client_nonce, CLIENT_NONCE);
        assert_eq!(auth.server_nonce, SERVER_NONCE);
        assert_eq!(auth.auth_hmac, AUTH_HMAC);
        assert_eq!(auth.t3_us, 1_001_000);
        assert_eq!(hex(&auth.datagram(0x1122_3344).unwrap()), hex(&datagram));
    }

    #[test]
    fn accept_payload_matches_the_vector() {
        let plaintext = unhex("5566778800000000000f000000000000000f43b80114048013883a980000a8c0");
        let accept = Accept::decode(&plaintext).unwrap();
        assert_eq!(accept.session_id, 0x5566_7788);
        assert_eq!(accept.stream_epoch_server_us, 983_040);
        assert_eq!(accept.t2_us, 1_000_376);
        assert_eq!(accept.mode, 1);
        assert_eq!(accept.frame_ms, 20);
        assert_eq!(accept.max_datagram, 1152);
        assert_eq!(accept.keepalive_ms, 5000);
        assert_eq!(accept.expiry_ms, 15000);
        assert_eq!(accept.session_lifetime_s, 43_200);
        assert_eq!(accept.encode(), plaintext);
    }

    #[test]
    fn keepalive_and_ack_round_trip_the_vectors() {
        let keepalive = Keepalive::decode(&unhex("00000000000f440000000000")).unwrap();
        assert_eq!(keepalive.t0_us, 1_000_448);
        assert_eq!(hex(&keepalive.encode()), "00000000000f440000000000");

        let ack = KeepaliveAck::decode(&unhex("00000000000f440000000000000f461400000000000f462c"))
            .unwrap();
        assert_eq!(ack.t0_echo, 1_000_448);
        assert_eq!(ack.t1_us, 1_000_980);
        assert_eq!(ack.t2_us, 1_001_004);
        assert_eq!(
            hex(&ack.encode()),
            "00000000000f440000000000000f461400000000000f462c"
        );
    }

    #[test]
    fn nack_round_trips_the_vector() {
        let nack = Nack::decode(&unhex("03000400050009")).unwrap();
        assert_eq!(nack.seqs, vec![4, 5, 9]);
        assert_eq!(hex(&nack.encode().unwrap()), "03000400050009");
        assert!(Nack::decode(&[0]).is_none());
        assert!(Nack::decode(&[33]).is_none());
    }

    #[test]
    fn bye_round_trips() {
        let bye = Bye::new(bye::IDLE_TIMEOUT, "");
        let payload = bye.encode().unwrap();
        assert_eq!(payload, vec![0, 6]);
        assert_eq!(Bye::decode(&payload).unwrap(), bye);
        let with_detail = Bye::new(bye::CAPTURE_RESET, "device changed");
        let payload = with_detail.encode().unwrap();
        assert_eq!(Bye::decode(&payload).unwrap(), with_detail);
    }

    #[test]
    fn error_datagram_meets_the_minimum_size() {
        let error = ErrorPacket::new(codes::AUTH_FAILED, 0, 1, 1, "");
        let datagram = error.datagram().unwrap();
        assert!(datagram.len() >= 32);
        let header =
            crate::header::Header::parse(&datagram, crate::header::Direction::ServerToClient)
                .unwrap();
        assert_eq!(header.kind, Kind::Error);
        let decoded = ErrorPacket::decode(&datagram[16..]).unwrap();
        assert_eq!(decoded.code, codes::AUTH_FAILED);
        assert_eq!(decoded.detail.trim_end(), "");
    }

    #[test]
    fn hello_rejects_bad_names_and_lengths() {
        let mut hello = Hello {
            client_nonce: CLIENT_NONCE,
            t0_us: 0,
            proto_min: 1,
            proto_max: 1,
            mode: 0,
            flags: 0,
            name: "ok".to_owned(),
        };
        assert!(hello.encode().is_some());
        hello.name = "a\0b".to_owned();
        assert!(hello.encode().is_none());
        hello.name = "x".repeat(33);
        assert!(hello.encode().is_none());
        // A truncated name must fail decoding.
        let mut encoded = unhex(
            "ab5001100000000000000000000000230102030405060708090a0b0c0d0e0f1000000000000f424001010103066950686f6e65",
        );
        encoded.pop();
        assert!(Hello::decode(&encoded[16..]).is_none());
    }

    #[test]
    fn audio_helpers_map_timestamps() {
        assert_eq!(media_timestamp(20_000), 960);
        // §4.3 rounds half-up: 499.968 and 500.016 samples both become 500,
        // while 499.2 samples stays at 499.
        assert_eq!(media_timestamp(10_416), 500);
        assert_eq!(media_timestamp(10_417), 500);
        assert_eq!(media_timestamp(10_400), 499);
        assert_eq!(wire_timestamp(960, 480), Some(480));
        assert_eq!(wire_timestamp(480, 960), None);
        assert_eq!(stream_epoch_us(983_040, 0), 983_040);
        assert_eq!(stream_epoch_us(0, 480), 10_000);
    }
}
