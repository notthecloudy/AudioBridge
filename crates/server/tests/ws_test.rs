//! WebRTC signaling protocol tests: spawns the router (no audio device
//! needed), connects a tokio-tungstenite client, and asserts the hello JSON,
//! stats forwarding, invalid-offer handling, the one-receiver session guard,
//! pairing-token close codes, origin rejection, and the loopback-only QR
//! endpoint.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use audiobridge_server::{build_router, release_session, try_acquire_session, AppState};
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
        axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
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
async fn next_text(ws: &mut tokio_tungstenite::WebSocketStream<
    tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
>) -> serde_json::Value {
    let msg = ws.next().await.unwrap().expect("expected a message");
    let WsMessage::Text(text) = msg else {
        panic!("expected text message, got {msg:?}");
    };
    serde_json::from_str(&text).unwrap()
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
    let chunked = head.to_ascii_lowercase().contains("transfer-encoding: chunked");
    let body = if chunked { decode_chunked(body) } else { body.to_string() };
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