//! WebRTC signaling protocol tests: spawns the router (no audio device
//! needed), connects a tokio-tungstenite client, and asserts the hello JSON,
//! stats forwarding, invalid-offer handling, the one-receiver session guard,
//! pairing-token close codes, origin rejection, the loopback-only QR
//! endpoint, the heartbeat (stale-session close 4003 / keep-alive), and the
//! device-change notification.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use audiobridge_server::{
    AppState, HeartbeatConfig, build_router, notify_device_changed, release_session,
    try_acquire_session,
};
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message as WsMessage;

/// Known token injected into the test AppState.
const TOKEN: &str = "testtoken01";

/// Spawn the router on an ephemeral port and return its address. The router is
/// served with connect info because the `/qr` handler needs the peer address.
async fn spawn_server(state: Arc<AppState>) -> SocketAddr {
    let router = build_router(Arc::clone(&state));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    addr
}

/// Build a WS URL with or without a pairing token.
fn ws_url(addr: SocketAddr, token: Option<&str>) -> String {
    match token {
        Some(t) => format!("ws://{addr}/ws?token={t}"),
        None => format!("ws://{addr}/ws"),
    }
}

/// Read the next text message, panicking on anything else.
async fn next_text(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> serde_json::Value {
    let msg = ws.next().await.unwrap().expect("expected a message");
    let WsMessage::Text(text) = msg else {
        panic!("expected text message, got {msg:?}");
    };
    serde_json::from_str(&text).unwrap()
}

/// Read the next text message, skipping ping/pong frames. Used by heartbeat
/// tests where the server pings frequently.
async fn next_text_skip_pings(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> serde_json::Value {
    loop {
        let msg = ws.next().await.unwrap().expect("expected a message");
        match msg {
            WsMessage::Text(text) => return serde_json::from_str(&text).unwrap(),
            WsMessage::Ping(_) | WsMessage::Pong(_) => continue,
            other => panic!("expected text message, got {other:?}"),
        }
    }
}

/// Minimal HTTP/1.1 GET over a raw TCP stream (no extra dev-deps needed).
/// Returns (status, response head, body), handling both Content-Length and
/// chunked bodies.
async fn http_get(addr: SocketAddr, path: &str) -> (u16, String, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    let text = String::from_utf8_lossy(&buf);
    let mut parts = text.splitn(2, "\r\n\r\n");
    let head = parts.next().unwrap_or("");
    let body = parts.next().unwrap_or("");
    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let chunked = head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked");
    let body = if chunked {
        decode_chunked(body)
    } else {
        body.to_string()
    };
    (status, head.to_string(), body)
}

/// Decode a chunked transfer-encoding body.
fn decode_chunked(body: &str) -> String {
    let mut out = String::new();
    let mut rest = body;
    while let Some((size_line, tail)) = rest.split_once("\r\n") {
        let size = usize::from_str_radix(size_line.trim(), 16).unwrap_or(0);
        if size == 0 {
            break;
        }
        if tail.len() < size + 2 {
            break;
        }
        out.push_str(&tail[..size]);
        rest = &tail[size + 2..];
    }
    out
}

/// Minimal HTTP/1.1 POST with a JSON body over a raw TCP stream. Returns
/// (status, response head, body), handling both Content-Length and chunked
/// bodies.
async fn http_post(addr: SocketAddr, path: &str, body: &str) -> (u16, String, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    let text = String::from_utf8_lossy(&buf);
    let mut parts = text.splitn(2, "\r\n\r\n");
    let head = parts.next().unwrap_or("");
    let body = parts.next().unwrap_or("");
    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let chunked = head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked");
    let body = if chunked {
        decode_chunked(body)
    } else {
        body.to_string()
    };
    (status, head.to_string(), body)
}

#[tokio::test]
async fn ws_hello_and_stats() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) = tokio_tungstenite::connect_async(ws_url(addr, Some(TOKEN)))
        .await
        .unwrap();

    // 1. The first message is the hello JSON.
    let hello = next_text(&mut ws).await;
    assert_eq!(hello["type"], "hello");
    assert_eq!(hello["sample_rate"], 48000);
    assert_eq!(hello["channels"], 2);
    assert_eq!(hello["chunk_frames"], 480);
    assert_eq!(hello["buffer_ms"], 10);
    // Default mode is stable: 20 ms frames.
    assert_eq!(hello["ptime"], 20);
    assert_eq!(hello["mode"], "stable");

    // 2. Inject a stats message after hello (the handler is subscribed by
    //    then); the client must receive it verbatim.
    let injected = serde_json::json!({
        "type": "stats",
        "frames": 123456,
        "rms": 0.25,
        "peak": 0.5,
        "dropouts": 0,
        "dropped": 7,
    });
    state.stats_tx.send(injected.clone()).unwrap();

    let stats = tokio::time::timeout(Duration::from_secs(5), next_text(&mut ws))
        .await
        .expect("timed out waiting for stats");
    assert_eq!(stats, injected);
}

