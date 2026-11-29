//! 16-byte ABP/1 header parsing and serialization (§1.2, §1.3, §1.4).

/// `ABP_MAGIC`, first two bytes big-endian.
pub const MAGIC: u16 = 0xAB50;
/// Header version.
pub const VERSION: u8 = 1;
/// Fixed header length.
pub const HEADER_LEN: usize = 16;
/// AES-GCM tag length.
pub const TAG_LEN: usize = 16;
/// Largest accepted datagram.
pub const MAX_DATAGRAM: usize = 1152;
/// Largest plaintext payload.
pub const MAX_PLAINTEXT: usize = 1120;
/// Smallest accepted datagram (§1.1).
pub const MIN_DATAGRAM: usize = 32;

/// Packet kind (header byte 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Audio = 0x01,
    Hello = 0x10,
    Challenge = 0x11,
    Auth = 0x12,
    Accept = 0x13,
    Error = 0x1F,
    Keepalive = 0x20,
    KeepaliveAck = 0x21,
    Bye = 0x22,
    Nack = 0x23,
}

impl Kind {
    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0x01 => Some(Self::Audio),
            0x10 => Some(Self::Hello),
            0x11 => Some(Self::Challenge),
            0x12 => Some(Self::Auth),
            0x13 => Some(Self::Accept),
            0x1F => Some(Self::Error),
            0x20 => Some(Self::Keepalive),
            0x21 => Some(Self::KeepaliveAck),
            0x22 => Some(Self::Bye),
            0x23 => Some(Self::Nack),
            _ => None,
        }
    }

    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Kinds whose payload is AEAD-protected.
    pub const fn is_encrypted(self) -> bool {
        matches!(
            self,
            Self::Audio
                | Self::Accept
                | Self::Keepalive
                | Self::KeepaliveAck
                | Self::Bye
                | Self::Nack
        )
    }

    /// Whether the kind may appear in the given direction. BYE is bidirectional.
    pub const fn allowed_in(self, direction: Direction) -> bool {
        match self {
            Self::Audio | Self::Challenge | Self::Accept | Self::Error | Self::KeepaliveAck => {
                matches!(direction, Direction::ServerToClient)
            }
            Self::Hello | Self::Auth | Self::Keepalive | Self::Nack => {
                matches!(direction, Direction::ClientToServer)
            }
            Self::Bye => true,
        }
    }

    /// Inclusive plaintext payload bounds from table §1.3.
    pub const fn payload_bounds(self) -> (usize, usize) {
        match self {
            Self::Audio => (1, MAX_PLAINTEXT),
            Self::Hello => (29, 61),
            Self::Challenge => (68, 68),
            Self::Auth => (72, 72),
            Self::Accept => (32, 32),
            Self::Error => (5, 64),
            Self::Keepalive => (12, 12),
            Self::KeepaliveAck => (24, 24),
            Self::Bye => (2, 66),
            Self::Nack => (3, 65),
        }
    }
}

/// Direction of travel for validation (§1.4 step 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    ClientToServer,
    ServerToClient,
}

/// Parsed header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub kind: Kind,
    pub session: u32,
    pub seq: u16,
    pub timestamp: u32,
    pub payload_len: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderError {
    TooShort,
    TooLong,
    BadMagic,
    BadVersion,
    UnknownKind,
    WrongDirection,
    LengthMismatch,
    PayloadBounds,
}

impl std::fmt::Display for HeaderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let message = match self {
            Self::TooShort => "datagram shorter than 32 bytes",
            Self::TooLong => "datagram longer than 1152 bytes",
            Self::BadMagic => "bad magic",
            Self::BadVersion => "unsupported version",
            Self::UnknownKind => "unknown kind",
            Self::WrongDirection => "kind not allowed in this direction",
            Self::LengthMismatch => "payload length does not match datagram length",
            Self::PayloadBounds => "payload length outside the kind's bounds",
        };
        f.write_str(message)
    }
}

impl std::error::Error for HeaderError {}

impl Header {
    /// Parse and validate a received datagram in the §1.4 order: size/magic/
    /// version, kind/direction, length consistency, then payload bounds.
    pub fn parse(datagram: &[u8], direction: Direction) -> Result<Self, HeaderError> {
        if datagram.len() < MIN_DATAGRAM {
            return Err(HeaderError::TooShort);
        }
        if datagram.len() > MAX_DATAGRAM {
            return Err(HeaderError::TooLong);
        }
        if u16::from_be_bytes([datagram[0], datagram[1]]) != MAGIC {
            return Err(HeaderError::BadMagic);
        }
        if datagram[2] != VERSION {
            return Err(HeaderError::BadVersion);
        }
        let kind = Kind::from_u8(datagram[3]).ok_or(HeaderError::UnknownKind)?;
        if !kind.allowed_in(direction) {
            return Err(HeaderError::WrongDirection);
        }
        let session = u32::from_be_bytes([datagram[4], datagram[5], datagram[6], datagram[7]]);
        let seq = u16::from_be_bytes([datagram[8], datagram[9]]);
        let timestamp =
            u32::from_be_bytes([datagram[10], datagram[11], datagram[12], datagram[13]]);
        let payload_len = u16::from_be_bytes([datagram[14], datagram[15]]);
        let expected = if kind.is_encrypted() {
            HEADER_LEN + usize::from(payload_len) + TAG_LEN
        } else {
            HEADER_LEN + usize::from(payload_len)
        };
        if datagram.len() != expected {
            return Err(HeaderError::LengthMismatch);
        }
        let (min, max) = kind.payload_bounds();
        let len = usize::from(payload_len);
        if len < min || len > max {
            return Err(HeaderError::PayloadBounds);
        }
        Ok(Self {
            kind,
            session,
            seq,
            timestamp,
            payload_len,
        })
    }

