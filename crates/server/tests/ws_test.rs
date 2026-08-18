//! WebRTC signaling protocol tests: spawns the router (no audio device
//! needed), connects a tokio-tungstenite client, and asserts the hello JSON,
//! stats forwarding, invalid-offer handling, and the one-receiver session
//! guard.

use std::sync::Arc;
use std::time::Duration;

use audiobridge_server::{build_router, release_session, try_acquire_session, AppState};
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message as WsMessage;

/// Spawn the router on an ephemeral port and return the WS URL.
async fn spawn_server(state: Arc<AppState>) -> String {
    let router = build_router(Arc::clone(&state));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    format!("ws://{addr}/ws")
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

#[tokio::test]
async fn ws_hello_and_stats() {
    let state = Arc::new(AppState::new());
    let url = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) = tokio_tungstenite::connect_async(&url).await.unwrap();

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
    let state = Arc::new(AppState::new());
    let url = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) = tokio_tungstenite::connect_async(&url).await.unwrap();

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
    let state = Arc::new(AppState::new());
    let url = spawn_server(Arc::clone(&state)).await;
    let (mut ws, _resp) = tokio_tungstenite::connect_async(&url).await.unwrap();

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

#[test]
fn session_guard_allows_one_receiver() {
    let state = AppState::new();

    assert!(try_acquire_session(&state).is_ok());
    let err = try_acquire_session(&state).unwrap_err();
    assert_eq!(err, "another receiver is connected");

    release_session(&state);
    assert!(try_acquire_session(&state).is_ok());
    release_session(&state);
}