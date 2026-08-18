//! Edge-case integration tests: pairing-token edge cases, origin validation,
//! WebSocket protocol error handling, API validation, embedded static handler
//! behavior, and concurrency. Follows the harness style of `ws_test.rs`
//! (ephemeral-port server, raw-TCP HTTP helpers, tokio-tungstenite clients).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use audiobridge_server::{AppState, build_router};
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message as WsMessage;

/// Known token injected into the test AppState.
const TOKEN: &str = "testtoken01";

/// Spawn the router on an ephemeral port and return its address.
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

/// Minimal HTTP/1.1 request over a raw TCP stream. Returns (status, response
/// head, body), handling both Content-Length and chunked bodies.
async fn http_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> (u16, String, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = match body {
        Some(b) => format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
            b.len()
        ),
        None => format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"),
    };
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

async fn http_get(addr: SocketAddr, path: &str) -> (u16, String, String) {
    http_request(addr, "GET", path, None).await
}

async fn http_post(addr: SocketAddr, path: &str, body: &str) -> (u16, String, String) {
    http_request(addr, "POST", path, Some(body)).await
}

async fn http_head(addr: SocketAddr, path: &str) -> (u16, String, String) {
    http_request(addr, "HEAD", path, None).await
}

/// Poll `GET /api/status` until `pred` holds, returning the matching JSON.
async fn poll_status_until(
    addr: SocketAddr,
    pred: impl Fn(&serde_json::Value) -> bool,
) -> serde_json::Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let (status, _head, body) = http_get(addr, "/api/status").await;
        assert_eq!(status, 200);
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();
        if pred(&json) {
            return json;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out polling /api/status"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Extract the `content-type` header value from a response head.
fn content_type(head: &str) -> String {
    head.lines()
        .find(|l| l.to_ascii_lowercase().starts_with("content-type:"))
        .and_then(|l| l.split_once(':').map(|(_, v)| v.trim().to_string()))
        .unwrap_or_default()
}

/// Find the first `.ext` file under `web/out/<rel_dir>` (relative to the
/// workspace root). The embedded assets are compiled from `web/out`, so the
/// disk contents match the binary at test time.
fn first_asset(rel_dir: &str, ext: &str) -> String {
    let base = concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/out");
    let dir = std::path::Path::new(base).join(rel_dir);
    let mut entries: Vec<_> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("failed to read {dir:?}: {e}"))
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().map(|x| x == ext).unwrap_or(false))
        .collect();
    entries.sort();
    let file = entries
        .first()
        .unwrap_or_else(|| panic!("no .{ext} asset under {dir:?}"));
    let rel = file.strip_prefix(base).unwrap();
    rel.to_string_lossy().replace('\\', "/")
}

// ---------------------------------------------------------------------------
// Pairing token edge cases
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ws_empty_token_treated_as_missing_closes_4001() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws?token="))
        .await
        .unwrap();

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
async fn ws_special_character_token_rejected_4002() {
    // Tokens are generated alphanumeric (see `generate_token`), so a token
    // with special characters can never match. The percent-decoded value is
    // compared literally and must be rejected without panicking.
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) =
        tokio_tungstenite::connect_async(format!("ws://{addr}/ws?token=abc%21%40%23"))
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
async fn ws_token_reuse_after_disconnect() {
    // There is no token expiry: the token is valid for the server's lifetime,
    // so a "stale" token is indistinguishable from a wrong one (covered by the
    // 4002 tests). After a clean disconnect the same token must connect again.
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;

    let (mut ws, _resp) = tokio_tungstenite::connect_async(ws_url(addr, Some(TOKEN)))
        .await
        .unwrap();
    let hello = next_text(&mut ws).await;
    assert_eq!(hello["type"], "hello");
    ws.send(WsMessage::Close(None)).await.unwrap();
    drop(ws);

    // Wait for the server to tear the first session down.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if state.control_tx.lock().unwrap().is_none() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "first session was not torn down"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let (mut ws2, _resp) = tokio_tungstenite::connect_async(ws_url(addr, Some(TOKEN)))
        .await
        .unwrap();
    let hello = next_text(&mut ws2).await;
    assert_eq!(hello["type"], "hello");
}