    /// Serialize the header; panics only if the payload length exceeds a u16,
    /// which the caller cannot reach through `packet` helpers.
    pub fn serialize(&self) -> [u8; HEADER_LEN] {
        let mut out = [0u8; HEADER_LEN];
        out[0..2].copy_from_slice(&MAGIC.to_be_bytes());
        out[2] = VERSION;
        out[3] = self.kind.as_u8();
        out[4..8].copy_from_slice(&self.session.to_be_bytes());
        out[8..10].copy_from_slice(&self.seq.to_be_bytes());
        out[10..14].copy_from_slice(&self.timestamp.to_be_bytes());
        out[14..16].copy_from_slice(&self.payload_len.to_be_bytes());
        out
    }

    /// Re-parse raw header bytes without validating the payload length.
    /// Used by the AEAD path, where the AAD is the received header verbatim.
    pub fn from_bytes(bytes: &[u8; HEADER_LEN]) -> Self {
        Self {
            kind: Kind::from_u8(bytes[3]).unwrap_or(Kind::Audio),
            session: u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            seq: u16::from_be_bytes([bytes[8], bytes[9]]),
            timestamp: u32::from_be_bytes([bytes[10], bytes[11], bytes[12], bytes[13]]),
            payload_len: u16::from_be_bytes([bytes[14], bytes[15]]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(kind: Kind, payload_len: u16) -> Header {
        Header {
            kind,
            session: 0x1122_3344,
            seq: 1,
            timestamp: 2,
            payload_len,
        }
    }

    #[test]
    fn header_round_trips() {
        let original = header(Kind::Audio, 20);
        let bytes = original.serialize();
        let parsed = Header::parse(
            &[&bytes[..], &[0u8; 36][..]].concat(),
            Direction::ServerToClient,
        )
        .expect("valid header");
        assert_eq!(parsed, original);
    }

    #[test]
    fn magic_version_kind_and_length_are_validated() {
        let bytes = header(Kind::Hello, 29).serialize();
        let mut datagram = vec![0u8; 16 + 29];
        datagram[..16].copy_from_slice(&bytes);
        assert!(Header::parse(&datagram, Direction::ClientToServer).is_ok());

        let mut bad_magic = datagram.clone();
        bad_magic[0] = 0;
        assert_eq!(
            Header::parse(&bad_magic, Direction::ClientToServer),
            Err(HeaderError::BadMagic)
        );

        let mut bad_version = datagram.clone();
        bad_version[2] = 2;
        assert_eq!(
            Header::parse(&bad_version, Direction::ClientToServer),
            Err(HeaderError::BadVersion)
        );

        let mut unknown = datagram.clone();
        unknown[3] = 0x7f;
        assert_eq!(
            Header::parse(&unknown, Direction::ClientToServer),
            Err(HeaderError::UnknownKind)
        );

        assert_eq!(
            Header::parse(&datagram[..31], Direction::ClientToServer),
            Err(HeaderError::TooShort)
        );

        let mut short = datagram.clone();
        short.pop();
        assert_eq!(
            Header::parse(&short, Direction::ClientToServer),
            Err(HeaderError::LengthMismatch)
        );
    }

    #[test]
    fn direction_is_enforced() {
        let hello = header(Kind::Hello, 29).serialize();
        let mut datagram = vec![0u8; 16 + 29];
        datagram[..16].copy_from_slice(&hello);
        assert_eq!(
            Header::parse(&datagram, Direction::ServerToClient),
            Err(HeaderError::WrongDirection)
        );

        let audio = header(Kind::Audio, 20).serialize();
        let mut datagram = vec![0u8; 16 + 20 + 16];
        datagram[..16].copy_from_slice(&audio);
        assert_eq!(
            Header::parse(&datagram, Direction::ClientToServer),
            Err(HeaderError::WrongDirection)
        );
    }

    #[test]
    fn encrypted_and_plaintext_lengths_differ() {
        let audio = header(Kind::Audio, 20).serialize();
        // A plaintext-sized datagram for an encrypted kind is rejected.
        let mut datagram = vec![0u8; 16 + 20];
        datagram[..16].copy_from_slice(&audio);
        assert_eq!(
            Header::parse(&datagram, Direction::ServerToClient),
            Err(HeaderError::LengthMismatch)
        );
    }

    #[test]
    fn payload_bounds_are_enforced() {
        let empty_audio = header(Kind::Audio, 0).serialize();
        let mut datagram = vec![0u8; 32];
        datagram[..16].copy_from_slice(&empty_audio);
        assert_eq!(
            Header::parse(&datagram, Direction::ServerToClient),
            Err(HeaderError::PayloadBounds)
        );

        let oversized_hello = header(Kind::Hello, 62).serialize();
        let mut datagram = vec![0u8; 16 + 62];
        datagram[..16].copy_from_slice(&oversized_hello);
        assert_eq!(
            Header::parse(&datagram, Direction::ClientToServer),
            Err(HeaderError::PayloadBounds)
        );
    }

    #[test]
    fn oversized_datagrams_are_rejected() {
        assert_eq!(
            Header::parse(&vec![0u8; MAX_DATAGRAM + 1], Direction::ClientToServer),
            Err(HeaderError::TooLong)
        );
    }
}