#[tokio::test]
async fn ws_invalid_offer_returns_error() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) = tokio_tungstenite::connect_async(ws_url(addr, Some(TOKEN)))
        .await
        .unwrap();

    // Consume hello.
    let hello = next_text(&mut ws).await;
    assert_eq!(hello["type"], "hello");

    // An empty SDP cannot be parsed into an offer; the server must answer
    // with an error message and keep the connection alive.
    ws.send(WsMessage::Text(r#"{"type":"offer","sdp":""}"#.into()))
        .await
        .unwrap();

    let msg = tokio::time::timeout(Duration::from_secs(5), next_text(&mut ws))
        .await
        .expect("timed out waiting for error");
    assert_eq!(msg["type"], "error");
    let message = msg["message"].as_str().unwrap();
    assert!(
        message.contains("failed to create peer"),
        "unexpected error message: {message}"
    );

    // The session guard must have been released after the failed peer.
    assert!(state.active_session.lock().unwrap().is_none());
}

#[tokio::test]
async fn ws_second_offer_rejected() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) = tokio_tungstenite::connect_async(ws_url(addr, Some(TOKEN)))
        .await
        .unwrap();

    // Consume hello.
    let hello = next_text(&mut ws).await;
    assert_eq!(hello["type"], "hello");

    // Simulate an already-active receiver.
    *state.active_session.lock().unwrap() = Some(1);

    ws.send(WsMessage::Text(r#"{"type":"offer","sdp":"v=0"}"#.into()))
        .await
        .unwrap();

    let msg = tokio::time::timeout(Duration::from_secs(5), next_text(&mut ws))
        .await
        .expect("timed out waiting for error");
    assert_eq!(msg["type"], "error");
    assert_eq!(msg["message"], "another receiver is connected");
}

#[tokio::test]
async fn ws_missing_token_closes_4001() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) = tokio_tungstenite::connect_async(ws_url(addr, None))
        .await
        .unwrap();

    // No hello is sent; the server closes with code 4001 immediately.
    let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("timed out waiting for close")
        .unwrap()
        .expect("expected a message");
    match msg {
        WsMessage::Close(Some(frame)) => {
            assert_eq!(u16::from(frame.code), 4001);
            assert_eq!(frame.reason, "missing pairing token");
        }
        other => panic!("expected close frame, got {other:?}"),
    }
}

#[tokio::test]
async fn ws_wrong_token_closes_4002() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) = tokio_tungstenite::connect_async(ws_url(addr, Some("wrongtoken99")))
        .await
        .unwrap();

    let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("timed out waiting for close")
        .unwrap()
        .expect("expected a message");
    match msg {
        WsMessage::Close(Some(frame)) => {
            assert_eq!(u16::from(frame.code), 4002);
            assert_eq!(frame.reason, "invalid pairing token");
        }
        other => panic!("expected close frame, got {other:?}"),
    }
}

#[tokio::test]
async fn ws_origin_mismatch_rejected() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let url = ws_url(addr, Some(TOKEN));
    let mut request =
        tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(url)
            .unwrap();
    request.headers_mut().insert(
        "Origin",
        tokio_tungstenite::tungstenite::http::HeaderValue::from_static("http://evil.example"),
    );

    // The server must reject the cross-origin upgrade with HTTP 403.
    let result = tokio_tungstenite::connect_async(request).await;
    match result {
        Err(tokio_tungstenite::tungstenite::Error::Http(resp)) => {
            assert_eq!(resp.status(), 403);
        }
        other => panic!("expected HTTP 403 rejection, got {other:?}"),
    }
}

#[tokio::test]
async fn qr_endpoint_loopback_returns_svg_with_token() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;

    let (status, head, body) = http_get(addr, "/qr").await;
    assert_eq!(status, 200);
    assert!(head.contains("image/svg+xml"));
    assert!(body.contains("<svg"));
    // The QR encodes the pairing URL; the SVG <title> carries the URL so the
    // token is assertable in the body.
    assert!(body.contains(TOKEN));
}

#[tokio::test]
async fn api_status_loopback_returns_full_status() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;

    let (status, _head, body) = http_get(addr, "/api/status").await;
    assert_eq!(status, 200);
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["running"], true);
    assert_eq!(json["ready"], true);
    assert_eq!(json["token"], TOKEN);
    assert!(json["pairing_url"].as_str().unwrap().contains(TOKEN));
    assert_eq!(json["audio"]["codec"], "Opus");
    assert_eq!(json["audio"]["bitrate"], 128000);
    assert_eq!(json["audio"]["mode"], "stable");
    assert!(json["connected"].is_null());
    assert_eq!(json["settings"]["low_latency"], false);
}

