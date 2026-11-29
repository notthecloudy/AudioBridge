//! Token decoding, AUTH HMAC, HKDF key derivation, and AES-256-GCM (§3).

use ring::{
    aead, hkdf, hmac,
    rand::{SecureRandom, SystemRandom},
};

use crate::header::{HEADER_LEN, TAG_LEN};

/// Nonce prefix: six zero bytes, then the big-endian seq and timestamp.
const NONCE_PREFIX: [u8; 6] = [0u8; 6];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CryptoError {
    InvalidToken,
    Hkdf,
    Aead,
    Random,
}

impl std::fmt::Display for CryptoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let message = match self {
            Self::InvalidToken => "token is not 64 hexadecimal characters",
            Self::Hkdf => "HKDF key derivation failed",
            Self::Aead => "AEAD operation failed",
            Self::Random => "system random source failed",
        };
        f.write_str(message)
    }
}

impl std::error::Error for CryptoError {}

/// Decode the 64-hex token to its 32 bytes. Case-insensitive.
pub fn token_bytes(token_hex: &str) -> Result<[u8; 32], CryptoError> {
    let bytes = token_hex.as_bytes();
    if bytes.len() != 64 {
        return Err(CryptoError::InvalidToken);
    }
    let mut out = [0u8; 32];
    let (pairs, _remainder) = bytes.as_chunks::<2>();
    for (index, chunk) in pairs.iter().enumerate() {
        let high = hex_value(chunk[0]).ok_or(CryptoError::InvalidToken)?;
        let low = hex_value(chunk[1]).ok_or(CryptoError::InvalidToken)?;
        out[index] = (high << 4) | low;
    }
    Ok(out)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn auth_message(client_nonce: &[u8; 16], server_nonce: &[u8; 16]) -> [u8; 36] {
    let mut message = [0u8; 36];
    message[..16].copy_from_slice(client_nonce);
    message[16..32].copy_from_slice(server_nonce);
    message[32..].copy_from_slice(b"abp1");
    message
}

/// `HMAC-SHA256(token_bytes, client_nonce || server_nonce || "abp1")`.
pub fn auth_hmac(token: &[u8; 32], client_nonce: &[u8; 16], server_nonce: &[u8; 16]) -> [u8; 32] {
    let key = hmac::Key::new(hmac::HMAC_SHA256, token);
    let tag = hmac::sign(&key, &auth_message(client_nonce, server_nonce));
    let mut out = [0u8; 32];
    out.copy_from_slice(tag.as_ref());
    out
}

/// Constant-time AUTH verification (ring's `hmac::verify`).
pub fn verify_auth(
    token: &[u8; 32],
    client_nonce: &[u8; 16],
    server_nonce: &[u8; 16],
    tag: &[u8],
) -> bool {
    let key = hmac::Key::new(hmac::HMAC_SHA256, token);
    hmac::verify(&key, &auth_message(client_nonce, server_nonce), tag).is_ok()
}

fn hkdf_salt(client_nonce: &[u8; 16], server_nonce: &[u8; 16]) -> [u8; 32] {
    let mut salt = [0u8; 32];
    salt[..16].copy_from_slice(client_nonce);
    salt[16..].copy_from_slice(server_nonce);
    salt
}

/// HKDF-Extract exposed for conformance tests: `HMAC-SHA256(salt, token)`.
pub fn hkdf_prk(token: &[u8; 32], client_nonce: &[u8; 16], server_nonce: &[u8; 16]) -> [u8; 32] {
    let key = hmac::Key::new(hmac::HMAC_SHA256, &hkdf_salt(client_nonce, server_nonce));
    let tag = hmac::sign(&key, token);
    let mut out = [0u8; 32];
    out.copy_from_slice(tag.as_ref());
    out
}

struct KeyLen;

impl hkdf::KeyType for KeyLen {
    fn len(&self) -> usize {
        32
    }
}

fn expand(prk: hkdf::Prk, info: &'static [u8]) -> Result<[u8; 32], CryptoError> {
    let info = [info];
    let okm = prk.expand(&info, KeyLen).map_err(|_| CryptoError::Hkdf)?;
    let mut key = [0u8; 32];
    okm.fill(&mut key).map_err(|_| CryptoError::Hkdf)?;
    Ok(key)
}

/// Per-session keys, direction-separated (§3.2).
#[derive(Clone, PartialEq, Eq)]
pub struct Keys {
    pub audio: [u8; 32],
    pub ctrl_c2s: [u8; 32],
    pub ctrl_s2c: [u8; 32],
}

impl std::fmt::Debug for Keys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Keys(..)")
    }
}