// ---------------------------------------------------------------------------
// Origin validation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ws_valid_origin_accepted() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let mut request =
        tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(ws_url(
            addr,
            Some(TOKEN),
        ))
        .unwrap();
    request.headers_mut().insert(
        "Origin",
        tokio_tungstenite::tungstenite::http::HeaderValue::from_static("http://127.0.0.1"),
    );

    let (mut ws, _resp) = tokio_tungstenite::connect_async(request).await.unwrap();
    let hello = next_text(&mut ws).await;
    assert_eq!(hello["type"], "hello");
}

#[tokio::test]
async fn ws_localhost_origin_accepted() {
    // Loopback origins are allowed even when the Host header is a LAN IP.
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let mut request =
        tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(ws_url(
            addr,
            Some(TOKEN),
        ))
        .unwrap();
    request.headers_mut().insert(
        "Origin",
        tokio_tungstenite::tungstenite::http::HeaderValue::from_static("http://localhost:3000"),
    );

    let (mut ws, _resp) = tokio_tungstenite::connect_async(request).await.unwrap();
    let hello = next_text(&mut ws).await;
    assert_eq!(hello["type"], "hello");
}

#[tokio::test]
async fn ws_origin_port_is_ignored() {
    // Quirk: `origin_allowed` strips the port from both sides, so an origin on
    // the same host but a different port is accepted.
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let mut request =
        tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(ws_url(
            addr,
            Some(TOKEN),
        ))
        .unwrap();
    request.headers_mut().insert(
        "Origin",
        tokio_tungstenite::tungstenite::http::HeaderValue::from_static("http://127.0.0.1:9999"),
    );

    let (mut ws, _resp) = tokio_tungstenite::connect_async(request).await.unwrap();
    let hello = next_text(&mut ws).await;
    assert_eq!(hello["type"], "hello");
}

#[tokio::test]
async fn ws_missing_origin_allowed() {
    // Missing Origin (curl, native clients) is allowed per current behavior.
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) = tokio_tungstenite::connect_async(ws_url(addr, Some(TOKEN)))
        .await
        .unwrap();
    let hello = next_text(&mut ws).await;
    assert_eq!(hello["type"], "hello");
}

