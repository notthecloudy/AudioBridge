//! AudioBridge WebRTC streaming server.
//!
//! Captures the WASAPI loopback mix of the default output device and streams
//! it to a browser page as a sendonly Opus WebRTC stream. The `/ws` route is a
//! local signaling channel: the browser initiates the offer, the server
//! answers, and ICE candidates flow both ways. At most one receiver is active
//! at a time.
//!
//! # Why the capture stream is built here with cpal directly
//!
//! `audiobridge_audio::CaptureStream` (Phase 1) owns its data callback and only
//! exposes statistics, not raw samples. To forward raw audio we build the
//! loopback stream here with cpal directly (same recipe as Phase 1: an input
//! stream on the default *output* device, which WASAPI treats as loopback),
//! reusing `audiobridge_audio::CaptureStats` and `compute_rms`. A future phase
//! should give `CaptureStream` a data-callback or raw-sample channel so this
//! setup is not duplicated.
//!
//! # Audio pipeline
//!
//! The WASAPI data callback must not block. It copies the chunk into a
//! `Vec<f32>` and `try_send`s it into a bounded `tokio::sync::mpsc` channel;
//! on a full channel the chunk is dropped and a counter is incremented. The
//! encode task drains the channel, buffers two 10 ms chunks into one 20 ms
//! stereo frame (stable mode), encodes each 10 ms chunk as a 10 ms frame
//! (low-latency mode), or splits each 10 ms chunk into two 5 ms frames (ultra
//! mode), encodes it with Opus (48 kHz, 128 kbps stable / 96 kbps low-latency /
//! 64 kbps ultra, inband FEC in stable mode), and writes the encoded frame to
//! the active `TrackLocalStaticSample`, which packetizes it into RTP.
//!
//! # Reliability
//!
//! The signaling socket is kept alive with a WebSocket ping every 15 seconds;
//! a receiver that stops answering pongs for 30 seconds (two missed pings) is
//! closed with code 4003 "session timeout". The capture thread polls the
//! default output device every ~2 seconds and restarts the WASAPI stream when
//! it changes, notifying the active receiver with a `device_changed` message.

mod embedded;
pub mod firewall;
pub mod opus;

use opus::Mode;

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use audiobridge_audio::capture::{compute_peak, compute_rms};
use audiobridge_audio::{CaptureStats, CaptureTimestamp, CapturedAudioChunk};
use axum::Router;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Json, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use bytes::Bytes;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rand::Rng;
use rtc::ice::mdns::MulticastDnsMode;
use rtc::media::Sample;
use rtc::peer_connection::configuration::media_engine::MIME_TYPE_OPUS;
use rtc::rtp_transceiver::rtp_sender::{
    RTCRtpCodec, RTCRtpCodecParameters, RTCRtpCodingParameters, RTCRtpEncodingParameters,
    RtpCodecKind,
};
use subtle::ConstantTimeEq;
use tokio::sync::watch;
use tower_http::services::{ServeDir, ServeFile};
use webrtc::media_stream::MediaStreamTrack;
use webrtc::media_stream::track_local::TrackLocal;
use webrtc::media_stream::track_local::static_sample::TrackLocalStaticSample;
use webrtc::peer_connection::{
    MediaEngine, PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler,
    RTCConfigurationBuilder, RTCIceCandidateInit, RTCPeerConnectionIceEvent,
    RTCPeerConnectionState, RTCSessionDescription, RTCStatsReport, SettingEngine, StatsSelector,
};

/// The track currently being fed encoded audio, if a receiver is connected.
#[derive(Clone)]
pub struct ActiveTrack {
    pub track: Arc<TrackLocalStaticSample>,
    pub ssrc: u32,
}

/// Heartbeat configuration for the signaling WebSocket. Tests use short
/// intervals; production uses the defaults (ping every 15 s, close after 30 s
/// without a pong).
#[derive(Debug, Clone, Copy)]
pub struct HeartbeatConfig {
    /// How often a ping is sent to the receiver.
    pub ping_interval: Duration,
    /// How long without a pong before the session is closed with code 4003.
    pub timeout: Duration,
}

impl Default for HeartbeatConfig {
    fn default() -> Self {
        Self {
            ping_interval: Duration::from_secs(15),
            timeout: Duration::from_secs(30),
        }
    }
}

/// Shared server state.
pub struct AppState {
    /// Pairing token, generated at server start. Every `/ws` connection must
    /// present it in the `?token=` query parameter; the receiver page and QR
    /// code embed it in the pairing URL.
    pub pairing_token: String,
    /// LAN IP used in the pairing URL and QR code. Detected at startup so the
    /// URL main.rs prints and the QR code always agree.
    pub lan_ip: IpAddr,
    /// Listen port, part of the pairing URL.
    pub port: u16,
    /// Capture statistics, updated from the WASAPI data/error callbacks.
    pub stats: Arc<Mutex<CaptureStats>>,
    /// Latest stats JSON, broadcast to connected clients once per second.
    pub stats_tx: watch::Sender<serde_json::Value>,
    /// Chunks dropped because the capture-to-encode channel was full.
    pub dropped: Arc<AtomicU64>,
    /// Actual stream parameters, set once at capture startup.
    pub sample_rate: AtomicU32,
    pub channels: AtomicU32,
    pub chunk_frames: AtomicU32,
    /// The track the encode task writes Opus frames to, while a receiver is
    /// connected.
    pub active_track: Arc<Mutex<Option<ActiveTrack>>>,
    /// Session guard: at most one active receiver at a time.
    pub active_session: Arc<Mutex<Option<u64>>>,
    /// Name of the connected receiver device, reported via the `identify`
    /// WebSocket message. Exposed through `/api/status`.
    pub connected_device: Arc<Mutex<Option<String>>>,
    /// Round-trip latency of the connected receiver in milliseconds, reported
    /// via the `latency` WebSocket message. Exposed through `/api/status`.
    pub connected_latency: Arc<Mutex<Option<u32>>>,
    /// Audio encoding mode: 0=stable (20 ms frames, 128 kbps), 1=low_latency
    /// (10 ms frames, 96 kbps), 2=ultra (5 ms frames, 64 kbps). Toggled by
    /// `POST /api/settings`; the encode task reacts.
    pub mode: Arc<AtomicU8>,
    /// Rolling backend capture-to-callback latency in milliseconds, measured
    /// from cpal timestamps when the host provides them.
    pub capture_ms: Arc<Mutex<Option<f64>>>,
    /// Rolling capture callback to encoder-task receive latency in
    /// milliseconds. This measures AudioBridge queueing/processing before
    /// Opus encoding.
    pub processing_ms: Arc<Mutex<Option<f64>>>,
    /// Rolling Opus encode time in milliseconds.
    pub encoding_ms: Arc<Mutex<Option<f64>>>,
    /// One-way network latency (RTT/2) in milliseconds, polled from the peer's
    /// ICE candidate-pair stats. `None` while no receiver is connected.
    pub network_ms: Arc<Mutex<Option<f64>>>,
    /// Browser-reported jitter-buffer delay in milliseconds.
    pub jitter_buffer_ms: Arc<Mutex<Option<f64>>>,
    /// Browser-reported inbound RTP packet loss percentage.
    pub packet_loss_percent: Arc<Mutex<Option<f64>>>,
    /// Sender half of the control channel to the active receiver socket. Set
    /// when a session is acquired (after token validation), cleared on
    /// teardown. `/api/volume` and `/api/disconnect` push messages through it.
    pub control_tx: Arc<Mutex<Option<tokio::sync::mpsc::UnboundedSender<serde_json::Value>>>>,
    /// Whether the server should start with Windows (HKCU Run key). Read from
    /// the registry at construction; updated by `POST /api/settings`.
    pub launch_at_startup: Arc<AtomicBool>,
    /// Heartbeat settings for the signaling socket. Tests override this with
    /// short intervals.
    pub heartbeat: Arc<Mutex<HeartbeatConfig>>,
}

impl AppState {
    pub fn new() -> Self {
        let lan_ip = local_ip_address::local_ip().unwrap_or_else(|e| {
            tracing::warn!(error = %e, "could not detect LAN IP; falling back to 127.0.0.1");
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        });
        Self::with_token_and_lan_ip(generate_token(), lan_ip)
    }

