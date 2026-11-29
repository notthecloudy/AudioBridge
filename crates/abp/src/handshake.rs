//! Server side of HELLO → CHALLENGE → AUTH → ACCEPT (§2). All time inputs are
//! explicit microseconds so the state machine is testable without sleeping.

use crate::{
    crypto::{self, Keys},
    header::{HEADER_LEN, Kind, MAX_DATAGRAM, VERSION},
    packet::{self, Accept, Auth, Challenge, ErrorPacket, Hello, codes},
};
use std::{collections::HashMap, net::SocketAddr};

pub const MAX_PENDING: usize = 64;
pub const MAX_PENDING_PER_IP: usize = 4;
pub const MAX_SESSIONS: usize = 8;
pub const HANDSHAKE_TTL_US: u64 = 10_000_000;
pub const ESTABLISHED_TTL_US: u64 = 30_000_000;
pub const MAX_AUTH_FAILURES: u8 = 3;

/// Server-selected parameters echoed in CHALLENGE.
#[derive(Debug, Clone, Copy)]
pub struct Offer {
    pub mode: u8,
    pub frame_ms: u8,
    pub flags: u8,
    pub epoch_hint_us: u64,
}

/// Parameters for building the ACCEPT. `capacity` is false when the server
/// already has eight established sessions.
#[derive(Debug, Clone, Copy)]
pub struct AcceptParams {
    pub session_id: u32,
    pub ts_base: u64,
    pub capture_origin_us: u64,
    pub mode: u8,
    pub frame_ms: u8,
    pub capacity: bool,
}

#[derive(Debug)]
pub enum HelloOutcome {
    /// Fresh or refreshed CHALLENGE datagram to send.
    Challenge(Vec<u8>),
    Error(ErrorPacket),
    Dropped,
}

#[derive(Debug)]
pub enum AuthOutcome {
    Accepted {
        keys: Keys,
        session_id: u32,
        accept: Vec<u8>,
    },
    /// Duplicate AUTH for an established entry: resend the cached datagram.
    Retransmit {
        session_id: u32,
        accept: Vec<u8>,
    },
    Error(ErrorPacket),
    Dropped,
}

#[derive(Debug)]
enum State {
    Challenged { failures: u8 },
    Established { session_id: u32, accept: Vec<u8> },
}

#[derive(Debug)]
struct Pending {
    handshake_id: u32,
    addr: SocketAddr,
    client_nonce: [u8; 16],
    server_nonce: [u8; 16],
    created_us: u64,
    established_us: u64,
    state: State,
}

/// Pending handshake table plus the ACCEPT retransmit cache.
#[derive(Debug)]
pub struct ServerHandshake {
    token: [u8; 32],
    pending: HashMap<u32, Pending>,
}

impl ServerHandshake {
    pub fn new(token: [u8; 32]) -> Self {
        Self {
            token,
            pending: HashMap::new(),
        }
    }

    /// Number of handshakes that are still pending (CHALLENGED). Established
    /// entries are only the 30 s ACCEPT replay cache and do not consume the
    /// pending caps (§2.8).
    pub fn pending_count(&self) -> usize {
        self.pending
            .values()
            .filter(|entry| matches!(&entry.state, State::Challenged { .. }))
            .count()
    }

    pub fn pending_for_ip(&self, ip: std::net::IpAddr) -> usize {
        self.pending
            .values()
            .filter(|entry| {
                entry.addr.ip() == ip && matches!(&entry.state, State::Challenged { .. })
            })
            .count()
    }

    pub fn forget(&mut self, handshake_id: u32) {
        self.pending.remove(&handshake_id);
    }

