//! ABP/1 UDP server: handshake, control, audio fanout, retransmit cache, and
//! session lifetime. The wire format lives in `audiobridge-abp`; this module
//! owns the socket and the clock.

use crate::{
    capture::mono_now_us, metrics::AbpMetrics, pump::EncodedFrame, rate_limit::RateLimiter,
};
use audiobridge_abp::{
    crypto,
    handshake::{AcceptParams, AuthOutcome, HelloOutcome, MAX_SESSIONS, Offer, ServerHandshake},
    header::{Direction, HEADER_LEN, Header, Kind, MAX_PLAINTEXT},
    packet::{self, Auth, Bye, Hello, Keepalive, KeepaliveAck, Nack, bye, codes},
    session::Session,
};
use audiobridge_core::LatencyMode;
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{net::UdpSocket, sync::mpsc};

/// Keepalive expiry (§0): three missed 5 s keepalives.
const EXPIRY_US: u64 = 15_000_000;
/// Key lifetime cap (§0).
const SESSION_LIFETIME_US: u64 = 43_200_000_000;
/// HELLO allowance per IP per minute; the 11th attempt blocks for a minute.
const HELLO_LIMIT: u32 = 11;
/// AUTH failures per IP per minute.
const AUTH_LIMIT: u32 = 5;
const LIMIT_WINDOW: Duration = Duration::from_secs(60);
const LIMIT_BLOCK: Duration = Duration::from_secs(60);
const RECEIVE_BUFFER: usize = 2048;
const MAX_TRACKED_IPS: usize = 4096;
/// Minimum spacing between throttled drop/send-error log lines.
const DROP_LOG_INTERVAL: Duration = Duration::from_secs(5);

/// Everything the UDP server needs from the daemon.
pub struct AbpContext {
    pub token: [u8; 32],
    pub origin_us: Arc<AtomicU64>,
    pub generation: Arc<AtomicU64>,
    pub mode: Arc<RwLock<LatencyMode>>,
    pub secure: bool,
    pub frames: mpsc::Receiver<EncodedFrame>,
    pub clients: Arc<AtomicU64>,
    pub metrics: Arc<AbpMetrics>,
}

/// Counters and the bound port, stored in `AppState` for `/api/status`.
#[derive(Clone)]
pub struct AbpHandle {
    pub port: u16,
    pub clients: Arc<AtomicU64>,
    pub metrics: Arc<AbpMetrics>,
}

struct Server {
    handshake: ServerHandshake,
    sessions: HashMap<u32, Session>,
    mode: Arc<RwLock<LatencyMode>>,
    secure: bool,
    origin_us: Arc<AtomicU64>,
    generation: Arc<AtomicU64>,
    clients: Arc<AtomicU64>,
    metrics: Arc<AbpMetrics>,
    hello_limiter: RateLimiter,
    auth_limiter: RateLimiter,
    error_times: Mutex<HashMap<IpAddr, Instant>>,
    fallback_session_id: u32,
    last_drop_log: Option<Instant>,
}