    /// Construct state with a known token (used by tests) and loopback as the
    /// LAN IP so the pairing URL is deterministic.
    pub fn with_token(token: String) -> Self {
        Self::with_token_and_lan_ip(token, IpAddr::V4(Ipv4Addr::LOCALHOST))
    }

    fn with_token_and_lan_ip(token: String, lan_ip: IpAddr) -> Self {
        let (stats_tx, _rx) = watch::channel(serde_json::json!({
            "type": "stats",
            "frames": 0,
            "rms": 0.0,
            "peak": 0.0,
            "dropouts": 0,
            "dropped": 0,
        }));
        Self {
            pairing_token: token,
            lan_ip,
            port: 8765,
            stats: Arc::new(Mutex::new(CaptureStats::default())),
            stats_tx,
            dropped: Arc::new(AtomicU64::new(0)),
            sample_rate: AtomicU32::new(48_000),
            channels: AtomicU32::new(2),
            chunk_frames: AtomicU32::new(480),
            active_track: Arc::new(Mutex::new(None)),
            active_session: Arc::new(Mutex::new(None)),
            connected_device: Arc::new(Mutex::new(None)),
            connected_latency: Arc::new(Mutex::new(None)),
            mode: Arc::new(AtomicU8::new(0)),
            capture_ms: Arc::new(Mutex::new(None)),
            processing_ms: Arc::new(Mutex::new(None)),
            encoding_ms: Arc::new(Mutex::new(None)),
            network_ms: Arc::new(Mutex::new(None)),
            jitter_buffer_ms: Arc::new(Mutex::new(None)),
            packet_loss_percent: Arc::new(Mutex::new(None)),
            control_tx: Arc::new(Mutex::new(None)),
            launch_at_startup: Arc::new(AtomicBool::new(read_launch_at_startup())),
            heartbeat: Arc::new(Mutex::new(HeartbeatConfig::default())),
        }
    }
}

/// Read the "AudioBridge" value from the HKCU Run key. On non-Windows or on
/// any read failure, default to `false` with a warning.
fn read_launch_at_startup() -> bool {
    #[cfg(windows)]
    {
        use winreg::RegKey;
        use winreg::enums::HKEY_CURRENT_USER;
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        match hkcu.open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run") {
            Ok(key) => match key.get_value::<String, _>("AudioBridge") {
                Ok(_) => true,
                Err(e) => {
                    tracing::warn!(error = %e, "no AudioBridge Run key; launch_at_startup=false");
                    false
                }
            },
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "could not open Run registry key; launch_at_startup=false"
                );
                false
            }
        }
    }
    #[cfg(not(windows))]
    {
        tracing::warn!("launch_at_startup is only supported on Windows; defaulting to false");
        false
    }
}

/// Write or remove the "AudioBridge" value in the HKCU Run key so the server
/// starts with Windows. Only supported on Windows.
#[cfg(windows)]
fn set_launch_at_startup(enabled: bool) -> Result<()> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (key, _disposition) =
        hkcu.create_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run")?;
    if enabled {
        let exe = std::env::current_exe()?;
        key.set_value("AudioBridge", &exe.to_string_lossy().to_string())?;
    } else {
        match key.delete_value("AudioBridge") {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn set_launch_at_startup(_enabled: bool) -> Result<()> {
    anyhow::bail!("launch_at_startup is only supported on Windows")
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

/// Build the axum router: static files from the embedded `web/out` export (or
/// from disk when `AUDIOBRIDGE_DEV=1` is set), `GET /qr` serves the pairing QR
/// code, `GET /ws` is the WebRTC signaling channel, and `/api/*` is the
/// loopback-only control API. The `/qr`, `/ws`, and `/api/*` routes take
/// precedence over the static fallback via router order.
pub fn build_router(state: Arc<AppState>) -> Router {
    let router = Router::new()
        .route("/qr", get(qr_handler))
        .route("/ws", get(ws_handler))
        .route("/api/status", get(api_status))
        .route("/api/state", get(api_state))
        .route("/api/settings", post(api_settings))
        .route("/api/disconnect", post(api_disconnect))
        .route("/api/volume", post(api_volume));

    if std::env::var_os("AUDIOBRIDGE_DEV").is_some() {
        // Dev escape hatch: serve the UI from disk so it can be iterated on
        // without rebuilding the binary. The Next.js static export lives at
        // the workspace root under web/out.
        let web_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/out");
        let index_path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/out/index.html");
        router
            .fallback_service(ServeDir::new(web_dir).fallback(ServeFile::new(index_path)))
            .with_state(state)
    } else {
        // Default: serve the UI from the assets embedded into the binary.
        router
            .fallback_service(get(embedded::embedded_handler))
            .with_state(state)
    }
}

/// Reject non-loopback callers: the token and control endpoints must not be
/// reachable from other LAN devices over plain HTTP. Returns the 403 response
/// to send, or `None` when the caller is allowed.
fn loopback_or_forbidden(addr: &SocketAddr) -> Option<Response> {
    if is_loopback(&addr.ip()) {
        None
    } else {
        Some(StatusCode::FORBIDDEN.into_response())
    }
}

/// `GET /api/status` — full server status including the pairing token.
/// Loopback-only.
async fn api_status(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> Response {
    if let Some(resp) = loopback_or_forbidden(&addr) {
        return resp;
    }
    Json(status_json(&state)).into_response()
}

/// `GET /api/state` — public status without the token, pairing URL, or
/// settings. Safe to poll from the receiver page.
async fn api_state(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "running": true,
        "connected": connected_json(&state),
        "audio": audio_json(&state),
        "stats": stats_json(&state),
    }))
}

/// `POST /api/settings` — set the audio mode (legacy `low_latency` bool or new
/// `mode` string; `mode` wins when both are present) and/or launch-at-startup.
/// Loopback-only.
async fn api_settings(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(body): Json<serde_json::Value>,
) -> Response {
    if let Some(resp) = loopback_or_forbidden(&addr) {
        return resp;
    }
    if let Some(mode) = mode_from_settings(&body) {
        state.mode.store(mode as u8, Ordering::Relaxed);
    }
    if let Some(launch_at_startup) = body.get("launch_at_startup").and_then(|v| v.as_bool()) {
        match set_launch_at_startup(launch_at_startup) {
            Ok(()) => state
                .launch_at_startup
                .store(launch_at_startup, Ordering::Relaxed),
            Err(e) => {
                tracing::warn!(error = %e, "failed to update Run registry key");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(serde_json::json!({ "error": e.to_string() })),
                )
                    .into_response();
            }
        }
    }
    Json(serde_json::json!({
        "ok": true,
        "settings": settings_json(&state),
    }))
    .into_response()
}

/// `POST /api/disconnect` — tell the active receiver to tear down. Loopback-only.
async fn api_disconnect(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> Response {
    if let Some(resp) = loopback_or_forbidden(&addr) {
        return resp;
    }
    if let Some(tx) = state
        .control_tx
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
    {
        let _ = tx.send(serde_json::json!({ "type": "disconnect" }));
    }
    Json(serde_json::json!({ "ok": true })).into_response()
}

/// `POST /api/volume` — forward a volume level (0.0..=1.0) to the active
/// receiver. Loopback-only.
async fn api_volume(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(body): Json<serde_json::Value>,
) -> Response {
    if let Some(resp) = loopback_or_forbidden(&addr) {
        return resp;
    }
    let Some(volume) = body.get("volume").and_then(|v| v.as_f64()) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "missing or invalid volume" })),
        )
            .into_response();
    };
    if !(0.0..=1.0).contains(&volume) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "volume must be between 0.0 and 1.0" })),
        )
            .into_response();
    }
    if let Some(tx) = state
        .control_tx
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
    {
        let _ = tx.send(serde_json::json!({ "type": "volume", "value": volume }));
    }
    Json(serde_json::json!({ "ok": true })).into_response()
}

