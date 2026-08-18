//! AudioBridge WebSocket streaming server.
//!
//! Captures the WASAPI loopback mix of the default output device and streams
//! it as little-endian interleaved `f32` chunks over a WebSocket to a browser
//! page. Phase 2 transport is a plain WebSocket; Phase 3 replaces it with
//! WebRTC.
//!
//! # Why the capture stream is built here with cpal directly
//!
//! `audiobridge_audio::CaptureStream` (Phase 1) owns its data callback and only
//! exposes statistics, not raw samples. To forward raw audio we build the
//! loopback stream here with cpal directly (same recipe as Phase 1: an input
//! stream on the default *output* device, which WASAPI treats as loopback),
//! reusing `audiobridge_audio::CaptureStats` and `compute_rms`. Phase 3 should
//! give `CaptureStream` a data-callback or raw-sample channel so this setup is
//! not duplicated.
//!
//! # Audio callback discipline
//!
//! The WASAPI data callback must not block. It copies the chunk into a
//! `Vec<f32>` and `try_send`s it into a bounded `tokio::sync::mpsc` channel;
//! on a full channel the chunk is dropped and a counter is incremented. A
//! tokio task drains the channel and forwards each chunk to the broadcast.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use audiobridge_audio::capture::compute_rms;
use audiobridge_audio::CaptureStats;
use axum::extract::ws::close_code;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::{Html, Response};
use axum::routing::get;
use axum::Router;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use tokio::sync::broadcast;

/// Shared server state.
pub struct AppState {
    /// Capture statistics, updated from the WASAPI data/error callbacks.
    pub stats: Arc<Mutex<CaptureStats>>,
    /// Broadcast channel carrying audio chunks (`Message::Binary`) and stats
    /// (`Message::Text`) to all connected WebSocket clients. Capacity ~1000
    /// messages (~10 s of audio at 100 chunks/s).
    pub tx: broadcast::Sender<Message>,
    /// Chunks dropped because the forwarding channel was full (clients cannot
    /// keep up). Reported to the page as `dropped`.
    pub ws_dropped: Arc<AtomicU64>,
    /// Total frames forwarded to the broadcast (used for the per-client lag
    /// policy).
    pub total_frames: Arc<AtomicU64>,
    /// Actual stream parameters, set once at capture startup.
    pub sample_rate: AtomicU32,
    pub channels: AtomicU32,
    pub chunk_frames: AtomicU32,
}

impl AppState {
    pub fn new() -> Self {
        let (tx, _rx) = broadcast::channel(1000);
        Self {
            stats: Arc::new(Mutex::new(CaptureStats::default())),
            tx,
            ws_dropped: Arc::new(AtomicU64::new(0)),
            total_frames: Arc::new(AtomicU64::new(0)),
            sample_rate: AtomicU32::new(48_000),
            channels: AtomicU32::new(2),
            chunk_frames: AtomicU32::new(480),
        }
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

/// Build the axum router: `GET /` serves the receiver page, `GET /ws` upgrades
/// to the streaming WebSocket.
pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/ws", get(ws_handler))
        .with_state(state)
}

async fn index() -> Html<&'static str> {
    Html(include_str!("index.html"))
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
) -> Response {
    ws.on_upgrade(move |socket| handle_socket(socket, state))
}