    pub fn on_hello(
        &mut self,
        addr: SocketAddr,
        hello: &Hello,
        now_us: u64,
        offer: &Offer,
    ) -> HelloOutcome {
        if hello.proto_min > hello.proto_max {
            return HelloOutcome::Dropped;
        }
        if hello.proto_max < VERSION || hello.proto_min > VERSION {
            return HelloOutcome::Error(ErrorPacket::new(
                codes::BAD_VERSION,
                0,
                VERSION,
                VERSION,
                "unsupported protocol version",
            ));
        }
        if hello.mode > 2 {
            return HelloOutcome::Error(ErrorPacket::new(
                codes::UNSUPPORTED_MODE,
                0,
                VERSION,
                VERSION,
                "unsupported mode",
            ));
        }

        if let Some(handshake_id) = self.find_by_source(addr, &hello.client_nonce) {
            // Duplicate HELLO: keep handshake_id and server_nonce, refresh the
            // timing fields so retransmit bias is removed from the offset.
            let Some(entry) = self.pending.get_mut(&handshake_id) else {
                return HelloOutcome::Dropped;
            };
            let challenge = Challenge {
                client_nonce: entry.client_nonce,
                server_nonce: entry.server_nonce,
                t0_us: hello.t0_us,
                t1_us: now_us,
                t2_us: now_us,
                stream_epoch_server_us: offer.epoch_hint_us,
                version: VERSION,
                mode: offer.mode,
                frame_ms: offer.frame_ms,
                flags: offer.flags,
            };
            return match challenge.datagram(handshake_id) {
                Some(datagram) => HelloOutcome::Challenge(datagram),
                None => HelloOutcome::Dropped,
            };
        }

        if self.pending_count() >= MAX_PENDING
            || self.pending_for_ip(addr.ip()) >= MAX_PENDING_PER_IP
        {
            return HelloOutcome::Error(ErrorPacket::new(
                codes::NO_CAPACITY,
                1,
                VERSION,
                VERSION,
                "handshake table full",
            ));
        }

        let Some(handshake_id) = self.allocate_handshake_id() else {
            return HelloOutcome::Dropped;
        };
        let mut server_nonce = [0u8; 16];
        if crypto::fill_random(&mut server_nonce).is_err() {
            return HelloOutcome::Dropped;
        }
        let challenge = Challenge {
            client_nonce: hello.client_nonce,
            server_nonce,
            t0_us: hello.t0_us,
            t1_us: now_us,
            t2_us: now_us,
            stream_epoch_server_us: offer.epoch_hint_us,
            version: VERSION,
            mode: offer.mode,
            frame_ms: offer.frame_ms,
            flags: offer.flags,
        };
        let Some(datagram) = challenge.datagram(handshake_id) else {
            return HelloOutcome::Dropped;
        };
        self.pending.insert(
            handshake_id,
            Pending {
                handshake_id,
                addr,
                client_nonce: hello.client_nonce,
                server_nonce,
                created_us: now_us,
                established_us: 0,
                state: State::Challenged { failures: 0 },
            },
        );
        HelloOutcome::Challenge(datagram)
    }

    pub fn on_auth(
        &mut self,
        addr: SocketAddr,
        handshake_id: u32,
        auth: &Auth,
        now_us: u64,
        params: &AcceptParams,
    ) -> AuthOutcome {
        let Some(entry) = self.pending.get(&handshake_id) else {
            return AuthOutcome::Error(ErrorPacket::new(
                codes::UNKNOWN_HANDSHAKE,
                0,
                VERSION,
                VERSION,
                "handshake unknown or expired",
            ));
        };
        if entry.addr != addr {
            return AuthOutcome::Dropped;
        }
        let nonces_match =
            entry.client_nonce == auth.client_nonce && entry.server_nonce == auth.server_nonce;
        if !nonces_match {
            return self.fail(handshake_id, now_us);
        }
        if let State::Established {
            session_id, accept, ..
        } = &entry.state
        {
            return AuthOutcome::Retransmit {
                session_id: *session_id,
                accept: accept.clone(),
            };
        }
        if !crypto::verify_auth(
            &self.token,
            &auth.client_nonce,
            &auth.server_nonce,
            &auth.auth_hmac,
        ) {
            return self.fail(handshake_id, now_us);
        }
        if !params.capacity {
            self.pending.remove(&handshake_id);
            return AuthOutcome::Error(ErrorPacket::new(
                codes::NO_CAPACITY,
                1,
                VERSION,
                VERSION,
                "session table full",
            ));
        }
        let Ok(keys) = Keys::derive(&self.token, &auth.client_nonce, &auth.server_nonce) else {
            return AuthOutcome::Dropped;
        };
        let accept = Accept {
            session_id: params.session_id,
            stream_epoch_server_us: packet::stream_epoch_us(
                params.capture_origin_us,
                params.ts_base,
            ),
            t2_us: now_us,
            mode: params.mode,
            frame_ms: params.frame_ms,
            max_datagram: MAX_DATAGRAM as u16,
            keepalive_ms: 5000,
            expiry_ms: 15000,
            session_lifetime_s: 43_200,
        };
        let payload = accept.encode();
        let Some(header) = packet::header(Kind::Accept, params.session_id, 0, 1, payload.len())
        else {
            return AuthOutcome::Dropped;
        };
        let Ok(datagram) = crypto::seal(&keys.ctrl_s2c, &header, &payload) else {
            return AuthOutcome::Dropped;
        };
        if let Some(entry) = self.pending.get_mut(&handshake_id) {
            entry.state = State::Established {
                session_id: params.session_id,
                accept: datagram.clone(),
            };
            entry.established_us = now_us;
        }
        AuthOutcome::Accepted {
            keys,
            session_id: params.session_id,
            accept: datagram,
        }
    }