/// The `audio` object shared by `/api/status` and `/api/state`.
fn audio_json(state: &AppState) -> serde_json::Value {
    let mode = Mode::from_u8(state.mode.load(Ordering::Relaxed));
    serde_json::json!({
        "sample_rate": state.sample_rate.load(Ordering::Relaxed),
        "channels": state.channels.load(Ordering::Relaxed),
        "chunk_frames": state.chunk_frames.load(Ordering::Relaxed),
        "codec": "Opus",
        "bitrate": mode.bitrate(),
        "ptime": mode.ptime_ms(),
        "mode": mode.name(),
    })
}

/// The `stats` object shared by `/api/status` and `/api/state`.
fn stats_json(state: &AppState) -> serde_json::Value {
    let stats = state
        .stats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    serde_json::json!({
        "frames": stats.frames,
        "rms": stats.recent_rms,
        "peak": stats.peak_sample,
        "recent_peak": stats.recent_peak,
        "peak_rms": stats.peak_rms,
        "capture_latency_ms": stats.capture_latency_ms,
        "dropouts": stats.dropouts,
        "audio_dropouts": stats.dropouts,
        "capture_queue_drops": state.dropped.load(Ordering::Relaxed),
        "dropped": state.dropped.load(Ordering::Relaxed),
    })
}

/// The `connected` object, or `null` when no receiver has identified itself.
fn connected_json(state: &AppState) -> Option<serde_json::Value> {
    let device = state
        .connected_device
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let latency_ms = *state
        .connected_latency
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let jitter_buffer_ms = *state
        .jitter_buffer_ms
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let packet_loss_percent = *state
        .packet_loss_percent
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    device.map(|device| {
        serde_json::json!({
            "device": device,
            "latency_ms": latency_ms,
            "jitter_buffer_ms": jitter_buffer_ms,
            "packet_loss_percent": packet_loss_percent,
            "latency_breakdown": latency_breakdown_json(state),
        })
    })
}

/// The `settings` object (token-free) used by `/api/status` and
/// `/api/settings` responses.
fn settings_json(state: &AppState) -> serde_json::Value {
    let mode = Mode::from_u8(state.mode.load(Ordering::Relaxed));
    serde_json::json!({
        "low_latency": mode != Mode::Stable,
        "mode": mode.name(),
        "ptime": mode.ptime_ms(),
        "bitrate": mode.bitrate(),
        "launch_at_startup": state.launch_at_startup.load(Ordering::Relaxed),
    })
}

/// The `latency_breakdown` object for `/api/status`.
///
/// Only measured values are populated. `total_ms` and `output_ms` remain null
/// until AudioBridge has a trustworthy end-to-end/output measurement.
fn latency_breakdown_json(state: &AppState) -> serde_json::Value {
    let capture_ms = *state.capture_ms.lock().unwrap_or_else(|e| e.into_inner());
    let processing_ms = *state
        .processing_ms
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let encoding_ms = *state.encoding_ms.lock().unwrap_or_else(|e| e.into_inner());
    let network_ms = *state.network_ms.lock().unwrap_or_else(|e| e.into_inner());
    let jitter_buffer_ms = *state
        .jitter_buffer_ms
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    serde_json::json!({
        "capture_ms": capture_ms,
        "processing_ms": processing_ms,
        "encoding_ms": encoding_ms,
        "network_ms": network_ms,
        "webrtc_receive_ms": null,
        "jitter_buffer_ms": jitter_buffer_ms,
        "audio_output_ms": null,
        "receiver_ms": null,
        "total_ms": null,
    })
}

/// The full `/api/status` payload, including the pairing token.
fn status_json(state: &AppState) -> serde_json::Value {
    serde_json::json!({
        "running": true,
        "ready": true,
        "lan_ip": state.lan_ip,
        "port": state.port,
        "token": state.pairing_token,
        "pairing_url": pairing_url(&state.lan_ip, state.port, &state.pairing_token),
        "audio": audio_json(state),
        "stats": stats_json(state),
        "connected": connected_json(state),
        "latency_breakdown": latency_breakdown_json(state),
        "settings": settings_json(state),
    })
}

