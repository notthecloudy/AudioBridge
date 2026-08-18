//! WebSocket protocol test: spawns the router (no audio device needed),
//! connects a tokio-tungstenite client, and asserts the hello JSON, binary
//! audio forwarding, and ping/pong behavior.

use std::sync::Arc;

use audiobridge_server::{AppState, build_router};
use axum::extract::ws::Message as AxumMessage;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message as WsMessage;

#[tokio::test]
async fn ws_hello_binary_and_pong() {
    let state = Arc::new(AppState::new());
    let router = build_router(Arc::clone(&state));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    let url = format!("ws://{addr}/ws");
    let (mut ws, _resp) = tokio_tungstenite::connect_async(&url).await.unwrap();

    // 1. The first message is the hello JSON.
    let msg = ws.next().await.unwrap().expect("hello message");
    let WsMessage::Text(text) = msg else {
        panic!("expected text hello, got {msg:?}");
    };
    let hello: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(hello["type"], "hello");
    assert_eq!(hello["sample_rate"], 48000);
    assert_eq!(hello["channels"], 2);
    assert_eq!(hello["chunk_frames"], 480);

    // 2. ping -> pong with the same timestamp. This round-trip also proves the
    //    handler is subscribed to the broadcast before we inject audio.
    ws.send(WsMessage::Text(r#"{"type":"ping","t":123.5}"#.into()))
        .await
        .unwrap();
    let msg = ws.next().await.unwrap().expect("pong message");
    let WsMessage::Text(text) = msg else {
        panic!("expected text pong, got {msg:?}");
    };
    let pong: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(pong["type"], "pong");
    assert_eq!(pong["t"], 123.5);

    // 3. Inject a binary chunk into the broadcast; the client must receive it
    //    byte-for-byte (little-endian interleaved f32).
    let chunk: Vec<f32> = vec![0.1, -0.2, 0.3, -0.4]; // 2 frames, stereo
    let bytes: Vec<u8> = chunk.iter().flat_map(|s| s.to_le_bytes()).collect();
    state
        .tx
        .send(AxumMessage::Binary(bytes.clone().into()))
        .unwrap();

    let msg = ws.next().await.unwrap().expect("binary message");
    let WsMessage::Binary(data) = msg else {
        panic!("expected binary audio, got {msg:?}");
    };
    assert_eq!(data, bytes);

    server.abort();
}