#[tokio::test]
async fn ws_null_origin_rejected_403() {
    // The opaque origin "null" cannot be parsed into a host and is rejected.
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let mut request =
        tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(ws_url(
            addr,
            Some(TOKEN),
        ))
        .unwrap();
    request.headers_mut().insert(
        "Origin",
        tokio_tungstenite::tungstenite::http::HeaderValue::from_static("null"),
    );

    let result = tokio_tungstenite::connect_async(request).await;
    match result {
        Err(tokio_tungstenite::tungstenite::Error::Http(resp)) => {
            assert_eq!(resp.status(), 403);
        }
        other => panic!("expected HTTP 403 rejection, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// WebSocket protocol errors
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ws_malformed_json_ignored_connection_stays_alive() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) = tokio_tungstenite::connect_async(ws_url(addr, Some(TOKEN)))
        .await
        .unwrap();
    let hello = next_text(&mut ws).await;
    assert_eq!(hello["type"], "hello");

    // `connected` in /api/status only appears once both identify and latency
    // have been reported, so identify first.
    ws.send(WsMessage::Text(
        r#"{"type":"identify","device":"iPhone"}"#.into(),
    ))
    .await
    .unwrap();
    ws.send(WsMessage::Text("this is not json".into()))
        .await
        .unwrap();
    ws.send(WsMessage::Text(r#"{"type":"latency","ms":7}"#.into()))
        .await
        .unwrap();

    // The malformed message must have been ignored, not fatal: the valid
    // latency message that follows is still processed.
    let status = poll_status_until(addr, |j| j["connected"]["latency_ms"] == 7).await;
    assert_eq!(status["connected"]["latency_ms"], 7);
}

#[tokio::test]
async fn ws_unknown_message_type_ignored() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) = tokio_tungstenite::connect_async(ws_url(addr, Some(TOKEN)))
        .await
        .unwrap();
    let hello = next_text(&mut ws).await;
    assert_eq!(hello["type"], "hello");

    ws.send(WsMessage::Text(
        r#"{"type":"identify","device":"iPhone"}"#.into(),
    ))
    .await
    .unwrap();
    ws.send(WsMessage::Text(r#"{"type":"bogus","payload":123}"#.into()))
        .await
        .unwrap();
    ws.send(WsMessage::Text(r#"{"type":"latency","ms":9}"#.into()))
        .await
        .unwrap();

    let status = poll_status_until(addr, |j| j["connected"]["latency_ms"] == 9).await;
    assert_eq!(status["connected"]["latency_ms"], 9);
}

#[tokio::test]
async fn ws_message_missing_fields_ignored() {
    // `{"type":"identify"}` without "device", `{"type":"identify","device":123}`
    // (non-string), and `{"type":"latency"}` without "ms" are all ignored; the
    // valid messages that follow still take effect.
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) = tokio_tungstenite::connect_async(ws_url(addr, Some(TOKEN)))
        .await
        .unwrap();
    let hello = next_text(&mut ws).await;
    assert_eq!(hello["type"], "hello");

    ws.send(WsMessage::Text(r#"{"type":"identify"}"#.into()))
        .await
        .unwrap();
    ws.send(WsMessage::Text(
        r#"{"type":"identify","device":123}"#.into(),
    ))
    .await
    .unwrap();
    ws.send(WsMessage::Text(r#"{"type":"latency"}"#.into()))
        .await
        .unwrap();
    ws.send(WsMessage::Text(
        r#"{"type":"identify","device":"iPhone"}"#.into(),
    ))
    .await
    .unwrap();
    ws.send(WsMessage::Text(r#"{"type":"latency","ms":42}"#.into()))
        .await
        .unwrap();

    let status = poll_status_until(addr, |j| {
        j["connected"]["device"] == "iPhone" && j["connected"]["latency_ms"] == 42
    })
    .await;
    assert_eq!(status["connected"]["device"], "iPhone");
    assert_eq!(status["connected"]["latency_ms"], 42);
}

#[tokio::test]
async fn ws_latency_negative_ignored() {
    // `as_u64()` returns None for negative numbers, so the message is ignored.
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) = tokio_tungstenite::connect_async(ws_url(addr, Some(TOKEN)))
        .await
        .unwrap();
    let hello = next_text(&mut ws).await;
    assert_eq!(hello["type"], "hello");

    ws.send(WsMessage::Text(
        r#"{"type":"identify","device":"iPhone"}"#.into(),
    ))
    .await
    .unwrap();
    ws.send(WsMessage::Text(r#"{"type":"latency","ms":-5}"#.into()))
        .await
        .unwrap();
    ws.send(WsMessage::Text(r#"{"type":"latency","ms":42}"#.into()))
        .await
        .unwrap();

    let status = poll_status_until(addr, |j| j["connected"]["latency_ms"] == 42).await;
    assert_eq!(status["connected"]["latency_ms"], 42);
}

#[tokio::test]
async fn ws_latency_huge_value_truncates_to_u32() {
    // Quirk: the handler reads `ms` as u64 and casts to u32, so values >= 2^32
    // wrap. 2^32 -> 0, 2^32 + 1 -> 1.
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) = tokio_tungstenite::connect_async(ws_url(addr, Some(TOKEN)))
        .await
        .unwrap();
    let hello = next_text(&mut ws).await;
    assert_eq!(hello["type"], "hello");

    ws.send(WsMessage::Text(
        r#"{"type":"identify","device":"iPhone"}"#.into(),
    ))
    .await
    .unwrap();
    ws.send(WsMessage::Text(
        r#"{"type":"latency","ms":4294967296}"#.into(),
    ))
    .await
    .unwrap();
    let status = poll_status_until(addr, |j| j["connected"]["latency_ms"] == 0).await;
    assert_eq!(status["connected"]["latency_ms"], 0);

    ws.send(WsMessage::Text(
        r#"{"type":"latency","ms":4294967297}"#.into(),
    ))
    .await
    .unwrap();
    let status = poll_status_until(addr, |j| j["connected"]["latency_ms"] == 1).await;
    assert_eq!(status["connected"]["latency_ms"], 1);
}

#[tokio::test]
async fn ws_latency_float_ignored() {
    // `as_u64()` returns None for floats, so fractional latencies are ignored.
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) = tokio_tungstenite::connect_async(ws_url(addr, Some(TOKEN)))
        .await
        .unwrap();
    let hello = next_text(&mut ws).await;
    assert_eq!(hello["type"], "hello");

    ws.send(WsMessage::Text(
        r#"{"type":"identify","device":"iPhone"}"#.into(),
    ))
    .await
    .unwrap();
    ws.send(WsMessage::Text(r#"{"type":"latency","ms":1.5}"#.into()))
        .await
        .unwrap();
    ws.send(WsMessage::Text(r#"{"type":"latency","ms":42}"#.into()))
        .await
        .unwrap();

    let status = poll_status_until(addr, |j| j["connected"]["latency_ms"] == 42).await;
    assert_eq!(status["connected"]["latency_ms"], 42);
}

#[tokio::test]
async fn ws_latency_nan_ignored() {
    // NaN is not valid JSON; serde_json rejects the whole message, so it is
    // dropped and the connection stays alive.
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) = tokio_tungstenite::connect_async(ws_url(addr, Some(TOKEN)))
        .await
        .unwrap();
    let hello = next_text(&mut ws).await;
    assert_eq!(hello["type"], "hello");

    ws.send(WsMessage::Text(
        r#"{"type":"identify","device":"iPhone"}"#.into(),
    ))
    .await
    .unwrap();
    ws.send(WsMessage::Text(r#"{"type":"latency","ms":NaN}"#.into()))
        .await
        .unwrap();
    ws.send(WsMessage::Text(r#"{"type":"latency","ms":42}"#.into()))
        .await
        .unwrap();

    let status = poll_status_until(addr, |j| j["connected"]["latency_ms"] == 42).await;
    assert_eq!(status["connected"]["latency_ms"], 42);
}

#[tokio::test]
async fn ws_oversized_message_keeps_connection_alive() {
    // tungstenite's default max message size is 64 MiB (axum's WebSocket
    // default), so a 1 MiB message is well under the limit. It is parsed and
    // ignored (unknown type); the connection must stay alive.
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) = tokio_tungstenite::connect_async(ws_url(addr, Some(TOKEN)))
        .await
        .unwrap();
    let hello = next_text(&mut ws).await;
    assert_eq!(hello["type"], "hello");

    ws.send(WsMessage::Text(
        r#"{"type":"identify","device":"iPhone"}"#.into(),
    ))
    .await
    .unwrap();
    let big = format!(r#"{{"type":"bogus","data":"{}"}}"#, "a".repeat(1024 * 1024));
    ws.send(WsMessage::Text(big.into())).await.unwrap();
    ws.send(WsMessage::Text(r#"{"type":"latency","ms":11}"#.into()))
        .await
        .unwrap();

    let status = poll_status_until(addr, |j| j["connected"]["latency_ms"] == 11).await;
    assert_eq!(status["connected"]["latency_ms"], 11);
}

// ---------------------------------------------------------------------------
// API validation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn api_settings_invalid_type_ignored() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;

    // A string is not a bool: the field is ignored and the current value is
    // preserved. Asserted via the response JSON only, so the test is
    // independent of the internal state field name.
    let (status, _head, body) = http_post(addr, "/api/settings", r#"{"low_latency": "yes"}"#).await;
    assert_eq!(status, 200);
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["ok"], true);
    assert_eq!(json["settings"]["low_latency"], false);

    // A number is also not a bool and must be ignored.
    let (status, _head, body) = http_post(addr, "/api/settings", r#"{"low_latency": 1}"#).await;
    assert_eq!(status, 200);
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["settings"]["low_latency"], false);
}

#[tokio::test]
async fn api_settings_unknown_fields_ignored() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;

    let (status, _head, body) = http_post(
        addr,
        "/api/settings",
        r#"{"foo": 123, "low_latency": true}"#,
    )
    .await;
    assert_eq!(status, 200);
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["ok"], true);
    assert_eq!(json["settings"]["low_latency"], true);

    // Reset so other tests are unaffected.
    let (status, _head, body) = http_post(addr, "/api/settings", r#"{"low_latency": false}"#).await;
    assert_eq!(status, 200);
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["settings"]["low_latency"], false);
}

#[tokio::test]
async fn api_volume_boundaries_accepted() {
    // Current behavior: volume is 0.0..=1.0 and out-of-range values are
    // rejected with 400 (NOT clamped to 0..100 as the task brief assumed). The
    // boundaries 0.0 and 1.0 are valid, as are the integer forms 0 and 1.
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;

    for v in ["0.0", "1.0", "0", "1"] {
        let (status, _head, body) =
            http_post(addr, "/api/volume", &format!(r#"{{"volume": {v}}}"#)).await;
        assert_eq!(status, 200, "volume {v} should be accepted");
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(json["ok"], true);
    }
}

#[tokio::test]
async fn api_volume_out_of_range_rejected_not_clamped() {
    // Quirk: the handler rejects anything outside 0.0..=1.0 with 400. Negative
    // values, values > 1, and 100 (which the brief assumed would be clamped)
    // are all rejected.
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;

    for v in ["-0.01", "1.01", "100", "-1"] {
        let (status, _head, body) =
            http_post(addr, "/api/volume", &format!(r#"{{"volume": {v}}}"#)).await;
        assert_eq!(status, 400, "volume {v} should be rejected");
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(
            json["error"]
                .as_str()
                .unwrap()
                .contains("between 0.0 and 1.0"),
            "unexpected error for volume {v}: {json}"
        );
    }
}

#[tokio::test]
async fn api_volume_missing_or_invalid_field_rejected() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;

    let (status, _head, body) = http_post(addr, "/api/volume", "{}").await;
    assert_eq!(status, 400);
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["error"], "missing or invalid volume");

    let (status, _head, _body) = http_post(addr, "/api/volume", r#"{"volume": "loud"}"#).await;
    assert_eq!(status, 400);
}

#[tokio::test]
async fn api_disconnect_without_receiver_is_graceful() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;

    let (status, _head, body) = http_post(addr, "/api/disconnect", "{}").await;
    assert_eq!(status, 200);
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["ok"], true);
}

#[tokio::test]
async fn api_status_before_any_connection() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;

    let (status, _head, body) = http_get(addr, "/api/status").await;
    assert_eq!(status, 200);
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["running"], true);
    assert!(json["connected"].is_null());

    let (status, _head, body) = http_get(addr, "/api/state").await;
    assert_eq!(status, 200);
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(json["connected"].is_null());
}

// ---------------------------------------------------------------------------
// Embedded handler
// ---------------------------------------------------------------------------

#[tokio::test]
async fn embedded_root_serves_index() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;

    let (status, head, body) = http_get(addr, "/").await;
    assert_eq!(status, 200);
    assert_eq!(content_type(&head), "text/html");
    assert!(body.contains("AudioBridge"));
}

#[tokio::test]
async fn embedded_known_assets_have_content_types() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;

    // Stable, non-hashed assets.
    let (status, head, _body) = http_get(addr, "/404.html").await;
    assert_eq!(status, 200);
    assert_eq!(content_type(&head), "text/html");

    let (status, head, _body) = http_get(addr, "/index.txt").await;
    assert_eq!(status, 200);
    assert_eq!(content_type(&head), "text/plain");

    // A hashed _next/static chunk: pick one from disk (the embedded assets are
    // compiled from web/out, so they match at test time).
    let js = first_asset("_next/static/chunks", "js");
    let (status, head, _body) = http_get(addr, &format!("/{js}")).await;
    assert_eq!(status, 200, "failed to fetch {js}");
    let ct = content_type(&head);
    assert!(
        ct == "text/javascript" || ct == "application/javascript",
        "unexpected content-type for {js}: {ct}"
    );

    let css = first_asset("_next/static/chunks", "css");
    let (status, head, _body) = http_get(addr, &format!("/{css}")).await;
    assert_eq!(status, 200, "failed to fetch {css}");
    assert_eq!(content_type(&head), "text/css");
}

#[tokio::test]
async fn embedded_missing_next_static_asset_falls_back_to_spa() {
    // Current behavior: any unknown path (including a missing _next/static
    // asset) falls back to index.html with 200, matching the old
    // ServeDir::fallback(ServeFile::new(index.html)) behavior.
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;

    let (status, head, body) = http_get(addr, "/_next/static/definitely-missing-12345.js").await;
    assert_eq!(status, 200);
    assert_eq!(content_type(&head), "text/html");
    assert!(body.contains("AudioBridge"));
}

#[tokio::test]
async fn embedded_traversal_attempts_rejected() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;

    // Literal ".." segments are rejected with 404.
    for path in ["/../secret", "/a/../b", "/..", "/..%2fsecret"] {
        let (status, _head, _body) = http_get(addr, path).await;
        assert_eq!(status, 404, "path {path} should be rejected");
    }

    // Backslashes are rejected with 404.
    for path in ["/..\\secret", "/_next\\static\\x.js"] {
        let (status, _head, _body) = http_get(addr, path).await;
        assert_eq!(status, 404, "path {path} should be rejected");
    }

    // Quirk: percent-encoded traversal is NOT decoded before the traversal
    // check, so /%2e%2e/ is treated as a literal path. It matches no asset and
    // falls back to the SPA (200 index.html) — no file is leaked.
    let (status, head, body) = http_get(addr, "/%2e%2e/").await;
    assert_eq!(status, 200);
    assert_eq!(content_type(&head), "text/html");
    assert!(body.contains("AudioBridge"));
}

#[tokio::test]
async fn embedded_head_request_returns_headers_without_body() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;

    let (status, head, body) = http_head(addr, "/").await;
    assert_eq!(status, 200);
    assert_eq!(content_type(&head), "text/html");
    assert!(body.is_empty(), "HEAD must not return a body");
}

// ---------------------------------------------------------------------------
// Concurrency
// ---------------------------------------------------------------------------

#[tokio::test]
async fn concurrent_second_receiver_same_token_tears_down_both() {
    // Quirk: a second connection with the same token is accepted at connect
    // time (the session guard only applies to offers), but it replaces the
    // first connection's control channel. The first connection's loop then
    // sees its control channel close and tears down, which clears the shared
    // `control_tx` — killing the second connection's control channel too. The
    // net effect: both connections are closed by the server and /api/volume
    // has no receiver to forward to.
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;

    let (mut ws1, _resp) = tokio_tungstenite::connect_async(ws_url(addr, Some(TOKEN)))
        .await
        .unwrap();
    let hello = next_text(&mut ws1).await;
    assert_eq!(hello["type"], "hello");

    let (mut ws2, _resp) = tokio_tungstenite::connect_async(ws_url(addr, Some(TOKEN)))
        .await
        .unwrap();
    let hello = next_text(&mut ws2).await;
    assert_eq!(hello["type"], "hello");

    // The server tears both connections down (no close handshake, so the
    // client sees a reset) and clears the shared control channel.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if state.control_tx.lock().unwrap().is_none() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "control channel was not cleared after the second connection"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // /api/volume is a graceful no-op with no receiver.
    let (status, _head, body) = http_post(addr, "/api/volume", r#"{"volume": 0.5}"#).await;
    assert_eq!(status, 200);
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["ok"], true);

    // Neither connection receives anything further; both are closed.
    for ws in [&mut ws1, &mut ws2] {
        let result = tokio::time::timeout(Duration::from_millis(300), ws.next()).await;
        match result {
            Err(_) => panic!("connection should have been closed by the server"),
            Ok(Some(Ok(WsMessage::Text(_)))) => panic!("unexpected text message"),
            Ok(Some(Ok(_))) => {}  // ping/pong/close frames are fine
            Ok(Some(Err(_))) => {} // closed by the server (reset)
            Ok(None) => {}         // closed cleanly
        }
    }
}

#[tokio::test]
async fn rapid_connect_disconnect_cycles_leave_server_healthy() {
    let state = Arc::new(AppState::with_token(TOKEN.to_string()));
    let addr = spawn_server(Arc::clone(&state)).await;

    for _ in 0..10 {
        let (mut ws, _resp) = tokio_tungstenite::connect_async(ws_url(addr, Some(TOKEN)))
            .await
            .unwrap();
        let hello = next_text(&mut ws).await;
        assert_eq!(hello["type"], "hello");
        ws.send(WsMessage::Close(None)).await.unwrap();
        drop(ws);
    }

    // The server must have torn every session down and still serve /api/status.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let session_free = state.active_session.lock().unwrap().is_none();
        let control_free = state.control_tx.lock().unwrap().is_none();
        if session_free && control_free {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "server state was not cleaned up after rapid cycles"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let (status, _head, body) = http_get(addr, "/api/status").await;
    assert_eq!(status, 200);
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["running"], true);
    assert!(json["connected"].is_null());
}