/// Serve an SVG QR code encoding the pairing URL. Loopback-only: the token
/// must not be handed out to other LAN devices over plain HTTP.
async fn qr_handler(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> Response {
    if !is_loopback(&addr.ip()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let url = pairing_url(&state.lan_ip, state.port, &state.pairing_token);
    match qrcode::QrCode::new(url.as_bytes()) {
        Ok(code) => {
            let svg = code.render::<qrcode::render::svg::Color>().build();
            // Embed the encoded URL as an SVG <title> so the QR's content is
            // discoverable (and the /qr test can assert it). The title must be
            // inserted after the start tag's attributes, or the SVG is invalid.
            let svg = insert_svg_title(&svg, &url);
            ([(header::CONTENT_TYPE, "image/svg+xml")], svg).into_response()
        }
        Err(e) => {
            tracing::error!(error = %e, "failed to generate QR code");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// Insert `<title>{title}</title>` immediately after the `<svg ...>` start
/// tag's closing `>`, keeping the document well-formed (attributes intact).
fn insert_svg_title(svg: &str, title: &str) -> String {
    let Some(start) = svg.find("<svg") else {
        return svg.to_string();
    };
    let Some(gt) = svg[start..].find('>') else {
        return svg.to_string();
    };
    let pos = start + gt + 1;
    format!(
        "{}<title>{}</title>{}",
        &svg[..pos],
        xml_escape(title),
        &svg[pos..]
    )
}

/// Escape a string for safe inclusion in XML/HTML text content.
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    // Origin check before upgrade (CSWSH protection): a mismatched origin is
    // rejected with a plain HTTP 403, before any WebSocket frame is sent.
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if !origin_allowed(origin, host) {
        return StatusCode::FORBIDDEN.into_response();
    }
    // An empty token counts as missing.
    let token = params.get("token").filter(|t| !t.is_empty()).cloned();
    ws.on_upgrade(move |socket| handle_socket(socket, state, token))
}

/// Session guard: at most one active receiver at a time. Returns `Ok(())` if
/// the session can be acquired, or an error message if another receiver is
/// already connected.
pub fn try_acquire_session(state: &AppState) -> Result<(), String> {
    let mut session = state
        .active_session
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if session.is_some() {
        return Err("another receiver is connected".to_string());
    }
    *session = Some(next_session_id());
    Ok(())
}

/// Release the session guard (on WS close or failed peer creation).
pub fn release_session(state: &AppState) {
    let mut session = state
        .active_session
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    *session = None;
}

fn next_session_id() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    COUNTER.fetch_add(1, Ordering::Relaxed)
}

fn clear_active_track(state: &AppState) {
    let mut active = state.active_track.lock().unwrap_or_else(|e| e.into_inner());
    *active = None;
}

/// Notify the active receiver (if any) that the default output device
/// changed. Returns `true` if a receiver was notified. Called by the capture
/// thread when it detects a device change.
pub fn notify_device_changed(state: &AppState) -> bool {
    let tx = state
        .control_tx
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    match tx {
        Some(tx) => {
            let _ = tx.send(serde_json::json!({ "type": "device_changed" }));
            true
        }
        None => false,
    }
}

/// Stable identity of the current default output device (cpal `DeviceId`),
/// used to detect device changes. `None` when no default output device is
/// available.
fn default_device_id() -> Option<String> {
    let host = cpal::default_host();
    let device = host.default_output_device()?;
    device.id().ok().map(|id| id.to_string())
}

/// Generate a 10-character URL-safe pairing token (alphanumeric).
pub fn generate_token() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::rng();
    (0..10)
        .map(|_| ALPHABET[rng.random_range(0..ALPHABET.len())] as char)
        .collect()
}

/// Constant-time token comparison so a timing side channel cannot leak the
/// token character by character.
pub fn token_matches(expected: &str, provided: &str) -> bool {
    expected.as_bytes().ct_eq(provided.as_bytes()).into()
}

/// Build the pairing URL from the LAN IP, port, and token. Shared by main.rs
/// (startup print) and the `/qr` handler so both always agree.
pub fn pairing_url(ip: &IpAddr, port: u16, token: &str) -> String {
    let host = match ip {
        IpAddr::V6(v6) => format!("[{v6}]"),
        IpAddr::V4(v4) => v4.to_string(),
    };
    format!("http://{host}:{port}/?token={token}")
}

/// True when the peer address is a loopback address (127.0.0.1, ::1). The QR
/// endpoint is loopback-only so the token is not served to other LAN devices.
pub fn is_loopback(ip: &IpAddr) -> bool {
    ip.is_loopback()
}

/// Decide whether a WebSocket `Origin` header may connect. Missing origins
/// (curl, native clients) are allowed; otherwise the origin's host must match
/// the request `Host` header or be a loopback host. This is the standard
/// cross-site WebSocket hijacking (CSWSH) mitigation.
pub fn origin_allowed(origin: Option<&str>, host: &str) -> bool {
    let Some(origin) = origin else {
        return true;
    };
    let Some(origin_host) = origin_host(origin) else {
        return false;
    };
    let host = host_without_port(host);
    origin_host == host
        || origin_host == "localhost"
        || origin_host == "127.0.0.1"
        || origin_host == "::1"
}

/// Extract the host from an Origin header value ("scheme://host[:port]").
fn origin_host(origin: &str) -> Option<&str> {
    let rest = origin.split("://").nth(1)?;
    Some(host_without_port(rest))
}

/// Strip the port (and IPv6 brackets) from a host string.
fn host_without_port(host: &str) -> &str {
    if let Some(rest) = host.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(host);
    }
    host.split(':').next().unwrap_or(host)
}

/// Handle a single WebSocket signaling client: hello, then offer/ICE exchange,
/// forwarding server-pushed messages (answer, ice, state, stats, error).
async fn handle_socket(mut socket: WebSocket, state: Arc<AppState>, token: Option<String>) {
    // Token validation happens before the hello message is sent. A missing or
    // wrong token gets a close frame with a dedicated code so the receiver
    // page can distinguish "pairing failed" from a normal disconnect.
    let Some(provided) = token else {
        let _ = socket
            .send(Message::Close(Some(CloseFrame {
                code: 4001,
                reason: "missing pairing token".into(),
            })))
            .await;
        return;
    };
    if !token_matches(&state.pairing_token, &provided) {
        let _ = socket
            .send(Message::Close(Some(CloseFrame {
                code: 4002,
                reason: "invalid pairing token".into(),
            })))
            .await;
        return;
    }

    // The control channel lets the loopback HTTP API (`/api/volume`,
    // `/api/disconnect`) push messages to this socket. The sender lives in
    // `state.control_tx` and is cleared on teardown.
    let (control_tx, mut control_rx) = tokio::sync::mpsc::unbounded_channel::<serde_json::Value>();
    *state.control_tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(control_tx);

    // Heartbeat: ping every `ping_interval`; if no pong arrives within
    // `timeout` (two missed pings), the receiver is gone and the session is
    // closed with code 4003. Browsers auto-respond to pings, so healthy
    // clients are never affected. The first tick is delayed by one interval so
    // short-lived connections never see a ping.
    let heartbeat = *state.heartbeat.lock().unwrap_or_else(|e| e.into_inner());
    let mut heartbeat_tick = tokio::time::interval_at(
        tokio::time::Instant::now() + heartbeat.ping_interval,
        heartbeat.ping_interval,
    );
    heartbeat_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_pong = tokio::time::Instant::now();

    // Poll the peer's ICE candidate-pair stats once per second to derive the
    // one-way network latency (RTT/2) for the `/api/status` breakdown.
    let mut network_stats_tick = tokio::time::interval(Duration::from_secs(1));
    network_stats_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let mode = Mode::from_u8(state.mode.load(Ordering::Relaxed));
    let hello = serde_json::json!({
        "type": "hello",
        "sample_rate": state.sample_rate.load(Ordering::Relaxed),
        "channels": state.channels.load(Ordering::Relaxed),
        "chunk_frames": state.chunk_frames.load(Ordering::Relaxed),
        "buffer_ms": 10,
        "ptime": mode.ptime_ms(),
        "mode": mode.name(),
    });
    if socket
        .send(Message::Text(hello.to_string().into()))
        .await
        .is_err()
    {
        return;
    }

    // Channel the peer handler pushes ice/state messages into; the loop below
    // is the only task that writes to the socket.
    let (msg_tx, mut msg_rx) = tokio::sync::mpsc::unbounded_channel::<Message>();
    let mut stats_rx = state.stats_tx.subscribe();
    let mut peer: Option<Arc<dyn PeerConnection>> = None;

    loop {
        tokio::select! {
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                            match value.get("type").and_then(|t| t.as_str()) {
                                Some("offer") => {
                                    if peer.is_some() {
                                        continue;
                                    }
                                    let sdp = value
                                        .get("sdp")
                                        .and_then(|s| s.as_str())
                                        .unwrap_or_default()
                                        .to_owned();
                                    match try_acquire_session(&state) {
                                        Ok(()) => {
                                            match create_peer(Arc::clone(&state), msg_tx.clone(), sdp).await {
                                                Ok(pc) => peer = Some(pc),
                                                Err(e) => {
                                                    release_session(&state);
                                                    let msg = serde_json::json!({
                                                        "type": "error",
                                                        "message": format!("failed to create peer: {e:#}"),
                                                    });
                                                    if socket.send(Message::Text(msg.to_string().into())).await.is_err() {
                                                        break;
                                                    }
                                                }
                                            }
                                        }
                                        Err(message) => {
                                            let msg = serde_json::json!({ "type": "error", "message": message });
                                            if socket.send(Message::Text(msg.to_string().into())).await.is_err() {
                                                break;
                                            }
                                        }
                                    }
                                }
                                Some("ice") => {
                                    if let Some(pc) = &peer {
                                        if let Some(candidate) = value.get("candidate").and_then(parse_ice_candidate) {
                                            if let Err(e) = pc.add_ice_candidate(candidate).await {
                                                tracing::debug!(error = %e, "add_ice_candidate failed");
                                            }
                                        }
                                    }
                                }
                                Some("identify") => {
                                    if let Some(device) = value.get("device").and_then(|d| d.as_str()) {
                                        *state
                                            .connected_device
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner()) = Some(device.to_owned());
                                    }
                                }
                                Some("latency") => {
                                    if let Some(ms) = value.get("ms").and_then(|m| m.as_u64()) {
                                        *state
                                            .connected_latency
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner()) = Some(ms as u32);
                                    }
                                }
                                Some("latency_report") => {
                                    if let Some(ms) = value.get("network_ms").and_then(|m| m.as_f64()) {
                                        if ms.is_finite() && ms >= 0.0 {
                                            *state.network_ms.lock().unwrap_or_else(|e| e.into_inner()) = Some(ms);
                                        }
                                    }
                                    if let Some(ms) = value.get("jitter_buffer_ms").and_then(|m| m.as_f64()) {
                                        if ms.is_finite() && ms >= 0.0 {
                                            *state
                                                .jitter_buffer_ms
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner()) = Some(ms);
                                        }
                                    }
                                    if let Some(pct) = value.get("packet_loss_percent").and_then(|m| m.as_f64()) {
                                        if pct.is_finite() && pct >= 0.0 {
                                            *state
                                                .packet_loss_percent
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner()) = Some(pct);
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    Some(Ok(Message::Pong(_))) => {
                        // The receiver answered a ping; reset the timeout.
                        last_pong = tokio::time::Instant::now();
                    }
                    Some(Ok(Message::Close(_))) => break,
                    Some(Err(_)) => break,
                    _ => {}
                }
            }
            _ = heartbeat_tick.tick() => {
                // No pong within the timeout (two missed pings): the receiver
                // is gone. Close with a dedicated code so the receiver page
                // can distinguish a timeout from a normal disconnect.
                if last_pong.elapsed() >= heartbeat.timeout {
                    let _ = socket
                        .send(Message::Close(Some(CloseFrame {
                            code: 4003,
                            reason: "session timeout".into(),
                        })))
                        .await;
                    // Complete the close handshake: keep reading until the
                    // receiver acknowledges the close (or a short grace period
                    // elapses) so the TCP connection closes cleanly (FIN)
                    // instead of being reset, which would discard the close
                    // frame on the receiver's side.
                    let grace_deadline =
                        tokio::time::Instant::now() + Duration::from_secs(2);
                    loop {
                        match tokio::time::timeout_at(grace_deadline, socket.recv()).await {
                            Ok(Some(Ok(Message::Close(_)))) => break,
                            Ok(Some(Ok(_))) => continue,
                            _ => break,
                        }
                    }
                    break;
                }
                if socket
                    .send(Message::Ping(Bytes::from_static(b"audiobridge")))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            control = control_rx.recv() => {
                match control {
                    Some(msg) => {
                        // A disconnect control message tears the session down;
                        // anything else (e.g. volume) is forwarded to the socket.
                        if msg.get("type").and_then(|t| t.as_str()) == Some("disconnect") {
                            break;
                        }
                        if socket.send(Message::Text(msg.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                    None => break,
                }
            }
            outgoing = msg_rx.recv() => {
                match outgoing {
                    Some(msg) => {
                        if socket.send(msg).await.is_err() {
                            break;
                        }
                    }
                    None => break,
                }
            }
            _ = stats_rx.changed() => {
                let msg = stats_rx.borrow_and_update().clone();
                if socket.send(Message::Text(msg.to_string().into())).await.is_err() {
                    break;
                }
            }
            _ = network_stats_tick.tick() => {
                if let Some(pc) = &peer {
                    let report = pc.get_stats(Instant::now(), StatsSelector::None).await;
                    let one_way_ms = network_ms_from_stats(&report);
                    *state.network_ms.lock().unwrap_or_else(|e| e.into_inner()) = one_way_ms;
                }
            }
        }
    }

    // Teardown: close the peer, release the session, and clear the control
    // channel and connected-device state.
    if let Some(pc) = peer.take() {
        let _ = pc.close().await;
    }
    clear_active_track(&state);
    release_session(&state);
    *state.control_tx.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *state
        .connected_device
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
    *state
        .connected_latency
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
    *state.network_ms.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *state.capture_ms.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *state
        .processing_ms
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
    *state.encoding_ms.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *state
        .jitter_buffer_ms
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
    *state
        .packet_loss_percent
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
    tracing::debug!("websocket client disconnected");
}

/// Map a browser `RTCIceCandidateInit` JSON object (camelCase) to the rtc
/// snake_case struct.
fn parse_ice_candidate(value: &serde_json::Value) -> Option<RTCIceCandidateInit> {
    Some(RTCIceCandidateInit {
        candidate: value.get("candidate")?.as_str()?.to_owned(),
        sdp_mid: value
            .get("sdpMid")
            .and_then(|v| v.as_str())
            .map(str::to_owned),
        sdp_mline_index: value
            .get("sdpMLineIndex")
            .and_then(|v| v.as_u64())
            .map(|i| i as u16),
        username_fragment: value
            .get("usernameFragment")
            .and_then(|v| v.as_str())
            .map(str::to_owned),
        url: None,
    })
}

/// Handler trait object pushed into the peer connection. Forwards ICE
/// candidates and connection-state changes over the signaling WebSocket.
struct PeerHandler {
    tx: tokio::sync::mpsc::UnboundedSender<Message>,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for PeerHandler {
    async fn on_ice_candidate(&self, event: RTCPeerConnectionIceEvent) {
        // The end-of-candidates event carries an empty candidate; skip it.
        match event.candidate.to_json() {
            Ok(init) if !init.candidate.is_empty() => {
                let msg = serde_json::json!({
                    "type": "ice",
                    "candidate": init,
                });
                let _ = self.tx.send(Message::Text(msg.to_string().into()));
            }
            _ => {}
        }
    }

    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        let msg = serde_json::json!({
            "type": "state",
            "state": state.to_string(),
        });
        let _ = self.tx.send(Message::Text(msg.to_string().into()));
    }
}

/// Build a peer connection for an incoming offer, add the sendonly Opus track,
/// answer, and store the track for the encode task.
async fn create_peer(
    state: Arc<AppState>,
    msg_tx: tokio::sync::mpsc::UnboundedSender<Message>,
    offer_sdp: String,
) -> Result<Arc<dyn PeerConnection>> {
    let mut media_engine = MediaEngine::default();
    // Register Opus with stereo=1 FIRST: `add_codec` deduplicates by
    // (mime_type, payload_type), so registering after `register_default_codecs`
    // would silently keep the non-stereo fmtp.
    media_engine.register_codec(
        RTCRtpCodecParameters {
            rtp_codec: RTCRtpCodec {
                mime_type: MIME_TYPE_OPUS.to_owned(),
                clock_rate: 48000,
                channels: 2,
                sdp_fmtp_line: "minptime=10;useinbandfec=1;stereo=1".to_owned(),
                rtcp_feedback: vec![],
            },
            payload_type: 111,
        },
        RtpCodecKind::Audio,
    )?;
    media_engine.register_default_codecs()?;

    let mut setting_engine = SettingEngine::default();
    // mDNS must stay enabled so browser-obfuscated candidates (.local) can be
    // resolved on the same subnet. The builder default is Disabled and the
    // SettingEngine default is QueryOnly, so set QueryAndGather explicitly.
    setting_engine.set_multicast_dns_mode(MulticastDnsMode::QueryAndGather);

    let handler = Arc::new(PeerHandler { tx: msg_tx.clone() });

    let pc = PeerConnectionBuilder::new()
        .with_configuration(RTCConfigurationBuilder::default().build())
        .with_media_engine(media_engine)
        .with_setting_engine(setting_engine)
        .with_handler(handler)
        .with_udp_addrs(vec!["0.0.0.0:0".to_owned()])
        .build()
        .await?;

    let result = async {
        let ssrc = rand::random::<u32>();
        let track = Arc::new(TrackLocalStaticSample::new(MediaStreamTrack::new(
            "audio-stream".to_owned(),
            "audio-track".to_owned(),
            "audio-label".to_owned(),
            RtpCodecKind::Audio,
            vec![RTCRtpEncodingParameters {
                rtp_coding_parameters: RTCRtpCodingParameters {
                    ssrc: Some(ssrc),
                    ..Default::default()
                },
                codec: RTCRtpCodec {
                    mime_type: "audio/opus".to_owned(),
                    clock_rate: 48000,
                    channels: 2,
                    sdp_fmtp_line: "minptime=10;useinbandfec=1;stereo=1".to_owned(),
                    rtcp_feedback: vec![],
                },
                ..Default::default()
            }],
        ))?);
        pc.add_track(Arc::clone(&track) as Arc<dyn TrackLocal>)
            .await?;

        let offer = RTCSessionDescription::offer(offer_sdp)?;
        pc.set_remote_description(offer).await?;

        let answer = pc.create_answer(None).await?;
        pc.set_local_description(answer.clone()).await?;

        let answer_msg = serde_json::json!({
            "type": "answer",
            "sdp": answer.sdp,
        });
        let _ = msg_tx.send(Message::Text(answer_msg.to_string().into()));

        *state.active_track.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(ActiveTrack { track, ssrc });
        Ok::<(), anyhow::Error>(())
    }
    .await;

    match result {
        Ok(()) => Ok(Arc::new(pc)),
        Err(e) => {
            let _ = pc.close().await;
            Err(e)
        }
    }
}

/// Handle used by [`run`] to shut the capture thread down cleanly.
pub struct CaptureHandle {
    shutdown: std::sync::mpsc::Sender<()>,
    paused: std::sync::mpsc::Receiver<()>,
}

/// Start the capture thread and the Opus encode task, waiting until the
/// capture stream is actually running (or has failed).
pub async fn spawn_capture(state: Arc<AppState>) -> Result<CaptureHandle> {
    let (chunk_tx, chunk_rx) = tokio::sync::mpsc::channel::<CapturedAudioChunk>(200);
    let (shutdown_tx, shutdown_rx) = std::sync::mpsc::channel::<()>();
    let (paused_tx, paused_rx) = std::sync::mpsc::channel::<()>();
    let (startup_tx, startup_rx) = tokio::sync::oneshot::channel::<Result<()>>();

    let capture_state = Arc::clone(&state);
    std::thread::Builder::new()
        .name("audiobridge-capture".to_string())
        .spawn(move || {
            let mut stream = match build_capture_stream(&capture_state, chunk_tx.clone()) {
                Ok(s) => {
                    let _ = startup_tx.send(Ok(()));
                    s
                }
                Err(e) => {
                    let _ = startup_tx.send(Err(e));
                    return;
                }
            };
            // Identity of the device the stream was built on. Polled every ~2
            // seconds; when it changes the stream is restarted on the new
            // default device.
            let mut current_device = default_device_id();
            let mut poll_count = 0u32;
            loop {
                match shutdown_rx.recv_timeout(Duration::from_secs(1)) {
                    Ok(()) => {
                        if let Err(e) = stream.pause() {
                            tracing::warn!(error = %e, "failed to pause capture stream");
                        }
                        let _ = paused_tx.send(());
                        break;
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        poll_count += 1;
                        // Poll the default output device roughly every 2 s.
                        if poll_count % 2 == 0 {
                            let new_device = default_device_id();
                            if new_device != current_device {
                                tracing::info!(
                                    old = ?current_device,
                                    new = ?new_device,
                                    "default output device changed; restarting capture"
                                );
                                notify_device_changed(&capture_state);
                                match build_capture_stream(&capture_state, chunk_tx.clone()) {
                                    Ok(new_stream) => {
                                        if let Err(e) = stream.pause() {
                                            tracing::warn!(
                                                error = %e,
                                                "failed to pause old capture stream"
                                            );
                                        }
                                        stream = new_stream;
                                        current_device = new_device;
                                    }
                                    Err(e) => {
                                        tracing::warn!(
                                            error = %e,
                                            "failed to restart capture on new device; keeping old stream"
                                        );
                                    }
                                }
                            }
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .context("failed to spawn capture thread")?;

    tokio::spawn(encode_task(chunk_rx, Arc::clone(&state)));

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
///
/// A smaller-than-default WASAPI input buffer (5 ms at 48 kHz) is requested
/// first to reduce capture latency; if the device rejects it the stream is
/// rebuilt with the device's default buffer size. `state.chunk_frames` always
/// reflects the buffer size actually in use.
fn build_capture_stream(
    state: &Arc<AppState>,
    chunk_tx: tokio::sync::mpsc::Sender<CapturedAudioChunk>,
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
    let default_config: cpal::StreamConfig = supported.into();
    let channels = default_config.channels as usize;

    // The device period (frames per callback) is the chunk size. Fall back to
    // 10 ms worth of frames if the device does not report a range.
    let default_chunk_frames = match supported.buffer_size() {
        cpal::SupportedBufferSize::Range { min, .. } => *min,
        cpal::SupportedBufferSize::Unknown => default_config.sample_rate * 10 / 1000,
    };

    // Try a 5 ms input buffer first (240 frames at 48 kHz). WASAPI shared-mode
    // capture latency is dominated by the buffer size, so a smaller buffer
    // directly reduces the capture stage. Devices that only support their
    // default period reject the request; fall back to the default config.
    let mut stream_config = default_config;
    stream_config.buffer_size = cpal::BufferSize::Fixed(240);
    let (stream, chunk_frames, buffer_size_used) =
        match build_input_stream(&device, stream_config, state, &chunk_tx, channels) {
            Ok(s) => (s, 240, "fixed(240)"),
            Err(_) => {
                tracing::warn!(
                    device = %device_description,
                    "device rejected 5 ms capture buffer; falling back to device default"
                );
                let stream =
                    build_input_stream(&device, default_config, state, &chunk_tx, channels)
                        .context("failed to build loopback capture stream")?;
                (stream, default_chunk_frames, "default")
            }
        };

    state
        .sample_rate
        .store(default_config.sample_rate, Ordering::Relaxed);
    state
        .channels
        .store(default_config.channels as u32, Ordering::Relaxed);
    state.chunk_frames.store(chunk_frames, Ordering::Relaxed);

    tracing::info!(
        device = %device_description,
        sample_rate = default_config.sample_rate,
        channels = default_config.channels,
        sample_format = ?sample_format,
        chunk_frames = chunk_frames,
        buffer_size = buffer_size_used,
        "starting loopback capture"
    );

    stream.play().context("failed to start capture stream")?;
    Ok(stream)
}

/// Build a loopback capture stream with the given config, wiring the data and
/// error callbacks into `state` and `chunk_tx`.
fn build_input_stream(
    device: &cpal::Device,
    stream_config: cpal::StreamConfig,
    state: &Arc<AppState>,
    chunk_tx: &tokio::sync::mpsc::Sender<CapturedAudioChunk>,
    channels: usize,
) -> Result<cpal::Stream, cpal::Error> {
    let stats_cb = Arc::clone(&state.stats);
    let dropped_cb = Arc::clone(&state.dropped);
    let chunk_tx_cb = chunk_tx.clone();
    let capture_latency_cb = Arc::clone(&state.capture_ms);
    let chunk_frames_cb = Arc::clone(state);
    let data_cb = move |data: &[f32], info: &cpal::InputCallbackInfo| {
        let mut s = stats_cb.lock().unwrap_or_else(|e| e.into_inner());
        let frames = (data.len() / channels) as u32;
        // The WASAPI callback period is the device period regardless of the
        // requested buffer size, so record the actual chunk size here.
        chunk_frames_cb
            .chunk_frames
            .store(frames, Ordering::Relaxed);
        let rms = compute_rms(data);
        let peak = compute_peak(data);
        let capture_latency_ms = capture_delta_ms(info.timestamp());
        s.frames += u64::from(frames);
        s.last_frame_frames = frames;
        s.recent_rms = rms;
        s.recent_peak = peak;
        if rms > s.peak_rms {
            s.peak_rms = rms;
        }
        if peak > s.peak_sample {
            s.peak_sample = peak;
        }
        s.capture_latency_ms = capture_latency_ms;
        drop(s);
        if let Some(ms) = capture_latency_ms {
            update_rolling_ms(&capture_latency_cb, ms);
        }
        // Non-blocking hand-off to the encode task. On a full channel the
        // chunk is dropped and counted.
        let chunk = CapturedAudioChunk {
            samples: data.to_vec(),
            frames,
            timestamp: CaptureTimestamp {
                capture_to_callback: capture_latency_ms
                    .map(|ms| Duration::from_secs_f64(ms / 1000.0)),
            },
        };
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

    device.build_input_stream::<f32, _, _>(stream_config, data_cb, err_cb, None)
}

/// Drain the chunk channel and encode Opus frames into the active track. In
/// stable mode two 10 ms chunks are buffered into one 20 ms frame; in
/// low-latency mode each 10 ms chunk is encoded as its own 10 ms frame; in
/// ultra mode each 10 ms chunk is split into two 5 ms frames. The mode is read
/// from `state.mode` every loop iteration; on a change the encoder is
/// reconfigured and any partial frame is dropped. If the channel is empty for
/// more than a second (WASAPI delivers nothing during silence), the
/// partial-frame buffer is reset.
async fn encode_task(
    mut rx: tokio::sync::mpsc::Receiver<CapturedAudioChunk>,
    state: Arc<AppState>,
) {
    let sample_rate = state.sample_rate.load(Ordering::Relaxed);
    if sample_rate != 48_000 {
        tracing::error!(
            sample_rate,
            "opus encoding requires a 48 kHz capture stream"
        );
        return;
    }
    let mut enc = match opus::OpusEncoder::new() {
        Ok(e) => e,
        Err(e) => {
            tracing::error!(error = %e, "failed to create opus encoder");
            return;
        }
    };

    let mut pending: Vec<f32> = Vec::with_capacity(Mode::Stable.frame_samples());
    let mut out = vec![0u8; 4000];
    // The encoder starts in stable mode (see `OpusEncoder::new`).
    let mut current_mode = Mode::Stable;

    loop {
        let mode = Mode::from_u8(state.mode.load(Ordering::Relaxed));
        let frame_samples = mode.frame_samples();
        let duration_ms = mode.ptime_ms();

        // React to a mode change: reconfigure the encoder and drop any partial
        // frame buffered under the previous mode.
        if mode != current_mode {
            current_mode = mode;
            if let Err(e) = enc.set_mode(mode) {
                tracing::warn!(error = %e, "failed to reconfigure opus encoder");
            }
            pending.clear();
        }

        tokio::select! {
            chunk = rx.recv() => {
                match chunk {
                    Some(chunk) => {
                        let arrived = Instant::now();
                        pending.extend_from_slice(&chunk.samples);
                        let mut handed_off = false;
                        for frame in drain_frames(&mut pending, frame_samples) {
                            let encode_started = Instant::now();
                            match enc.encode(&frame, &mut out) {
                                Ok(n) => {
                                    update_rolling_ms(
                                        &state.encoding_ms,
                                        encode_started.elapsed().as_secs_f64() * 1000.0,
                                    );
                                    let data = Bytes::copy_from_slice(&out[..n]);
                                    let active = state
                                        .active_track
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .clone();
                                    if let Some(active) = active {
                                        let sample = Sample {
                                            data,
                                            duration: Duration::from_millis(duration_ms),
                                            ..Sample::default()
                                        };
                                        if let Err(e) = active
                                            .track
                                            .sample_writer(active.ssrc, 111)
                                            .write_sample(&sample)
                                            .await
                                        {
                                            tracing::debug!(error = %e, "write_sample failed (expected during teardown)");
                                        }
                                        handed_off = true;
                                    }
                                }
                                Err(e) => tracing::debug!(error = %e, "opus encode failed"),
                            }
                        }
                        // Rolling AudioBridge queue/processing latency:
                        // callback hand-off to this encode task receiving and
                        // handing one or more complete frames to WebRTC.
                        if handed_off {
                            let elapsed_ms = arrived.elapsed().as_secs_f64() * 1000.0;
                            update_rolling_ms(&state.processing_ms, elapsed_ms);
                        }
                    }
                    None => break,
                }
            }
            _ = tokio::time::sleep(Duration::from_secs(1)) => {
                // Silence gap: drop any partial frame so stale audio is not
                // mixed into the next real frame.
                if !pending.is_empty() {
                    pending.clear();
                }
            }
        }
    }
}

/// Drain as many complete `frame_samples`-sized frames as `pending` holds,
/// returning them in order. In ultra mode a 10 ms chunk (960 interleaved
/// samples) yields two 5 ms frames (480 interleaved samples each). Extracted
/// from the encode task so the frame splitting is unit-testable.
fn drain_frames(pending: &mut Vec<f32>, frame_samples: usize) -> Vec<Vec<f32>> {
    let mut frames = Vec::new();
    while pending.len() >= frame_samples {
        frames.push(pending.drain(..frame_samples).collect());
    }
    frames
}

/// Resolve the requested mode from a `POST /api/settings` body. The new
/// `mode` string wins over the legacy `low_latency` bool when both are
/// present. Returns `None` when neither field is present or valid.
fn mode_from_settings(body: &serde_json::Value) -> Option<Mode> {
    if let Some(name) = body.get("mode").and_then(|v| v.as_str()) {
        return Mode::from_name(name);
    }
    body.get("low_latency")
        .and_then(|v| v.as_bool())
        .map(|low_latency| {
            if low_latency {
                Mode::LowLatency
            } else {
                Mode::Stable
            }
        })
}

fn update_rolling_ms(slot: &Arc<Mutex<Option<f64>>>, elapsed_ms: f64) {
    if !elapsed_ms.is_finite() || elapsed_ms < 0.0 {
        return;
    }
    let mut value = slot.lock().unwrap_or_else(|e| e.into_inner());
    *value = Some(match *value {
        Some(prev) => prev * 0.8 + elapsed_ms * 0.2,
        None => elapsed_ms,
    });
}

/// Capture-stage latency in milliseconds from the stream timestamps.
///
/// WASAPI loopback reports the captured buffer's render position, which sits
/// ahead of the callback instant (the audio is queued in the device's render
/// buffer), so `callback - capture` is negative and the plain subtraction
/// yields nothing. The absolute difference is taken instead; the first
/// callback can also report a zero clock position, which the sanity bound
/// discards.
fn capture_delta_ms(timestamp: cpal::InputStreamTimestamp) -> Option<f64> {
    let delta = timestamp
        .callback
        .checked_duration_since(timestamp.capture)
        .or_else(|| timestamp.capture.checked_duration_since(timestamp.callback))?;
    let ms = delta.as_secs_f64() * 1000.0;
    (ms <= 1000.0).then_some(ms)
}

/// One-way network latency (RTT/2) in milliseconds from the peer's ICE
/// candidate-pair stats. Prefers the nominated pair; falls back to the first
/// pair with a measured round-trip time. `None` when no RTT has been measured
/// yet.
fn network_ms_from_stats(report: &RTCStatsReport) -> Option<f64> {
    let mut nominated = None;
    let mut any = None;
    for pair in report.candidate_pairs() {
        if pair.current_round_trip_time <= 0.0 {
            continue;
        }
        let one_way_ms = pair.current_round_trip_time * 1000.0 / 2.0;
        if pair.nominated {
            nominated = Some(one_way_ms);
            break;
        }
        any.get_or_insert(one_way_ms);
    }
    nominated.or(any)
}

/// Broadcast a stats JSON message and log a Phase 1-style line every second.
async fn stats_task(state: Arc<AppState>) {
    let mut interval = tokio::time::interval(Duration::from_secs(1));
    let start = std::time::Instant::now();
    loop {
        interval.tick().await;
        let stats = state
            .stats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let dropped = state.dropped.load(Ordering::Relaxed);
        let msg = serde_json::json!({
            "type": "stats",
            "frames": stats.frames,
            "rms": stats.recent_rms,
            "peak": stats.peak_sample,
            "recent_peak": stats.recent_peak,
            "peak_rms": stats.peak_rms,
            "capture_latency_ms": stats.capture_latency_ms,
            "dropouts": stats.dropouts,
            "audio_dropouts": stats.dropouts,
            "capture_queue_drops": dropped,
            "dropped": dropped,
        });
        tracing::info!(
            "{:.1}s | frames: {} | last cb: {} frames | rms: {:.3} | peak: {:.3} | dropouts: {} | queue drops: {}",
            start.elapsed().as_secs_f32(),
            stats.frames,
            stats.last_frame_frames,
            stats.recent_rms,
            stats.peak_sample,
            stats.dropouts,
            dropped,
        );
        let _ = state.stats_tx.send(msg);
    }
}

/// Serve the router, run capture encoding and the stats task, and shut down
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
        // ConnectInfo is required by the /qr handler (loopback check).
        result = axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>()) => {
            result?;
        }
    }

    // Clean shutdown: pause capture and report final stats.
    let _ = handle.shutdown.send(());
    let _ = handle.paused.recv_timeout(Duration::from_secs(2));
    let stats = state
        .stats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    println!(
        "[INFO] final stats: frames: {} | rms: {:.3} | peak: {:.3} | dropouts: {} | queue drops: {}",
        stats.frames,
        stats.recent_rms,
        stats.peak_sample,
        stats.dropouts,
        state.dropped.load(Ordering::Relaxed),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_loopback_accepts_loopback_addresses() {
        assert!(is_loopback(&"127.0.0.1".parse().unwrap()));
        assert!(is_loopback(&"::1".parse().unwrap()));
        assert!(!is_loopback(&"192.168.1.5".parse().unwrap()));
    }

    #[test]
    fn origin_allowed_rules() {
        // Matching host (with port on both sides) is allowed.
        assert!(origin_allowed(
            Some("http://192.168.1.5:8765"),
            "192.168.1.5:8765"
        ));
        // Mismatched host is rejected.
        assert!(!origin_allowed(
            Some("http://evil.example"),
            "192.168.1.5:8765"
        ));
        // Missing origin (curl, tests) is allowed.
        assert!(origin_allowed(None, "192.168.1.5:8765"));
        // Loopback origins are allowed even when the Host header is a LAN IP.
        assert!(origin_allowed(
            Some("http://localhost:8765"),
            "192.168.1.5:8765"
        ));
        assert!(origin_allowed(
            Some("http://127.0.0.1:8765"),
            "192.168.1.5:8765"
        ));
        assert!(origin_allowed(
            Some("http://[::1]:8765"),
            "192.168.1.5:8765"
        ));
        // Malformed / opaque origins are rejected.
        assert!(!origin_allowed(Some("null"), "192.168.1.5:8765"));
        assert!(!origin_allowed(Some("not-a-url"), "192.168.1.5:8765"));
    }

    #[test]
    fn token_matches_compares_correctly() {
        assert!(token_matches("abc123", "abc123"));
        assert!(!token_matches("abc123", "abc124"));
        // Different lengths must not match either.
        assert!(!token_matches("abc123", "abc"));
    }

    #[test]
    fn generate_token_is_10_alphanumeric_chars() {
        let token = generate_token();
        assert_eq!(token.len(), 10);
        assert!(token.chars().all(|c| c.is_ascii_alphanumeric()));
    }

    #[test]
    fn pairing_url_uses_lan_ip_port_and_token() {
        assert_eq!(
            pairing_url(&"192.168.1.5".parse().unwrap(), 8765, "abc123"),
            "http://192.168.1.5:8765/?token=abc123"
        );
        // IPv6 hosts must be bracketed.
        assert_eq!(
            pairing_url(&"::1".parse().unwrap(), 8765, "abc123"),
            "http://[::1]:8765/?token=abc123"
        );
    }

    #[test]
    fn mode_from_settings_parses_legacy_bool() {
        assert_eq!(
            mode_from_settings(&serde_json::json!({ "low_latency": true })),
            Some(Mode::LowLatency)
        );
        assert_eq!(
            mode_from_settings(&serde_json::json!({ "low_latency": false })),
            Some(Mode::Stable)
        );
    }

    #[test]
    fn mode_from_settings_parses_mode_string() {
        assert_eq!(
            mode_from_settings(&serde_json::json!({ "mode": "stable" })),
            Some(Mode::Stable)
        );
        assert_eq!(
            mode_from_settings(&serde_json::json!({ "mode": "low_latency" })),
            Some(Mode::LowLatency)
        );
        assert_eq!(
            mode_from_settings(&serde_json::json!({ "mode": "ultra" })),
            Some(Mode::Ultra)
        );
    }

    #[test]
    fn mode_from_settings_mode_wins_over_legacy_bool() {
        assert_eq!(
            mode_from_settings(&serde_json::json!({ "mode": "stable", "low_latency": true })),
            Some(Mode::Stable)
        );
        assert_eq!(
            mode_from_settings(&serde_json::json!({ "mode": "ultra", "low_latency": false })),
            Some(Mode::Ultra)
        );
    }

    #[test]
    fn mode_from_settings_invalid_returns_none() {
        assert_eq!(mode_from_settings(&serde_json::json!({})), None);
        assert_eq!(
            mode_from_settings(&serde_json::json!({ "mode": "bogus" })),
            None
        );
        assert_eq!(
            mode_from_settings(&serde_json::json!({ "low_latency": "yes" })),
            None
        );
    }

    #[test]
    fn drain_frames_splits_5ms_frames_per_chunk() {
        // One 10 ms chunk at 48 kHz stereo = 960 interleaved samples.
        let mut pending: Vec<f32> = (0..960).map(|i| i as f32).collect();

        // Ultra mode: 240 samples per channel = 480 interleaved per frame, so
        // one chunk splits into two 5 ms frames.
        let frames = drain_frames(&mut pending, Mode::Ultra.frame_samples());
        assert_eq!(frames.len(), 2, "a 10 ms chunk must yield two 5 ms frames");
        assert_eq!(frames[0].len(), 480);
        assert_eq!(frames[1].len(), 480);
        assert!(pending.is_empty(), "no samples may be left over");

        // Low-latency mode: one 10 ms frame per chunk.
        let mut pending: Vec<f32> = (0..960).map(|i| i as f32).collect();
        let frames = drain_frames(&mut pending, Mode::LowLatency.frame_samples());
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].len(), 960);
        assert!(pending.is_empty());

        // Stable mode: a single chunk is only half a 20 ms frame.
        let mut pending: Vec<f32> = (0..960).map(|i| i as f32).collect();
        let frames = drain_frames(&mut pending, Mode::Stable.frame_samples());
        assert!(frames.is_empty(), "one chunk must not fill a 20 ms frame");
        assert_eq!(pending.len(), 960, "the chunk must stay buffered");

        // Two chunks fill a stable frame.
        pending.extend((0..960).map(|i| i as f32));
        let frames = drain_frames(&mut pending, Mode::Stable.frame_samples());
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].len(), 1920);
        assert!(pending.is_empty());
    }

    #[test]
    fn latency_breakdown_all_null_without_receiver() {
        let state = AppState::with_token("testtoken01".to_string());
        let breakdown = latency_breakdown_json(&state);
        assert!(breakdown["capture_ms"].is_null());
        assert!(breakdown["processing_ms"].is_null());
        assert!(breakdown["encoding_ms"].is_null());
        assert!(breakdown["network_ms"].is_null());
        assert!(breakdown["jitter_buffer_ms"].is_null());
        assert!(breakdown["webrtc_receive_ms"].is_null());
        assert!(breakdown["audio_output_ms"].is_null());
        assert!(breakdown["receiver_ms"].is_null());
        assert!(breakdown["total_ms"].is_null());
    }

    #[test]
    fn latency_breakdown_reports_only_measured_stages() {
        let state = AppState::with_token("testtoken01".to_string());
        *state.capture_ms.lock().unwrap() = Some(5.0);
        *state.processing_ms.lock().unwrap() = Some(2.0);
        *state.encoding_ms.lock().unwrap() = Some(3.0);
        *state.network_ms.lock().unwrap() = Some(8.0);
        *state.jitter_buffer_ms.lock().unwrap() = Some(6.0);

        let breakdown = latency_breakdown_json(&state);
        assert_eq!(breakdown["capture_ms"], 5.0);
        assert_eq!(breakdown["processing_ms"], 2.0);
        assert_eq!(breakdown["encoding_ms"], 3.0);
        assert_eq!(breakdown["network_ms"], 8.0);
        assert_eq!(breakdown["jitter_buffer_ms"], 6.0);
        // Stages AudioBridge cannot measure yet stay null rather than
        // inventing a number.
        assert!(breakdown["webrtc_receive_ms"].is_null());
        assert!(breakdown["audio_output_ms"].is_null());
        assert!(breakdown["receiver_ms"].is_null());
        assert!(breakdown["total_ms"].is_null());
    }

    #[test]
    fn capture_delta_ms_takes_absolute_difference() {
        // Normal capture: callback after capture.
        let normal = cpal::InputStreamTimestamp {
            capture: cpal::StreamInstant::new(100, 0),
            callback: cpal::StreamInstant::new(100, 10_000_000),
        };
        assert!((capture_delta_ms(normal).unwrap() - 10.0).abs() < 1e-6);

        // WASAPI loopback inverts the timestamps (captured buffer's render
        // position is ahead of the callback instant); the absolute difference
        // must still be reported.
        let inverted = cpal::InputStreamTimestamp {
            capture: cpal::StreamInstant::new(100, 20_000_000),
            callback: cpal::StreamInstant::new(100, 10_000_000),
        };
        assert!((capture_delta_ms(inverted).unwrap() - 10.0).abs() < 1e-6);
    }

    #[test]
    fn capture_delta_ms_rejects_garbage_timestamps() {
        // The first callback can report a zero clock position; the ~9125 s
        // delta must be discarded rather than poisoning the rolling average.
        let zero_clock = cpal::InputStreamTimestamp {
            capture: cpal::StreamInstant::new(9125, 0),
            callback: cpal::StreamInstant::ZERO,
        };
        assert!(capture_delta_ms(zero_clock).is_none());

        // A real (albeit pathological) > 1 s capture gap is out of range too.
        let huge = cpal::InputStreamTimestamp {
            capture: cpal::StreamInstant::new(100, 0),
            callback: cpal::StreamInstant::new(103, 0),
        };
        assert!(capture_delta_ms(huge).is_none());
    }
}