/// Handle a single WebSocket client: hello, then forward broadcast messages,
/// answer pings, and close clients that fall too far behind.
async fn handle_socket(mut socket: WebSocket, state: Arc<AppState>) {
    let hello = serde_json::json!({
        "type": "hello",
        "sample_rate": state.sample_rate.load(Ordering::Relaxed),
        "channels": state.channels.load(Ordering::Relaxed),
        "chunk_frames": state.chunk_frames.load(Ordering::Relaxed),
        "buffer_ms": 10,
    });
    if socket.send(Message::Text(hello.to_string().into())).await.is_err() {
        return;
    }

    let mut rx = state.tx.subscribe();
    let chunk_frames = u64::from(state.chunk_frames.load(Ordering::Relaxed));
    // Frames broadcast before this client subscribed can never be delivered to
    // it (tokio broadcast receivers only see messages sent after subscribe),
    // so exclude them from the lag computation. Without this baseline, any
    // client connecting more than ~0.4 s after server start would instantly
    // trip the slow-client policy.
    let baseline = state.total_frames.load(Ordering::Relaxed);
    let mut forwarded_frames: u64 = 0;
    let mut dropped_frames: u64 = 0;

    loop {
        tokio::select! {
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                            if value.get("type").and_then(|t| t.as_str()) == Some("ping") {
                                if let Some(t) = value.get("t").and_then(|t| t.as_f64()) {
                                    let pong = serde_json::json!({ "type": "pong", "t": t });
                                    if socket.send(Message::Text(pong.to_string().into())).await.is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Close(_))) => break,
                    Some(Err(_)) => break,
                    _ => {}
                }
            }
            outgoing = rx.recv() => {
                match outgoing {
                    Ok(msg) => {
                        if let Message::Binary(_) = &msg {
                            forwarded_frames += chunk_frames;
                        }
                        if socket.send(msg).await.is_err() {
                            break;
                        }
                        // Prototype slow-client policy: if this client has not
                        // consumed more than ~400 ms of audio (20000 frames at
                        // 48 kHz), close it. WebRTC replaces this in Phase 3.
                        let lag = state
                            .total_frames
                            .load(Ordering::Relaxed)
                            .saturating_sub(baseline)
                            .saturating_sub(forwarded_frames);
                        if lag > 20_000 {
                            tracing::warn!(lag_frames = lag, "closing slow websocket client");
                            let _ = socket
                                .send(Message::Close(Some(CloseFrame {
                                    code: close_code::POLICY,
                                    reason: "client too slow".into(),
                                })))
                                .await;
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        dropped_frames += n * chunk_frames;
                        if dropped_frames > 20_000 {
                            let _ = socket
                                .send(Message::Close(Some(CloseFrame {
                                    code: close_code::POLICY,
                                    reason: "client too slow".into(),
                                })))
                                .await;
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }
    tracing::debug!(forwarded_frames, dropped_frames, "websocket client disconnected");
}

/// Handle used by [`run`] to shut the capture thread down cleanly.
pub struct CaptureHandle {
    shutdown: std::sync::mpsc::Sender<()>,
    paused: std::sync::mpsc::Receiver<()>,
}

/// Start the capture thread and the chunk-forwarding task, waiting until the
/// capture stream is actually running (or has failed).
pub async fn spawn_capture(state: Arc<AppState>) -> Result<CaptureHandle> {
    let (chunk_tx, chunk_rx) = tokio::sync::mpsc::channel::<Vec<f32>>(200);
    let (shutdown_tx, shutdown_rx) = std::sync::mpsc::channel::<()>();
    let (paused_tx, paused_rx) = std::sync::mpsc::channel::<()>();
    let (startup_tx, startup_rx) = tokio::sync::oneshot::channel::<Result<()>>();

    let capture_state = Arc::clone(&state);
    std::thread::Builder::new()
        .name("audiobridge-capture".to_string())
        .spawn(move || {
            match build_capture_stream(&capture_state, chunk_tx) {
                Ok(stream) => {
                    let _ = startup_tx.send(Ok(()));
                    loop {
                        match shutdown_rx.recv_timeout(Duration::from_secs(1)) {
                            Ok(()) => {
                                if let Err(e) = stream.pause() {
                                    tracing::warn!(error = %e, "failed to pause capture stream");
                                }
                                let _ = paused_tx.send(());
                                break;
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                }
                Err(e) => {
                    let _ = startup_tx.send(Err(e));
                }
            }
        })
        .context("failed to spawn capture thread")?;

    tokio::spawn(forward_chunks(chunk_rx, Arc::clone(&state)));

    tokio::select! {
        result = startup_rx => match result {
            Ok(Ok(())) => Ok(CaptureHandle { shutdown: shutdown_tx, paused: paused_rx }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(anyhow!("capture thread exited before reporting startup")),
        },
        _ = tokio::time::sleep(Duration::from_secs(5)) => {
            Err(anyhow!("timed out waiting for capture stream to start"))
        }
    }
}

/// Build the WASAPI loopback capture stream directly with cpal (see module
/// docs for why) and wire its callbacks into `state` and `chunk_tx`.
fn build_capture_stream(
    state: &Arc<AppState>,
    chunk_tx: tokio::sync::mpsc::Sender<Vec<f32>>,
) -> Result<cpal::Stream> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .context("no default output device available for loopback capture")?;
    let device_description = device
        .description()
        .map(|d| d.to_string())
        .unwrap_or_else(|_| "unknown device".to_string());

    // Derive the real mix format from the output device's default config.
    let supported = device
        .default_output_config()
        .context("failed to get default output config")?;
    let sample_format = supported.sample_format();
    let stream_config: cpal::StreamConfig = supported.into();
    let channels = stream_config.channels as usize;

    // The device period (frames per callback) is the chunk size. Fall back to
    // 10 ms worth of frames if the device does not report a range.
    let chunk_frames = match supported.buffer_size() {
        cpal::SupportedBufferSize::Range { min, .. } => *min,
        cpal::SupportedBufferSize::Unknown => stream_config.sample_rate * 10 / 1000,
    };

    state
        .sample_rate
        .store(stream_config.sample_rate, Ordering::Relaxed);
    state
        .channels
        .store(stream_config.channels as u32, Ordering::Relaxed);
    state
        .chunk_frames
        .store(chunk_frames, Ordering::Relaxed);

    tracing::info!(
        device = %device_description,
        sample_rate = stream_config.sample_rate,
        channels = stream_config.channels,
        sample_format = ?sample_format,
        chunk_frames = chunk_frames,
        "starting loopback capture"
    );

    let stats_cb = Arc::clone(&state.stats);
    let dropped_cb = Arc::clone(&state.ws_dropped);
    let chunk_tx_cb = chunk_tx.clone();
    let data_cb = move |data: &[f32], _: &cpal::InputCallbackInfo| {
        let mut s = stats_cb.lock().unwrap_or_else(|e| e.into_inner());
        let frames = (data.len() / channels) as u32;
        let rms = compute_rms(data);
        s.frames += u64::from(frames);
        s.last_frame_frames = frames;
        s.recent_rms = rms;
        if rms > s.peak_rms {
            s.peak_rms = rms;
        }
        drop(s);
        // Non-blocking hand-off to the tokio forwarding task. On a full
        // channel the chunk is dropped and counted.
        let chunk: Vec<f32> = data.to_vec();
        if chunk_tx_cb.try_send(chunk).is_err() {
            dropped_cb.fetch_add(1, Ordering::Relaxed);
        }
    };

    let stats_err = Arc::clone(&state.stats);
    let err_cb = move |err: cpal::Error| {
        tracing::warn!(error = %err, kind = ?err.kind(), "capture stream error");
        let mut s = stats_err.lock().unwrap_or_else(|e| e.into_inner());
        s.dropouts += 1;
    };

    let stream = device
        .build_input_stream::<f32, _, _>(stream_config, data_cb, err_cb, None)
        .context("failed to build loopback capture stream")?;
    stream.play().context("failed to start capture stream")?;
    Ok(stream)
}

/// Drain the chunk channel and forward each chunk to the broadcast as a
/// little-endian interleaved `f32` binary message.
async fn forward_chunks(mut rx: tokio::sync::mpsc::Receiver<Vec<f32>>, state: Arc<AppState>) {
    while let Some(chunk) = rx.recv().await {
        let mut bytes = Vec::with_capacity(chunk.len() * 4);
        for sample in &chunk {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        state.total_frames.fetch_add(
            u64::from(state.chunk_frames.load(Ordering::Relaxed)),
            Ordering::Relaxed,
        );
        let _ = state.tx.send(Message::Binary(bytes.into()));
    }
}

/// Broadcast a stats JSON message and log a Phase 1-style line every second.
async fn stats_task(state: Arc<AppState>) {
    let mut interval = tokio::time::interval(Duration::from_secs(1));
    let start = std::time::Instant::now();
    loop {
        interval.tick().await;
        let stats = state.stats.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let dropped = state.ws_dropped.load(Ordering::Relaxed);
        let msg = serde_json::json!({
            "type": "stats",
            "frames": stats.frames,
            "rms": stats.recent_rms,
            "peak": stats.peak_rms,
            "dropouts": stats.dropouts,
            "dropped": dropped,
        });
        tracing::info!(
            "{:.1}s | frames: {} | last cb: {} frames | rms: {:.3} | peak: {:.3} | dropouts: {} | ws dropped: {}",
            start.elapsed().as_secs_f32(),
            stats.frames,
            stats.last_frame_frames,
            stats.recent_rms,
            stats.peak_rms,
            stats.dropouts,
            dropped,
        );
        let _ = state.tx.send(Message::Text(msg.to_string().into()));
    }
}

/// Serve the router, run capture forwarding and the stats task, and shut down
/// cleanly on Ctrl-C (pause capture, print final stats, exit 0).
pub async fn run(state: Arc<AppState>, addr: SocketAddr) -> Result<()> {
    let handle = spawn_capture(Arc::clone(&state)).await?;
    tokio::spawn(stats_task(Arc::clone(&state)));

    let router = build_router(Arc::clone(&state));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!("listening on {addr}");

    tokio::select! {
        _ = tokio::signal::ctrl_c() => {
            tracing::info!("received ctrl-c, shutting down");
        }
        result = axum::serve(listener, router) => {
            result?;
        }
    }

    // Clean shutdown: pause capture and report final stats.
    let _ = handle.shutdown.send(());
    let _ = handle.paused.recv_timeout(Duration::from_secs(2));
    let stats = state.stats.lock().unwrap_or_else(|e| e.into_inner()).clone();
    println!(
        "[INFO] final stats: frames: {} | rms: {:.3} | peak: {:.3} | dropouts: {} | ws dropped: {}",
        stats.frames,
        stats.recent_rms,
        stats.peak_rms,
        stats.dropouts,
        state.ws_dropped.load(Ordering::Relaxed),
    );
    Ok(())
}