impl Keys {
    pub fn derive(
        token: &[u8; 32],
        client_nonce: &[u8; 16],
        server_nonce: &[u8; 16],
    ) -> Result<Self, CryptoError> {
        let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, &hkdf_salt(client_nonce, server_nonce));
        let prk = salt.extract(token);
        Ok(Self {
            audio: expand(prk.clone(), b"abp1-audio")?,
            ctrl_c2s: expand(prk.clone(), b"abp1-control-c2s")?,
            ctrl_s2c: expand(prk, b"abp1-control-s2c")?,
        })
    }
}

/// 12-byte nonce: six zero bytes, seq BE16, timestamp BE32 (§3.3).
pub fn nonce(seq: u16, timestamp: u32) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[..6].copy_from_slice(&NONCE_PREFIX);
    nonce[6..8].copy_from_slice(&seq.to_be_bytes());
    nonce[8..].copy_from_slice(&timestamp.to_be_bytes());
    nonce
}

fn aead_key(key: &[u8; 32]) -> Result<aead::LessSafeKey, CryptoError> {
    let unbound = aead::UnboundKey::new(&aead::AES_256_GCM, key).map_err(|_| CryptoError::Aead)?;
    Ok(aead::LessSafeKey::new(unbound))
}

/// Encrypt `plaintext` with `header` as AAD and the header's seq/timestamp as
/// the nonce. Returns `header || ciphertext || tag`.
pub fn seal(key: &[u8; 32], header: &[u8; 16], plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let seq = u16::from_be_bytes([header[8], header[9]]);
    let timestamp = u32::from_be_bytes([header[10], header[11], header[12], header[13]]);
    let key = aead_key(key)?;
    let nonce = aead::Nonce::assume_unique_for_key(nonce(seq, timestamp));
    let mut ciphertext = plaintext.to_vec();
    let tag = key
        .seal_in_place_separate_tag(nonce, aead::Aad::from(&header[..]), &mut ciphertext)
        .map_err(|_| CryptoError::Aead)?;
    let mut datagram = Vec::with_capacity(HEADER_LEN + ciphertext.len() + TAG_LEN);
    datagram.extend_from_slice(header);
    datagram.extend_from_slice(&ciphertext);
    datagram.extend_from_slice(tag.as_ref());
    Ok(datagram)
}

/// Decrypt `ciphertext || tag` with `header` as AAD. The header is the 16
/// received bytes verbatim; the caller must verify the tag before touching the
/// replay window.
pub fn open(key: &[u8; 32], header: &[u8; 16], payload: &[u8]) -> Result<Vec<u8>, CryptoError> {
    if payload.len() < TAG_LEN {
        return Err(CryptoError::Aead);
    }
    let seq = u16::from_be_bytes([header[8], header[9]]);
    let timestamp = u32::from_be_bytes([header[10], header[11], header[12], header[13]]);
    let key = aead_key(key)?;
    let nonce = aead::Nonce::assume_unique_for_key(nonce(seq, timestamp));
    let mut in_out = payload.to_vec();
    let plaintext = key
        .open_in_place(nonce, aead::Aad::from(&header[..]), &mut in_out)
        .map_err(|_| CryptoError::Aead)?;
    Ok(plaintext.to_vec())
}