/// Run the ABP server until the task is cancelled.
pub async fn serve(socket: UdpSocket, ctx: AbpContext) -> anyhow::Result<()> {
    let AbpContext {
        token,
        origin_us,
        generation,
        mode,
        secure,
        mut frames,
        clients,
        metrics,
    } = ctx;
    let mut server = Server {
        handshake: ServerHandshake::new(token),
        sessions: HashMap::new(),
        mode,
        secure,
        origin_us,
        generation,
        clients,
        metrics,
        hello_limiter: RateLimiter::with_limits(HELLO_LIMIT, LIMIT_WINDOW, LIMIT_BLOCK),
        auth_limiter: RateLimiter::with_limits(AUTH_LIMIT, LIMIT_WINDOW, LIMIT_BLOCK),
        error_times: Mutex::new(HashMap::new()),
        fallback_session_id: 0,
        last_drop_log: None,
    };
    let mut buffer = vec![0u8; RECEIVE_BUFFER];
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut frames_open = true;
    loop {
        tokio::select! {
            received = socket.recv_from(&mut buffer) => match received {
                Ok((length, addr)) => server.handle_datagram(&socket, &buffer[..length], addr).await,
                Err(error) => {
                    tracing::warn!(%error, "ABP receive failed");
                    server.metrics.last_error(&format!("receive failed: {error}"));
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            },
            frame = frames.recv(), if frames_open => match frame {
                Some(frame) => server.handle_frame(&socket, &frame),
                None => frames_open = false,
            },
            _ = tick.tick() => server.tick(&socket).await,
        }
    }
}

impl Server {
    async fn handle_datagram(&mut self, socket: &UdpSocket, data: &[u8], addr: SocketAddr) {
        self.metrics.datagram_received();
        let header = match Header::parse(data, Direction::ClientToServer) {
            Ok(header) => header,
            Err(error) => {
                // Diagnostic peek only (kind byte), not validation: a HELLO
                // that fails header/payload checks still counts as received
                // and as a parse drop, so "no datagrams" stays distinguishable
                // from "HELLO arrived malformed".
                if looks_like_hello(data) {
                    self.metrics.hello_received();
                    self.metrics.hello_dropped_parse();
                    self.log_throttled_drop("hello_parse", addr, data.len(), &error.to_string());
                }
                return;
            }
        };
        match header.kind {
            Kind::Hello => {
                self.metrics.hello_received();
                if header.session != 0 || header.seq != 0 || header.timestamp != 0 {
                    self.metrics.hello_dropped_parse();
                    self.log_throttled_drop(
                        "hello_parse",
                        addr,
                        data.len(),
                        "nonzero HELLO header field",
                    );
                    return;
                }
                self.on_hello(socket, data, addr).await;
            }
            Kind::Auth => {
                if header.session == 0 || header.seq != 0 || header.timestamp != 0 {
                    return;
                }
                self.on_auth(socket, data, header, addr).await;
            }
            Kind::Keepalive | Kind::Nack | Kind::Bye => {
                if header.seq != 0 || header.timestamp == 0 {
                    return;
                }
                self.on_control(socket, data, header, addr).await;
            }
            _ => {}
        }
    }

    async fn on_hello(&mut self, socket: &UdpSocket, data: &[u8], addr: SocketAddr) {
        if !self.allow_hello(addr.ip()) {
            self.metrics.hello_dropped_limit();
            self.log_throttled_drop("hello_limit", addr, data.len(), "HELLO rate limited");
            return;
        }
        let Some(hello) = Hello::decode(&data[HEADER_LEN..]) else {
            self.metrics.hello_dropped_parse();
            self.log_throttled_drop("hello_parse", addr, data.len(), "HELLO decode failed");
            return;
        };
        let now = mono_now_us();
        let offer = Offer {
            mode: mode_code(read_mode(&self.mode)),
            frame_ms: read_mode(&self.mode).frame_ms(),
            flags: self.offer_flags(),
            epoch_hint_us: self.current_epoch(now),
        };
        match self.handshake.on_hello(addr, &hello, now, &offer) {
            HelloOutcome::Challenge(datagram) => {
                self.send_datagram(socket, addr, &datagram).await;
            }
            HelloOutcome::Error(error) => {
                if error.code == codes::NO_CAPACITY {
                    self.metrics.hello_dropped_capacity();
                    self.log_throttled_drop(
                        "hello_capacity",
                        addr,
                        data.len(),
                        "handshake capacity exhausted",
                    );
                } else {
                    self.metrics.hello_dropped_other();
                    self.log_throttled_drop(
                        "hello_error",
                        addr,
                        data.len(),
                        &format!("HELLO rejected with error code {:#06x}", error.code),
                    );
                }
                self.send_error(socket, addr, error).await;
            }
            HelloOutcome::Dropped => {
                self.metrics.hello_dropped_other();
                self.log_throttled_drop("hello_other", addr, data.len(), "handshake dropped HELLO");
            }
        }
    }

    async fn on_auth(&mut self, socket: &UdpSocket, data: &[u8], header: Header, addr: SocketAddr) {
        let Some(auth) = Auth::decode(&data[HEADER_LEN..]) else {
            return;
        };
        let now = mono_now_us();
        let mode = read_mode(&self.mode);
        let capacity = self.sessions.len() < MAX_SESSIONS;
        let session_id = self.allocate_session_id();
        let origin = self.origin_us.load(Ordering::Relaxed);
        let ts_base = accept_ts_base(now, origin);
        let params = AcceptParams {
            session_id,
            ts_base,
            capture_origin_us: origin,
            mode: mode_code(mode),
            frame_ms: mode.frame_ms(),
            capacity,
        };
        match self
            .handshake
            .on_auth(addr, header.session, &auth, now, &params)
        {
            AuthOutcome::Accepted {
                keys,
                session_id,
                accept,
            } => {
                self.auth_limiter.clear(addr.ip());
                self.evict_addr(addr);
                let generation = self.generation.load(Ordering::Relaxed);
                self.sessions.insert(
                    session_id,
                    Session::new(session_id, addr, keys, generation, params.ts_base, now),
                );
                self.clients.fetch_add(1, Ordering::Relaxed);
                self.metrics.set_sessions(self.sessions.len() as u64);
                self.metrics.handshake();
                self.send_datagram(socket, addr, &accept).await;
            }
            AuthOutcome::Retransmit { session_id, accept } => {
                if self.sessions.contains_key(&session_id) {
                    self.send_datagram(socket, addr, &accept).await;
                } else {
                    self.handshake.forget(header.session);
                    let error = audiobridge_abp::packet::ErrorPacket::new(
                        codes::UNKNOWN_HANDSHAKE,
                        0,
                        1,
                        1,
                        "handshake unknown or expired",
                    );
                    self.send_error(socket, addr, error).await;
                }
            }
            AuthOutcome::Error(error) => {
                if error.code == codes::AUTH_FAILED {
                    self.metrics.auth_failure();
                    if self.allow_auth_failure(addr.ip()) {
                        self.send_error(socket, addr, error).await;
                    }
                } else {
                    self.send_error(socket, addr, error).await;
                }
            }
            AuthOutcome::Dropped => {}
        }
    }

    async fn on_control(
        &mut self,
        socket: &UdpSocket,
        data: &[u8],
        header: Header,
        addr: SocketAddr,
    ) {
        let now = mono_now_us();
        let mut bye = false;
        {
            let Some(session) = self.sessions.get_mut(&header.session) else {
                return;
            };
            if session.addr != addr {
                return;
            }
            let Ok(header_bytes) = <[u8; HEADER_LEN]>::try_from(&data[..HEADER_LEN]) else {
                return;
            };
            let Ok(plaintext) =
                crypto::open(&session.keys.ctrl_c2s, &header_bytes, &data[HEADER_LEN..])
            else {
                self.metrics.last_error("control AEAD open failed");
                return;
            };
            // The tag verified; only now may the replay window advance (§1.4).
            if !session.ctrl_window.accept(header.timestamp) {
                return;
            }
            session.last_seen_us = now;
            match header.kind {
                Kind::Keepalive => {
                    let Some(keepalive) = Keepalive::decode(&plaintext) else {
                        return;
                    };
                    let counter = session.next_ctrl();
                    let payload = KeepaliveAck {
                        t0_echo: keepalive.t0_us,
                        t1_us: now,
                        t2_us: now,
                    }
                    .encode();
                    let Some(control_header) = packet::header(
                        Kind::KeepaliveAck,
                        session.session_id,
                        0,
                        counter,
                        payload.len(),
                    ) else {
                        return;
                    };
                    if let Ok(datagram) =
                        crypto::seal(&session.keys.ctrl_s2c, &control_header, &payload)
                    {
                        match socket.send_to(&datagram, addr).await {
                            Ok(_) => {
                                self.metrics.packet_sent(datagram.len());
                                self.metrics.reply_sent();
                            }
                            Err(error) => {
                                self.metrics.send_failed();
                                self.metrics.last_error(&format!("send failed: {error}"))
                            }
                        }
                    }
                }
                Kind::Nack => {
                    let Some(nack) = Nack::decode(&plaintext) else {
                        return;
                    };
                    self.metrics.nack();
                    let mut resent = 0u64;
                    for seq in nack.seqs {
                        if let Some(datagram) = session.retransmit(seq) {
                            match socket.send_to(datagram, addr).await {
                                Ok(_) => {
                                    self.metrics.packet_sent(datagram.len());
                                    self.metrics.reply_sent();
                                }
                                Err(error) => {
                                    self.metrics.send_failed();
                                    self.metrics.last_error(&format!("send failed: {error}"))
                                }
                            }
                            resent += 1;
                        }
                    }
                    self.metrics.retransmits(resent);
                }
                Kind::Bye => {
                    let _ = Bye::decode(&plaintext);
                    bye = true;
                }
                _ => {}
            }
        }
        if bye {
            self.drop_session(header.session);
        }
    }

    fn handle_frame(&mut self, socket: &UdpSocket, frame: &EncodedFrame) {
        if self.sessions.is_empty() {
            return;
        }
        if frame.data.is_empty() || frame.data.len() > MAX_PLAINTEXT {
            self.metrics.dropped_frame();
            return;
        }
        let media_ts = packet::media_timestamp(frame.timestamp_us);
        let generation = self.generation.load(Ordering::Relaxed);
        let mut stale = Vec::new();
        for (&session_id, session) in self.sessions.iter_mut() {
            if session.generation != generation {
                stale.push(session_id);
                continue;
            }
            let Some(wire_ts) = session.wire_timestamp(media_ts) else {
                continue;
            };
            let seq = session.allocate_seq();
            let Some(header) =
                packet::header(Kind::Audio, session_id, seq, wire_ts, frame.data.len())
            else {
                self.metrics.dropped_frame();
                continue;
            };
            let Ok(datagram) = crypto::seal(&session.keys.audio, &header, &frame.data) else {
                self.metrics.last_error("audio seal failed");
                self.metrics.dropped_frame();
                continue;
            };
            session.remember_audio(seq, &datagram);
            match socket.try_send_to(&datagram, session.addr) {
                Ok(_) => self.metrics.packet_sent(datagram.len()),
                Err(_) => self.metrics.dropped_frame(),
            }
        }
        for session_id in stale {
            self.send_bye(socket, session_id, bye::CAPTURE_RESET, "capture reset");
            self.drop_session(session_id);
        }
    }

    async fn tick(&mut self, socket: &UdpSocket) {
        let now = mono_now_us();
        self.handshake.prune(now);
        let generation = self.generation.load(Ordering::Relaxed);
        let mut expired = Vec::new();
        for (&session_id, session) in &self.sessions {
            if session.generation != generation {
                expired.push((session_id, bye::CAPTURE_RESET, "capture reset"));
            } else if now.saturating_sub(session.last_seen_us) > EXPIRY_US {
                expired.push((session_id, bye::IDLE_TIMEOUT, "idle timeout"));
            } else if now.saturating_sub(session.established_us) > SESSION_LIFETIME_US {
                expired.push((session_id, bye::REKEY_REQUIRED, "rekey required"));
            }
        }
        for (session_id, reason, detail) in expired {
            self.send_bye(socket, session_id, reason, detail);
            self.drop_session(session_id);
        }
        if let Ok(mut times) = self.error_times.lock() {
            times.retain(|_, at| at.elapsed() < Duration::from_secs(60));
            if times.len() > MAX_TRACKED_IPS {
                times.clear();
            }
        }
    }

    fn send_bye(&mut self, socket: &UdpSocket, session_id: u32, reason: u16, detail: &str) {
        let Some(session) = self.sessions.get_mut(&session_id) else {
            return;
        };
        let Some(payload) = Bye::new(reason, detail).encode() else {
            return;
        };
        let counter = session.next_ctrl();
        let Some(header) = packet::header(Kind::Bye, session_id, 0, counter, payload.len()) else {
            return;
        };
        let Ok(datagram) = crypto::seal(&session.keys.ctrl_s2c, &header, &payload) else {
            self.metrics.last_error("bye seal failed");
            return;
        };
        match socket.try_send_to(&datagram, session.addr) {
            Ok(_) => self.metrics.packet_sent(datagram.len()),
            Err(_) => self.metrics.dropped_frame(),
        }
    }

    async fn send_datagram(&mut self, socket: &UdpSocket, addr: SocketAddr, datagram: &[u8]) {
        match socket.send_to(datagram, addr).await {
            Ok(_) => {
                self.metrics.packet_sent(datagram.len());
                self.metrics.reply_sent();
            }
            Err(error) => {
                self.metrics.send_failed();
                self.metrics.last_error(&format!("send failed: {error}"));
                self.log_throttled_drop("send_error", addr, datagram.len(), &error.to_string());
            }
        }
    }

    /// Log an unexpected drop at most once per `DROP_LOG_INTERVAL`, with the
    /// receive counters so one line shows whether HELLOs arrive at all.
    fn log_throttled_drop(&mut self, reason: &str, addr: SocketAddr, len: usize, detail: &str) {
        let now = Instant::now();
        if !drop_log_due(self.last_drop_log, now) {
            return;
        }
        self.last_drop_log = Some(now);
        let snapshot = self.metrics.snapshot();
        tracing::warn!(
            %addr,
            len,
            reason,
            detail,
            datagrams_received = snapshot.datagrams_received,
            hellos_received = snapshot.hellos_received,
            hellos_dropped_parse = snapshot.hellos_dropped_parse,
            hellos_dropped_limit = snapshot.hellos_dropped_limit,
            hellos_dropped_capacity = snapshot.hellos_dropped_capacity,
            hellos_dropped_other = snapshot.hellos_dropped_other,
            replies_sent = snapshot.replies_sent,
            send_errors = snapshot.send_errors,
            "ABP datagram dropped or send failed"
        );
    }

    async fn send_error(
        &mut self,
        socket: &UdpSocket,
        addr: SocketAddr,
        error: audiobridge_abp::packet::ErrorPacket,
    ) {
        if !self.error_allowed(addr.ip()) {
            return;
        }
        if let Some(datagram) = error.datagram() {
            self.send_datagram(socket, addr, &datagram).await;
        }
    }

    fn allow_hello(&mut self, ip: IpAddr) -> bool {
        if self.hello_limiter.blocked(ip).is_some() {
            return false;
        }
        // The limiter counts every HELLO as an event; with limit 11 the first
        // ten are allowed and the eleventh blocks for a minute.
        self.hello_limiter.record_failure(ip).is_none()
    }

    fn allow_auth_failure(&mut self, ip: IpAddr) -> bool {
        if self.auth_limiter.blocked(ip).is_some() {
            return false;
        }
        // Respond on failures 1..=5; the fifth sets the block and is the last
        // AUTH_FAILED the client sees for a minute.
        let _ = self.auth_limiter.record_failure(ip);
        true
    }

    fn error_allowed(&mut self, ip: IpAddr) -> bool {
        let now = Instant::now();
        let Ok(mut times) = self.error_times.lock() else {
            return false;
        };
        match times.get(&ip) {
            Some(last) if now.duration_since(*last) < Duration::from_secs(1) => false,
            _ => {
                times.insert(ip, now);
                true
            }
        }
    }

    fn evict_addr(&mut self, addr: SocketAddr) {
        let stale: Vec<u32> = self
            .sessions
            .iter()
            .filter(|(_, session)| session.addr == addr)
            .map(|(session_id, _)| *session_id)
            .collect();
        for session_id in stale {
            self.drop_session(session_id);
        }
    }

    fn drop_session(&mut self, session_id: u32) {
        if self.sessions.remove(&session_id).is_some() {
            self.clients.fetch_sub(1, Ordering::Relaxed);
            self.metrics.set_sessions(self.sessions.len() as u64);
        }
    }

    fn allocate_session_id(&mut self) -> u32 {
        for _ in 0..32 {
            let mut bytes = [0u8; 4];
            if crypto::fill_random(&mut bytes).is_err() {
                continue;
            }
            let session_id = u32::from_be_bytes(bytes);
            if session_id != 0 && !self.sessions.contains_key(&session_id) {
                return session_id;
            }
        }
        loop {
            self.fallback_session_id = self.fallback_session_id.wrapping_add(1);
            let session_id = self.fallback_session_id;
            if session_id != 0 && !self.sessions.contains_key(&session_id) {
                return session_id;
            }
        }
    }

    fn current_epoch(&self, now_us: u64) -> u64 {
        let origin = self.origin_us.load(Ordering::Relaxed);
        packet::stream_epoch_us(origin, accept_ts_base(now_us, origin))
    }

    fn offer_flags(&self) -> u8 {
        let mut flags = packet::CHALLENGE_FLAG_AUDIO | packet::CHALLENGE_FLAG_NACK;
        if self.secure {
            flags |= packet::CHALLENGE_FLAG_TLS;
        }
        flags
    }
}

/// Diagnostic only: byte 3 is the HELLO kind (§1.2). Never used to accept a
/// packet; lets parse-failed HELLO attempts show up in the counters.
fn looks_like_hello(data: &[u8]) -> bool {
    data.get(3) == Some(&Kind::Hello.as_u8())
}

fn drop_log_due(last: Option<Instant>, now: Instant) -> bool {
    match last {
        None => true,
        Some(last) => now.duration_since(last) >= DROP_LOG_INTERVAL,
    }
}

fn read_mode(mode: &RwLock<LatencyMode>) -> LatencyMode {
    *mode.read().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `ts_base = round((now − capture_origin) * 48 / 1000)` at ACCEPT (§4.3).
fn accept_ts_base(now_us: u64, origin_us: u64) -> u64 {
    packet::media_timestamp(now_us.saturating_sub(origin_us))
}

fn mode_code(mode: LatencyMode) -> u8 {
    match mode {
        LatencyMode::Low => 0,
        LatencyMode::Balanced => 1,
        LatencyMode::Music => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use audiobridge_abp::packet;
    use std::net::{IpAddr, Ipv4Addr};

    fn test_server() -> Server {
        Server {
            handshake: ServerHandshake::new([1u8; 32]),
            sessions: HashMap::new(),
            mode: Arc::new(RwLock::new(LatencyMode::Balanced)),
            secure: false,
            origin_us: Arc::new(AtomicU64::new(0)),
            generation: Arc::new(AtomicU64::new(0)),
            clients: Arc::new(AtomicU64::new(0)),
            metrics: Arc::new(AbpMetrics::new()),
            hello_limiter: RateLimiter::with_limits(HELLO_LIMIT, LIMIT_WINDOW, LIMIT_BLOCK),
            auth_limiter: RateLimiter::with_limits(AUTH_LIMIT, LIMIT_WINDOW, LIMIT_BLOCK),
            error_times: Mutex::new(HashMap::new()),
            fallback_session_id: 0,
            last_drop_log: None,
        }
    }

    fn hello_datagram() -> Vec<u8> {
        Hello {
            client_nonce: [7u8; 16],
            t0_us: 1_000_000,
            proto_min: 1,
            proto_max: 1,
            mode: 1,
            flags: 3,
            name: "iPhone".to_owned(),
        }
        .datagram()
        .expect("valid HELLO")
    }

    #[test]
    fn accept_ts_base_rounds_from_the_capture_origin() {
        let origin = 983_040;
        assert_eq!(accept_ts_base(origin + 10_416, origin), 500);
        assert_eq!(accept_ts_base(origin + 10_417, origin), 500);
        assert_eq!(accept_ts_base(origin + 10_400, origin), 499);

        let ts_base = accept_ts_base(origin + 10_416, origin);
        assert_eq!(packet::stream_epoch_us(origin, ts_base), origin + 10_416);
        assert_eq!(packet::wire_timestamp(500, ts_base), Some(0));
        assert_eq!(packet::wire_timestamp(980, ts_base), Some(480));
        assert_eq!(packet::wire_timestamp(499, ts_base), None);
    }

    #[test]
    fn first_hello_is_allowed_and_the_eleventh_is_rate_limited() {
        let mut server = test_server();
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        for _ in 0..10 {
            assert!(server.allow_hello(ip));
        }
        assert!(!server.allow_hello(ip));
        assert!(!server.allow_hello(ip));
    }

    #[test]
    fn hello_peek_and_drop_throttle_are_bounded() {
        assert!(looks_like_hello(&hello_datagram()));
        let mut auth = hello_datagram();
        auth[3] = Kind::Auth.as_u8();
        assert!(!looks_like_hello(&auth));
        assert!(!looks_like_hello(&[]));
        assert!(!looks_like_hello(&[0xab, 0x50, 1]));

        let now = Instant::now();
        assert!(drop_log_due(None, now));
        assert!(!drop_log_due(Some(now), now));
        assert!(!drop_log_due(Some(now), now + Duration::from_secs(4)));
        assert!(drop_log_due(Some(now), now + DROP_LOG_INTERVAL));
    }

    #[tokio::test]
    async fn loopback_hello_replies_and_counts_parse_drops() {
        let mut server = test_server();
        let socket = UdpSocket::bind("127.0.0.1:0").await.expect("server socket");
        let client = UdpSocket::bind("127.0.0.1:0").await.expect("client socket");
        let client_addr = client.local_addr().expect("client addr");

        server
            .handle_datagram(&socket, &hello_datagram(), client_addr)
            .await;
        let mut buffer = [0u8; 2048];
        let (len, _) = tokio::time::timeout(Duration::from_secs(2), client.recv_from(&mut buffer))
            .await
            .expect("CHALLENGE arrives")
            .expect("recv CHALLENGE");
        let header =
            Header::parse(&buffer[..len], Direction::ServerToClient).expect("CHALLENGE header");
        assert_eq!(header.kind, Kind::Challenge);

        // Truncated HELLO: parse fails, but the attempt must still count.
        let mut truncated = hello_datagram();
        truncated.pop();
        server
            .handle_datagram(&socket, &truncated, client_addr)
            .await;

        // Non-HELLO junk counts as a datagram only.
        server
            .handle_datagram(&socket, &[0u8; 40], client_addr)
            .await;

        let snapshot = server.metrics.snapshot();
        assert_eq!(snapshot.datagrams_received, 3);
        assert_eq!(snapshot.hellos_received, 2);
        assert_eq!(snapshot.hellos_dropped_parse, 1);
        assert_eq!(snapshot.hellos_dropped_limit, 0);
        assert_eq!(snapshot.hellos_dropped_capacity, 0);
        assert_eq!(snapshot.hellos_dropped_other, 0);
        assert_eq!(snapshot.replies_sent, 1);
        assert_eq!(snapshot.send_errors, 0);
    }
}