#[tokio::test]
async fn api_state_omits_token() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;

    let (status, _head, body) = http_get(addr, "/api/state").await;
    assert_eq!(status, 200);
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["running"], true);
    assert_eq!(json["audio"]["codec"], "Opus");
    // The public endpoint must not leak the token, pairing URL, or settings.
    assert!(!body.contains("token"));
    assert!(!body.contains("pairing_url"));
    assert!(!body.contains("settings"));
}

#[tokio::test]
async fn api_settings_low_latency_toggle() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;

    let (status, _head, body) = http_post(addr, "/api/settings", r#"{"low_latency": true}"#).await;
    assert_eq!(status, 200);
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["ok"], true);
    assert_eq!(json["settings"]["low_latency"], true);
    assert_eq!(json["settings"]["mode"], "low_latency");
    assert_eq!(state.mode.load(Ordering::Relaxed), 1);

    // Reset to the default so other tests are unaffected.
    let (status, _head, _body) =
        http_post(addr, "/api/settings", r#"{"low_latency": false}"#).await;
    assert_eq!(status, 200);
    assert_eq!(state.mode.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn api_settings_mode_string_and_precedence() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;

    // The new `mode` string selects ultra directly.
    let (status, _head, body) = http_post(addr, "/api/settings", r#"{"mode": "ultra"}"#).await;
    assert_eq!(status, 200);
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["ok"], true);
    assert_eq!(json["settings"]["mode"], "ultra");
    assert_eq!(json["settings"]["ptime"], 5);
    assert_eq!(json["settings"]["bitrate"], 64000);
    assert_eq!(json["settings"]["low_latency"], true);
    assert_eq!(state.mode.load(Ordering::Relaxed), 2);

    // `mode` wins over the legacy `low_latency` bool when both are present.
    let (status, _head, body) = http_post(
        addr,
        "/api/settings",
        r#"{"mode": "stable", "low_latency": true}"#,
    )
    .await;
    assert_eq!(status, 200);
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["settings"]["mode"], "stable");
    assert_eq!(json["settings"]["low_latency"], false);
    assert_eq!(state.mode.load(Ordering::Relaxed), 0);

    // Reset to the default so other tests are unaffected.
    let (status, _head, _body) = http_post(addr, "/api/settings", r#"{"mode": "stable"}"#).await;
    assert_eq!(status, 200);
    assert_eq!(state.mode.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn api_disconnect_ends_active_session() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) = tokio_tungstenite::connect_async(ws_url(addr, Some(TOKEN)))
        .await
        .unwrap();

    // Consume hello; the control channel is set up before it is sent.
    let hello = next_text(&mut ws).await;
    assert_eq!(hello["type"], "hello");

    // Simulate an active receiver session.
    *state.active_session.lock().unwrap() = Some(1);

    let (status, _head, body) = http_post(addr, "/api/disconnect", "{}").await;
    assert_eq!(status, 200);
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["ok"], true);

    // The disconnect control message makes the socket loop break and tear the
    // session down; wait for the session guard to be released.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if state.active_session.lock().unwrap().is_none() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "active_session was not released after /api/disconnect"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // The control channel must be cleared on teardown.
    assert!(state.control_tx.lock().unwrap().is_none());
}

#[tokio::test]
async fn api_volume_forwards_to_socket() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) = tokio_tungstenite::connect_async(ws_url(addr, Some(TOKEN)))
        .await
        .unwrap();

    // Consume hello; the control channel is set up before it is sent.
    let hello = next_text(&mut ws).await;
    assert_eq!(hello["type"], "hello");

    let (status, _head, body) = http_post(addr, "/api/volume", r#"{"volume": 0.5}"#).await;
    assert_eq!(status, 200);
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["ok"], true);

    let msg = tokio::time::timeout(Duration::from_secs(5), next_text(&mut ws))
        .await
        .expect("timed out waiting for volume message");
    assert_eq!(msg["type"], "volume");
    assert_eq!(msg["value"], 0.5);
}