/// Fill a buffer from the system CSPRNG.
pub fn fill_random(out: &mut [u8]) -> Result<(), CryptoError> {
    SystemRandom::new()
        .fill(out)
        .map_err(|_| CryptoError::Random)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN_HEX: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
    const CLIENT_NONCE: [u8; 16] = [
        0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
        0x10,
    ];
    const SERVER_NONCE: [u8; 16] = [
        0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xab, 0xac, 0xad, 0xae,
        0xaf,
    ];

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn token_decodes_exactly_32_bytes() {
        assert_eq!(hex(&token_bytes(TOKEN_HEX).unwrap()), TOKEN_HEX);
        assert_eq!(
            hex(&token_bytes(&TOKEN_HEX.to_uppercase()).unwrap()),
            TOKEN_HEX
        );
        assert_eq!(token_bytes("00"), Err(CryptoError::InvalidToken));
        assert_eq!(token_bytes(&"z".repeat(64)), Err(CryptoError::InvalidToken));
    }

    #[test]
    fn auth_hmac_matches_the_conformance_vector() {
        let token = token_bytes(TOKEN_HEX).unwrap();
        assert_eq!(
            hex(&auth_hmac(&token, &CLIENT_NONCE, &SERVER_NONCE)),
            "15809b0d4e251be8d77cbfb2a86ea331bdb28395c3d02946a1f7284efe9f17f7"
        );
        assert!(verify_auth(
            &token,
            &CLIENT_NONCE,
            &SERVER_NONCE,
            &auth_hmac(&token, &CLIENT_NONCE, &SERVER_NONCE)
        ));
    }

    #[test]
    fn hkdf_prk_and_keys_match_the_conformance_vectors() {
        let token = token_bytes(TOKEN_HEX).unwrap();
        assert_eq!(
            hex(&hkdf_prk(&token, &CLIENT_NONCE, &SERVER_NONCE)),
            "09c237a46f94c0139e94a34ca642f239d5e2694a9c63fcf6d39e13257f29b1aa"
        );
        let keys = Keys::derive(&token, &CLIENT_NONCE, &SERVER_NONCE).unwrap();
        assert_eq!(
            hex(&keys.audio),
            "939d797fe7097767d045df1cc0646947a1568ee8c1d3751580f7c2882ec27ddb"
        );
        assert_eq!(
            hex(&keys.ctrl_c2s),
            "e62fdb35ff6b4fa712cac799f261eaaf40a3594b11cc775b00c685203f879dd7"
        );
        assert_eq!(
            hex(&keys.ctrl_s2c),
            "2d31bfe619c19ea977eecd30f9d13c49393d3bede178fe13db417a4b9af6307e"
        );
    }

    #[test]
    fn accept_vector_decrypts() {
        let token = token_bytes(TOKEN_HEX).unwrap();
        let keys = Keys::derive(&token, &CLIENT_NONCE, &SERVER_NONCE).unwrap();
        let packet = hex_to_vec(
            "ab50011355667788000000000001002005b79114178a35105683924c5099a7228cdb0d2774b6b83e56a67fd2ea303a1cc0501483274f21ece0db1ecbab3a670a",
        );
        let header: [u8; 16] = packet[..16].try_into().unwrap();
        let plaintext = open(&keys.ctrl_s2c, &header, &packet[16..]).unwrap();
        assert_eq!(
            hex(&plaintext),
            "5566778800000000000f000000000000000f43b80114048013883a980000a8c0"
        );
    }

    #[test]
    fn audio_vector_encrypts_byte_for_byte_and_decrypts() {
        let token = token_bytes(TOKEN_HEX).unwrap();
        let keys = Keys::derive(&token, &CLIENT_NONCE, &SERVER_NONCE).unwrap();
        let header = hex_to_array("ab500101556677880001000001e00014");
        let plaintext = hex_to_vec("f8fffe000102030405060708090a0b0c0d0e0f10");
        let datagram = seal(&keys.audio, &header, &plaintext).unwrap();
        assert_eq!(
            hex(&datagram),
            "ab500101556677880001000001e0001424383fbfca385c42e1cfeabf6de0ac0f46b5c67235bbf68ae1ba3c7f29925a0b28cb72b8"
        );
        assert_eq!(
            open(&keys.audio, &header, &datagram[16..]).unwrap(),
            plaintext
        );
    }

    #[test]
    fn flipped_tag_bit_is_rejected() {
        let token = token_bytes(TOKEN_HEX).unwrap();
        let keys = Keys::derive(&token, &CLIENT_NONCE, &SERVER_NONCE).unwrap();
        let header = hex_to_array("ab500101556677880001000001e00014");
        let mut datagram = seal(&keys.audio, &header, &[0x11; 20]).unwrap();
        let last = datagram.len() - 1;
        datagram[last] ^= 0x01;
        assert_eq!(
            open(&keys.audio, &header, &datagram[16..]),
            Err(CryptoError::Aead)
        );
    }

    #[test]
    fn aad_mutation_is_rejected() {
        let token = token_bytes(TOKEN_HEX).unwrap();
        let keys = Keys::derive(&token, &CLIENT_NONCE, &SERVER_NONCE).unwrap();
        let header = hex_to_array("ab500101556677880001000001e00014");
        let datagram = seal(&keys.audio, &header, &[0x11; 20]).unwrap();
        let mut mutated = header;
        mutated[14] ^= 0x01;
        assert_eq!(
            open(&keys.audio, &mutated, &datagram[16..]),
            Err(CryptoError::Aead)
        );
    }

    #[test]
    fn nonce_layout_is_six_zero_bytes_then_seq_then_timestamp() {
        assert_eq!(hex(&nonce(1, 480)), "0000000000000001000001e0");
    }

    fn hex_to_vec(value: &str) -> Vec<u8> {
        value
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| (hex_value(pair[0]).unwrap() << 4) | hex_value(pair[1]).unwrap())
            .collect()
    }

    fn hex_to_array(value: &str) -> [u8; 16] {
        hex_to_vec(value).try_into().unwrap()
    }
}