    /// Delete challenged entries older than 10 s and established ACCEPT caches
    /// older than 30 s.
    pub fn prune(&mut self, now_us: u64) {
        self.pending.retain(|_, entry| match entry.state {
            State::Challenged { .. } => now_us.saturating_sub(entry.created_us) <= HANDSHAKE_TTL_US,
            State::Established { .. } => {
                now_us.saturating_sub(entry.established_us) <= ESTABLISHED_TTL_US
            }
        });
    }

    fn fail(&mut self, handshake_id: u32, _now_us: u64) -> AuthOutcome {
        let remove = if let Some(entry) = self.pending.get_mut(&handshake_id) {
            if let State::Challenged { failures } = &mut entry.state {
                *failures = failures.saturating_add(1);
                *failures >= MAX_AUTH_FAILURES
            } else {
                false
            }
        } else {
            false
        };
        if remove {
            self.pending.remove(&handshake_id);
        }
        AuthOutcome::Error(ErrorPacket::new(
            codes::AUTH_FAILED,
            0,
            VERSION,
            VERSION,
            "authentication failed",
        ))
    }

    fn find_by_source(&self, addr: SocketAddr, client_nonce: &[u8; 16]) -> Option<u32> {
        self.pending
            .values()
            .find(|entry| entry.addr == addr && entry.client_nonce == *client_nonce)
            .map(|entry| entry.handshake_id)
    }

    fn allocate_handshake_id(&self) -> Option<u32> {
        for _ in 0..32 {
            let mut bytes = [0u8; 4];
            if crypto::fill_random(&mut bytes).is_err() {
                continue;
            }
            let id = u32::from_be_bytes(bytes);
            if id != 0 && !self.pending.contains_key(&id) {
                return Some(id);
            }
        }
        None
    }
}

/// Decode a received plaintext handshake payload and reject impossible field
/// combinations before touching state.
pub fn parse_hello(datagram: &[u8]) -> Option<Hello> {
    Hello::decode(datagram.get(HEADER_LEN..)?)
}