#[tokio::test]
async fn api_volume_rejects_out_of_range() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;

    let (status, _head, _body) = http_post(addr, "/api/volume", r#"{"volume": 1.5}"#).await;
    assert_eq!(status, 400);
    let (status, _head, _body) = http_post(addr, "/api/volume", r#"{"volume": -0.1}"#).await;
    assert_eq!(status, 400);
}

#[tokio::test]
async fn identify_and_latency_reported_in_status() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) = tokio_tungstenite::connect_async(ws_url(addr, Some(TOKEN)))
        .await
        .unwrap();

    // Consume hello.
    let hello = next_text(&mut ws).await;
    assert_eq!(hello["type"], "hello");

    ws.send(WsMessage::Text(
        r#"{"type":"identify","device":"iPhone"}"#.into(),
    ))
    .await
    .unwrap();
    ws.send(WsMessage::Text(r#"{"type":"latency","ms":42}"#.into()))
        .await
        .unwrap();

    // Poll /api/status until the server has processed both messages.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut status = None;
    while tokio::time::Instant::now() < deadline {
        let (status_code, _head, body) = http_get(addr, "/api/status").await;
        assert_eq!(status_code, 200);
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();
        if json["connected"]["device"] == "iPhone" {
            status = Some(json);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let status = status.expect("connected device was not reported in /api/status");
    assert_eq!(status["connected"]["device"], "iPhone");
    assert_eq!(status["connected"]["latency_ms"], 42);
}

#[tokio::test]
async fn ws_stale_session_closed_with_4003() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    *state.heartbeat.lock().unwrap() = HeartbeatConfig {
        ping_interval: Duration::from_millis(100),
        timeout: Duration::from_millis(300),
    };
    let addr = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) = tokio_tungstenite::connect_async(ws_url(addr, Some(TOKEN)))
        .await
        .unwrap();

    // Consume hello.
    let hello = next_text(&mut ws).await;
    assert_eq!(hello["type"], "hello");

    // Stop reading for longer than the heartbeat timeout: tokio-tungstenite
    // only auto-pongs while reading, so the server's pings go unanswered and
    // the session must be closed with 4003.
    tokio::time::sleep(Duration::from_millis(500)).await;

    // Read until the close frame (buffered pings precede it).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "session was not closed after heartbeat timeout"
        );
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("timed out waiting for close")
            .unwrap()
            .expect("expected a message");
        match msg {
            WsMessage::Close(Some(frame)) => {
                assert_eq!(u16::from(frame.code), 4003);
                assert_eq!(frame.reason, "session timeout");
                break;
            }
            WsMessage::Ping(_) | WsMessage::Pong(_) => continue,
            other => panic!("expected close frame, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn ws_heartbeat_keeps_alive_client_connected() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    *state.heartbeat.lock().unwrap() = HeartbeatConfig {
        ping_interval: Duration::from_millis(100),
        timeout: Duration::from_millis(300),
    };
    let addr = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) = tokio_tungstenite::connect_async(ws_url(addr, Some(TOKEN)))
        .await
        .unwrap();

    // Consume hello.
    let hello = next_text(&mut ws).await;
    assert_eq!(hello["type"], "hello");

    // Keep reading for longer than the heartbeat timeout: the client
    // auto-pongs while reading, so the session must stay alive.
    let deadline = tokio::time::Instant::now() + Duration::from_millis(700);
    while tokio::time::Instant::now() < deadline {
        let msg = tokio::time::timeout(Duration::from_millis(500), ws.next())
            .await
            .expect("connection closed unexpectedly")
            .unwrap()
            .expect("expected a message");
        match msg {
            WsMessage::Ping(_) => {} // auto-ponged by the client
            WsMessage::Text(_) => {}
            other => panic!("unexpected message: {other:?}"),
        }
    }

    // The session is still alive: the control channel still forwards.
    let (status, _head, _body) = http_post(addr, "/api/volume", r#"{"volume": 0.5}"#).await;
    assert_eq!(status, 200);
    let msg = tokio::time::timeout(Duration::from_secs(5), next_text_skip_pings(&mut ws))
        .await
        .expect("timed out waiting for volume message");
    assert_eq!(msg["type"], "volume");
    assert_eq!(msg["value"], 0.5);
}

#[tokio::test]
async fn device_changed_notifies_active_receiver() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) = tokio_tungstenite::connect_async(ws_url(addr, Some(TOKEN)))
        .await
        .unwrap();

    // Consume hello; the control channel is set up before it is sent.
    let hello = next_text(&mut ws).await;
    assert_eq!(hello["type"], "hello");

    // Simulate the capture thread detecting a default-device change.
    assert!(notify_device_changed(&state));

    let msg = tokio::time::timeout(Duration::from_secs(5), next_text(&mut ws))
        .await
        .expect("timed out waiting for device_changed message");
    assert_eq!(msg["type"], "device_changed");
}

#[test]
fn device_changed_without_receiver_is_noop() {
    let state = AppState::with_token(TOKEN.to_string());
    assert!(!notify_device_changed(&state));
}

#[test]
fn session_guard_allows_one_receiver() {
    let state = AppState::with_token(TOKEN.to_string());

    assert!(try_acquire_session(&state).is_ok());
    let err = try_acquire_session(&state).unwrap_err();
    assert_eq!(err, "another receiver is connected");

    release_session(&state);
    assert!(try_acquire_session(&state).is_ok());
    release_session(&state);
}
