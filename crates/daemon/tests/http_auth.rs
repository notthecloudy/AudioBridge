//! End-to-end checks for the daemon's authentication middleware and rate
//! limiter, plus the ABP/1 UDP loopback handshake. The daemon is spawned as a
//! real process so the router wiring, `ConnectInfo` extraction, static token
//! file handling, and UDP server startup are exercised together.

use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream, UdpSocket},
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const SPAWN_ATTEMPTS: u32 = 3;

struct Daemon {
    child: Child,
    dir: PathBuf,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Response {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

fn spawn_daemon(label: &str) -> (Daemon, u16) {
    spawn_daemon_with(label, &[], "0")
}

fn spawn_daemon_with(label: &str, extra_args: &[&str], no_auth_env: &str) -> (Daemon, u16) {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "audiobridge-http-auth-{label}-{}-{unique}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    let token_path = dir.join("token");
    fs::write(&token_path, format!("{TOKEN}\n")).unwrap();

    for attempt in 0..SPAWN_ATTEMPTS {
        // A fresh port per attempt avoids racing a listener that grabbed the
        // previous one between our probe and the daemon's bind.
        let port = free_port();
        let mut child = Command::new(env!("CARGO_BIN_EXE_audiobridge-daemon"))
            .arg("--bind")
            .arg("127.0.0.1")
            .arg("--port")
            .arg(port.to_string())
            .arg("--audio-port")
            .arg("0")
            .arg("--static-token")
            .args(extra_args)
            .env("AUDIOBRIDGE_NO_AUTH", no_auth_env)
            .env("AUDIOBRIDGE_TOKEN_FILE", &token_path)
            .env("AUDIOBRIDGE_STATIC_TOKEN", "1")
            .env("AUDIOBRIDGE_CONFIG", dir.join("config.toml"))
            .env("AUDIOBRIDGE_MDNS", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn audiobridge-daemon");
        if child.try_wait().expect("poll daemon").is_some() {
            let _ = child.wait();
            continue;
        }
        if wait_until_listening(&mut child, port) {
            return (Daemon { child, dir }, port);
        }
        let _ = child.kill();
        let _ = child.wait();
        eprintln!(
            "audiobridge-daemon attempt {} of {SPAWN_ATTEMPTS} on port {port} failed",
            attempt + 1
        );
    }

    let _ = fs::remove_dir_all(&dir);
    panic!("daemon failed to start after {SPAWN_ATTEMPTS} attempts");
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().unwrap().port()
}

/// Probes with the token so a stale listener on a reused port cannot pass for
/// the daemon under test.
fn wait_until_listening(child: &mut Child, port: u16) -> bool {
    for _ in 0..150 {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return false,
            Ok(None) => {}
        }
        if let Some(response) = try_http_timeout(
            port,
            "GET",
            &format!("/api/status?token={TOKEN}"),
            None,
            Duration::from_secs(1),
        ) && response.status == 200
        {
            return true;
        }
        thread::sleep(Duration::from_millis(100));
    }
    false
}

fn try_http(port: u16, method: &str, path: &str, body: Option<&str>) -> Option<Response> {
    try_http_timeout(port, method, path, body, Duration::from_secs(10))
}

fn try_http_timeout(
    port: u16,
    method: &str,
    path: &str,
    body: Option<&str>,
    timeout: Duration,
) -> Option<Response> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
    stream.set_read_timeout(Some(timeout)).ok()?;
    let body = body.unwrap_or("");
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    if !body.is_empty() {
        request.push_str("Content-Type: application/json\r\n");
    }
    request.push_str("\r\n");
    request.push_str(body);
    stream.write_all(request.as_bytes()).ok()?;
    let mut raw = String::new();
    stream.read_to_string(&mut raw).ok()?;
    Some(parse_response(&raw))
}

fn http(port: u16, method: &str, path: &str, body: Option<&str>) -> Response {
    try_http(port, method, path, body).expect("HTTP request to daemon")
}

/// Status line only, without reading the body to the end: `/stream.wav` is an
/// endless stream when capture is available, so `read_to_string` would block.
fn http_status_only(port: u16, path: &str) -> u16 {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect to daemon");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("set read timeout");
    stream
        .write_all(
            format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .expect("write request");
    let mut raw = Vec::new();
    let mut buffer = [0u8; 1024];
    while !raw.windows(4).any(|window| window == b"\r\n\r\n") {
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(count) => raw.extend_from_slice(&buffer[..count]),
        }
    }
    let text = String::from_utf8_lossy(&raw);
    text.split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .expect("status line")
}

fn parse_response(raw: &str) -> Response {
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((raw, ""));
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .expect("status line");
    let headers = lines
        .filter_map(|line| {
            line.split_once(':')
                .map(|(key, value)| (key.to_owned(), value.trim().to_owned()))
        })
        .collect();
    Response {
        status,
        headers,
        body: body.to_owned(),
    }
}

fn recv_abp(socket: &UdpSocket) -> Vec<u8> {
    let mut buffer = [0u8; 2048];
    let (length, _) = socket.recv_from(&mut buffer).expect("receive ABP datagram");
    buffer[..length].to_vec()
}

#[test]
fn static_routes_are_public_and_api_requires_a_token() {
    let (_daemon, port) = spawn_daemon("auth");

    let index = http(port, "GET", "/", None);
    assert_eq!(index.status, 200, "index should be public");
    assert!(
        index.body.contains("<div id=\"root\"") || index.body.contains("type=\"module\""),
        "index should be the embedded frontend shell: {}",
        &index.body[..index.body.len().min(200)]
    );
    assert_eq!(index.header("cache-control"), Some("no-store"));

    let service_worker = http(port, "GET", "/sw.js", None);
    assert_eq!(service_worker.status, 200);
    assert!(
        service_worker
            .header("content-type")
            .is_some_and(|value| value.contains("javascript")),
        "sw.js must be served as javascript: {:?}",
        service_worker.header("content-type")
    );
    assert_eq!(service_worker.header("cache-control"), Some("no-store"));

    // The hashed asset referenced by index.html gets immutable caching.
    if let Some(start) = index.body.find("/assets/") {
        let rest = &index.body[start..];
        let end = rest.find(['"', '\'']).unwrap_or(rest.len());
        let asset = http(port, "GET", &rest[..end], None);
        assert_eq!(asset.status, 200, "embedded asset should be public");
        assert_eq!(
            asset.header("cache-control"),
            Some("public, max-age=31536000, immutable")
        );
    }

    // SPA fallback: unknown non-API paths serve the shell; unknown API paths 404.
    let spa = http(port, "GET", "/some/client/route", None);
    assert_eq!(spa.status, 200);
    assert!(spa.body.contains("<div id=\"root\""));
    let unknown_api = http(port, "GET", "/api/unknown", None);
    assert_eq!(unknown_api.status, 404);

    let unauthorized = http(port, "GET", "/api/status", None);
    assert_eq!(unauthorized.status, 401);
    assert_eq!(unauthorized.header("cache-control"), Some("no-store"));
    assert_eq!(unauthorized.header("www-authenticate"), Some("Bearer"));

    let status = http(port, "GET", &format!("/api/status?token={TOKEN}"), None);
    assert_eq!(status.status, 200);
    assert!(
        !status.body.contains("pairing_url"),
        "status response leaked a pairing_url: {}",
        status.body
    );
    let status_json: serde_json::Value = serde_json::from_str(&status.body).expect("status JSON");
    assert_eq!(status_json["auth_required"], true);

    let settings_without_token = http(port, "POST", "/api/settings", Some(r#"{"mode":"Low"}"#));
    assert_eq!(
        settings_without_token.status, 401,
        "auth must run before JSON extraction"
    );

    let settings_with_token = http(
        port,
        "POST",
        &format!("/api/settings?token={TOKEN}"),
        Some(r#"{"mode":"Low"}"#),
    );
    assert_eq!(settings_with_token.status, 204);

    let pair_without_token = http(port, "GET", "/pair", None);
    assert_eq!(pair_without_token.status, 401);

    let pair = http(port, "GET", &format!("/pair?token={TOKEN}"), None);
    assert_eq!(pair.status, 200);
    assert_eq!(pair.header("cache-control"), Some("no-store"));

    let ios_qr_without_token = http(port, "GET", "/pair/ios.svg", None);
    assert_eq!(ios_qr_without_token.status, 401);
    let ios_qr = http(port, "GET", &format!("/pair/ios.svg?token={TOKEN}"), None);
    assert_eq!(ios_qr.status, 200);
    assert!(ios_qr.body.contains("<svg"));
    assert_eq!(ios_qr.header("cache-control"), Some("no-store"));
}

#[test]
fn no_auth_flag_allows_status_stream_and_pair_without_token() {
    let (_daemon, port) = spawn_daemon_with("noauth-flag", &["--no-auth"], "0");

    // Enough tokenless requests to trip the secure-mode rate limiter (10).
    for _ in 0..15 {
        let status = http(port, "GET", "/api/status", None);
        assert_eq!(status.status, 200, "no-auth status must not need a token");
        assert_eq!(status.header("cache-control"), Some("no-store"));
        let json: serde_json::Value = serde_json::from_str(&status.body).expect("status JSON");
        assert_eq!(json["auth_required"], false);
    }

    // 200 when capture runs, 503 when unavailable in the test env; never 401.
    let stream_status = http_status_only(port, "/stream.wav");
    assert_ne!(
        stream_status, 401,
        "no-auth stream must not require a token"
    );
    assert_ne!(stream_status, 429, "no-auth must skip the rate limiter");
    assert!(
        stream_status == 200 || stream_status == 503,
        "unexpected /stream.wav status {stream_status}"
    );

    let pair = http(port, "GET", "/pair", None);
    assert_eq!(pair.status, 200);
    assert_eq!(pair.header("cache-control"), Some("no-store"));
    assert!(
        pair.body.contains(&format!("http://127.0.0.1:{port}/")),
        "pair page must show the plain receiver URL: {}",
        pair.body
    );
    assert!(
        !pair.body.contains("/?token="),
        "pair page browser URL must not carry a token in no-auth mode: {}",
        pair.body
    );

    // Settings are reachable tokenless too (they are behind the same gate).
    let settings = http(port, "POST", "/api/settings", Some(r#"{"mode":"Low"}"#));
    assert_eq!(settings.status, 204);
}

#[test]
fn no_auth_env_allows_status_without_token() {
    let (_daemon, port) = spawn_daemon_with("noauth-env", &[], "yes");

    let status = http(port, "GET", "/api/status", None);
    assert_eq!(status.status, 200);
    let json: serde_json::Value = serde_json::from_str(&status.body).expect("status JSON");
    assert_eq!(json["auth_required"], false);

    let stream_status = http_status_only(port, "/stream.wav");
    assert_ne!(stream_status, 401);
}

#[test]
fn repeated_auth_failures_are_rate_limited() {
    let (_daemon, port) = spawn_daemon("limit");

    let mut attempts = 0;
    let mut blocked = None;
    for _ in 0..30 {
        attempts += 1;
        let response = http(port, "GET", "/api/status", None);
        if response.status == 429 {
            assert_eq!(response.header("cache-control"), Some("no-store"));
            assert_eq!(response.header("www-authenticate"), Some("Bearer"));
            blocked = response.header("retry-after").map(str::to_owned);
            break;
        }
        assert_eq!(response.status, 401);
    }
    assert!(
        blocked.is_some(),
        "expected a 429 within {attempts} unauthenticated requests"
    );
}

#[test]
fn abp_loopback_handshake_keepalive_and_bad_token() {
    use audiobridge_abp::{
        crypto,
        header::{Direction, HEADER_LEN, Header, Kind},
        packet::{
            self, Accept, Auth, Challenge, ErrorPacket, Hello, Keepalive, KeepaliveAck, codes,
        },
    };

    let (_daemon, port) = spawn_daemon("abp");
    let status = http(port, "GET", &format!("/api/status?token={TOKEN}"), None);
    assert_eq!(status.status, 200);
    let status: serde_json::Value = serde_json::from_str(&status.body).expect("status JSON");
    let abp_port = status["abp"]["port"]
        .as_u64()
        .expect("ABP port in /api/status") as u16;

    let socket = UdpSocket::bind("127.0.0.1:0").expect("bind ABP test socket");
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("set UDP read timeout");
    let server = ("127.0.0.1", abp_port);
    let token = crypto::token_bytes(TOKEN).expect("token");

    let hello = Hello {
        client_nonce: [0x11; 16],
        t0_us: 1_000_000,
        proto_min: 1,
        proto_max: 1,
        mode: 1,
        flags: 0,
        name: "loopback".to_owned(),
    };
    socket
        .send_to(&hello.datagram().expect("HELLO datagram"), server)
        .expect("send HELLO");

    let challenge_datagram = recv_abp(&socket);
    let challenge_header =
        Header::parse(&challenge_datagram, Direction::ServerToClient).expect("CHALLENGE header");
    assert_eq!(challenge_header.kind, Kind::Challenge);
    let challenge =
        Challenge::decode(&challenge_datagram[HEADER_LEN..]).expect("CHALLENGE payload");
    assert_eq!(challenge.client_nonce, hello.client_nonce);
    assert_eq!(challenge.t0_us, hello.t0_us);

    let auth = Auth {
        client_nonce: challenge.client_nonce,
        server_nonce: challenge.server_nonce,
        auth_hmac: crypto::auth_hmac(&token, &challenge.client_nonce, &challenge.server_nonce),
        t3_us: 1_000_500,
    };
    socket
        .send_to(
            &auth
                .datagram(challenge_header.session)
                .expect("AUTH datagram"),
            server,
        )
        .expect("send AUTH");

    let accept_datagram = recv_abp(&socket);
    let accept_header =
        Header::parse(&accept_datagram, Direction::ServerToClient).expect("ACCEPT header");
    assert_eq!(accept_header.kind, Kind::Accept);
    let keys = crypto::Keys::derive(&token, &challenge.client_nonce, &challenge.server_nonce)
        .expect("derive keys");
    let accept_header_bytes: [u8; HEADER_LEN] = accept_datagram[..HEADER_LEN]
        .try_into()
        .expect("header bytes");
    let accept_plaintext = crypto::open(
        &keys.ctrl_s2c,
        &accept_header_bytes,
        &accept_datagram[HEADER_LEN..],
    )
    .expect("decrypt ACCEPT");
    let accept = Accept::decode(&accept_plaintext).expect("ACCEPT payload");
    assert_eq!(accept.session_id, accept_header.session);
    assert_eq!(accept.frame_ms, 20);
    assert_eq!(accept.keepalive_ms, 5000);

    let keepalive = Keepalive { t0_us: 2_000_000 };
    let keepalive_payload = keepalive.encode();
    let keepalive_header = packet::header(
        Kind::Keepalive,
        accept.session_id,
        0,
        1,
        keepalive_payload.len(),
    )
    .expect("KEEPALIVE header");
    let keepalive_datagram = crypto::seal(&keys.ctrl_c2s, &keepalive_header, &keepalive_payload)
        .expect("seal KEEPALIVE");
    socket
        .send_to(&keepalive_datagram, server)
        .expect("send KEEPALIVE");

    let ack_datagram = recv_abp(&socket);
    let ack_header = Header::parse(&ack_datagram, Direction::ServerToClient).expect("ACK header");
    assert_eq!(ack_header.kind, Kind::KeepaliveAck);
    let ack_header_bytes: [u8; HEADER_LEN] =
        ack_datagram[..HEADER_LEN].try_into().expect("header bytes");
    let ack_plaintext = crypto::open(
        &keys.ctrl_s2c,
        &ack_header_bytes,
        &ack_datagram[HEADER_LEN..],
    )
    .expect("decrypt KEEPALIVE_ACK");
    let ack = KeepaliveAck::decode(&ack_plaintext).expect("ACK payload");
    assert_eq!(ack.t0_echo, keepalive.t0_us);

    // A fresh handshake with a wrong token must fail with AUTH_FAILED.
    let bad_hello = Hello {
        client_nonce: [0x22; 16],
        t0_us: 1_100_000,
        ..hello
    };
    socket
        .send_to(&bad_hello.datagram().expect("HELLO datagram"), server)
        .expect("send bad HELLO");
    let bad_challenge_datagram = recv_abp(&socket);
    let bad_challenge_header = Header::parse(&bad_challenge_datagram, Direction::ServerToClient)
        .expect("bad CHALLENGE header");
    let bad_challenge =
        Challenge::decode(&bad_challenge_datagram[HEADER_LEN..]).expect("bad CHALLENGE payload");
    let mut bad_token = token;
    bad_token[0] ^= 0xff;
    let bad_auth = Auth {
        client_nonce: bad_challenge.client_nonce,
        server_nonce: bad_challenge.server_nonce,
        auth_hmac: crypto::auth_hmac(
            &bad_token,
            &bad_challenge.client_nonce,
            &bad_challenge.server_nonce,
        ),
        t3_us: 1_100_500,
    };
    socket
        .send_to(
            &bad_auth
                .datagram(bad_challenge_header.session)
                .expect("AUTH datagram"),
            server,
        )
        .expect("send bad AUTH");

    let error_datagram = recv_abp(&socket);
    let error_header =
        Header::parse(&error_datagram, Direction::ServerToClient).expect("ERROR header");
    assert_eq!(error_header.kind, Kind::Error);
    let error = ErrorPacket::decode(&error_datagram[HEADER_LEN..]).expect("ERROR payload");
    assert_eq!(error.code, codes::AUTH_FAILED);
}