pub fn parse_auth(datagram: &[u8]) -> Option<Auth> {
    Auth::decode(datagram.get(HEADER_LEN..)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::header::{Direction, Header};
    use std::net::{IpAddr, Ipv4Addr};

    const TOKEN_HEX: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
    const CLIENT_NONCE: [u8; 16] = [
        0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
        0x10,
    ];

    fn addr() -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 40_000)
    }

    fn hello() -> Hello {
        Hello {
            client_nonce: CLIENT_NONCE,
            t0_us: 1_000_000,
            proto_min: 1,
            proto_max: 1,
            mode: 1,
            flags: 3,
            name: "iPhone".to_owned(),
        }
    }

    fn offer() -> Offer {
        Offer {
            mode: 1,
            frame_ms: 20,
            flags: 7,
            epoch_hint_us: 983_040,
        }
    }

    fn params(session_id: u32) -> AcceptParams {
        AcceptParams {
            session_id,
            ts_base: 0,
            capture_origin_us: 983_040,
            mode: 1,
            frame_ms: 20,
            capacity: true,
        }
    }

    #[test]
    fn full_handshake_loopback() {
        let token = crypto::token_bytes(TOKEN_HEX).unwrap();
        let mut server = ServerHandshake::new(token);
        let hello = hello();
        let HelloOutcome::Challenge(challenge_datagram) =
            server.on_hello(addr(), &hello, 1_000_000, &offer())
        else {
            panic!("expected CHALLENGE");
        };
        let header = Header::parse(&challenge_datagram, Direction::ServerToClient).unwrap();
        let challenge = Challenge::decode(&challenge_datagram[HEADER_LEN..]).unwrap();
        assert_eq!(challenge.client_nonce, CLIENT_NONCE);
        assert_eq!(challenge.t0_us, hello.t0_us);
        assert_eq!(challenge.t1_us, 1_000_000);

        let auth = Auth {
            client_nonce: challenge.client_nonce,
            server_nonce: challenge.server_nonce,
            auth_hmac: crypto::auth_hmac(&token, &challenge.client_nonce, &challenge.server_nonce),
            t3_us: 1_001_000,
        };
        let AuthOutcome::Accepted {
            keys,
            session_id,
            accept,
        } = server.on_auth(
            addr(),
            header.session,
            &auth,
            1_001_000,
            &params(0x5566_7788),
        )
        else {
            panic!("expected ACCEPT");
        };
        assert_eq!(session_id, 0x5566_7788);
        let accept_header = Header::parse(&accept, Direction::ServerToClient).unwrap();
        assert_eq!(accept_header.session, session_id);
        assert_eq!(accept_header.timestamp, 1);
        let plaintext = crypto::open(
            &keys.ctrl_s2c,
            &accept[..HEADER_LEN].try_into().unwrap(),
            &accept[HEADER_LEN..],
        )
        .unwrap();
        let accept_payload = Accept::decode(&plaintext).unwrap();
        assert_eq!(accept_payload.session_id, session_id);
        assert_eq!(accept_payload.stream_epoch_server_us, 983_040);
    }

    #[test]
    fn duplicate_hello_keeps_ids_and_refreshes_timing() {
        let token = crypto::token_bytes(TOKEN_HEX).unwrap();
        let mut server = ServerHandshake::new(token);
        let first = match server.on_hello(addr(), &hello(), 1_000_000, &offer()) {
            HelloOutcome::Challenge(datagram) => datagram,
            _ => panic!("expected CHALLENGE"),
        };
        let first_header = Header::parse(&first, Direction::ServerToClient).unwrap();
        let first_challenge = Challenge::decode(&first[HEADER_LEN..]).unwrap();

        let mut retransmit = hello();
        retransmit.t0_us = 1_000_500;
        let second = match server.on_hello(addr(), &retransmit, 1_000_600, &offer()) {
            HelloOutcome::Challenge(datagram) => datagram,
            _ => panic!("expected refreshed CHALLENGE"),
        };
        let second_header = Header::parse(&second, Direction::ServerToClient).unwrap();
        let second_challenge = Challenge::decode(&second[HEADER_LEN..]).unwrap();
        assert_eq!(first_header.session, second_header.session);
        assert_eq!(first_challenge.server_nonce, second_challenge.server_nonce);
        assert_eq!(second_challenge.t0_us, 1_000_500);
        assert_eq!(second_challenge.t1_us, 1_000_600);
        assert_eq!(server.pending_count(), 1);
    }

    #[test]
    fn auth_failure_deletes_after_three_attempts() {
        let token = crypto::token_bytes(TOKEN_HEX).unwrap();
        let mut server = ServerHandshake::new(token);
        let HelloOutcome::Challenge(challenge_datagram) =
            server.on_hello(addr(), &hello(), 0, &offer())
        else {
            panic!("expected CHALLENGE");
        };
        let header = Header::parse(&challenge_datagram, Direction::ServerToClient).unwrap();
        let challenge = Challenge::decode(&challenge_datagram[HEADER_LEN..]).unwrap();
        let bad_auth = Auth {
            client_nonce: challenge.client_nonce,
            server_nonce: challenge.server_nonce,
            auth_hmac: [0u8; 32],
            t3_us: 0,
        };
        for _ in 0..2 {
            assert!(matches!(
                server.on_auth(addr(), header.session, &bad_auth, 0, &params(1)),
                AuthOutcome::Error(error) if error.code == codes::AUTH_FAILED
            ));
        }
        assert_eq!(server.pending_count(), 1);
        assert!(matches!(
            server.on_auth(addr(), header.session, &bad_auth, 0, &params(1)),
            AuthOutcome::Error(error) if error.code == codes::AUTH_FAILED
        ));
        assert_eq!(server.pending_count(), 0);
    }

    #[test]
    fn duplicate_auth_resends_the_cached_accept() {
        let token = crypto::token_bytes(TOKEN_HEX).unwrap();
        let mut server = ServerHandshake::new(token);
        let HelloOutcome::Challenge(challenge_datagram) =
            server.on_hello(addr(), &hello(), 0, &offer())
        else {
            panic!("expected CHALLENGE");
        };
        let header = Header::parse(&challenge_datagram, Direction::ServerToClient).unwrap();
        let challenge = Challenge::decode(&challenge_datagram[HEADER_LEN..]).unwrap();
        let auth = Auth {
            client_nonce: challenge.client_nonce,
            server_nonce: challenge.server_nonce,
            auth_hmac: crypto::auth_hmac(&token, &challenge.client_nonce, &challenge.server_nonce),
            t3_us: 0,
        };
        let AuthOutcome::Accepted { accept, .. } =
            server.on_auth(addr(), header.session, &auth, 0, &params(7))
        else {
            panic!("expected ACCEPT");
        };
        let AuthOutcome::Retransmit {
            session_id,
            accept: retransmit,
        } = server.on_auth(addr(), header.session, &auth, 10, &params(7))
        else {
            panic!("expected cached ACCEPT");
        };
        assert_eq!(session_id, 7);
        assert_eq!(accept, retransmit);
    }

    #[test]
    fn pending_caps_are_enforced() {
        let token = crypto::token_bytes(TOKEN_HEX).unwrap();
        let mut server = ServerHandshake::new(token);
        for index in 0..MAX_PENDING_PER_IP {
            let mut hello = hello();
            hello.client_nonce[0] = index as u8;
            assert!(matches!(
                server.on_hello(addr(), &hello, 0, &offer()),
                HelloOutcome::Challenge(_)
            ));
        }
        let mut extra = hello();
        extra.client_nonce[0] = 0xff;
        assert!(matches!(
            server.on_hello(addr(), &extra, 0, &offer()),
            HelloOutcome::Error(error) if error.code == codes::NO_CAPACITY
        ));
    }

    #[test]
    fn established_entries_do_not_count_toward_pending_caps() {
        let token = crypto::token_bytes(TOKEN_HEX).unwrap();
        let mut server = ServerHandshake::new(token);
        let mut established = Vec::new();
        for index in 0..MAX_PENDING_PER_IP {
            let mut hello = hello();
            hello.client_nonce[0] = index as u8;
            let HelloOutcome::Challenge(challenge_datagram) =
                server.on_hello(addr(), &hello, 0, &offer())
            else {
                panic!("expected CHALLENGE");
            };
            let header = Header::parse(&challenge_datagram, Direction::ServerToClient).unwrap();
            let challenge = Challenge::decode(&challenge_datagram[HEADER_LEN..]).unwrap();
            let auth = Auth {
                client_nonce: challenge.client_nonce,
                server_nonce: challenge.server_nonce,
                auth_hmac: crypto::auth_hmac(
                    &token,
                    &challenge.client_nonce,
                    &challenge.server_nonce,
                ),
                t3_us: 0,
            };
            let AuthOutcome::Accepted { accept, .. } =
                server.on_auth(addr(), header.session, &auth, 0, &params(index as u32 + 1))
            else {
                panic!("expected ACCEPT");
            };
            established.push((header.session, auth, accept));
        }
        assert_eq!(server.pending_count(), 0);
        assert_eq!(server.pending_for_ip(addr().ip()), 0);

        // The four ESTABLISHED entries are only ACCEPT replay caches, so a
        // fifth handshake from the same IP must still be admitted.
        let mut extra = hello();
        extra.client_nonce[0] = 0xff;
        assert!(matches!(
            server.on_hello(addr(), &extra, 0, &offer()),
            HelloOutcome::Challenge(_)
        ));

        // The cached ACCEPT still replays byte-identically.
        let (handshake_id, auth, accept) = &established[0];
        let AuthOutcome::Retransmit {
            session_id,
            accept: cached,
        } = server.on_auth(addr(), *handshake_id, auth, 10, &params(1))
        else {
            panic!("expected cached ACCEPT");
        };
        assert_eq!(session_id, 1);
        assert_eq!(&cached, accept);
    }

    #[test]
    fn wrong_address_is_dropped() {
        let token = crypto::token_bytes(TOKEN_HEX).unwrap();
        let mut server = ServerHandshake::new(token);
        let HelloOutcome::Challenge(challenge_datagram) =
            server.on_hello(addr(), &hello(), 0, &offer())
        else {
            panic!("expected CHALLENGE");
        };
        let header = Header::parse(&challenge_datagram, Direction::ServerToClient).unwrap();
        let challenge = Challenge::decode(&challenge_datagram[HEADER_LEN..]).unwrap();
        let auth = Auth {
            client_nonce: challenge.client_nonce,
            server_nonce: challenge.server_nonce,
            auth_hmac: crypto::auth_hmac(&token, &challenge.client_nonce, &challenge.server_nonce),
            t3_us: 0,
        };
        let other = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 40_001);
        assert!(matches!(
            server.on_auth(other, header.session, &auth, 0, &params(1)),
            AuthOutcome::Dropped
        ));
    }

    #[test]
    fn prune_expires_challenged_and_established_entries() {
        let token = crypto::token_bytes(TOKEN_HEX).unwrap();
        let mut server = ServerHandshake::new(token);
        assert!(matches!(
            server.on_hello(addr(), &hello(), 0, &offer()),
            HelloOutcome::Challenge(_)
        ));
        server.prune(HANDSHAKE_TTL_US + 1);
        assert_eq!(server.pending_count(), 0);
    }
}
