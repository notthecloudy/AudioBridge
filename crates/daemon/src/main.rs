mod capture;
mod config;
mod diagnostics;
mod mdns;
mod metrics;
mod pairing;
mod pump;
mod sources;
mod token;
mod transport;

use anyhow::Result;
use audiobridge_core::{AudioFormat, LatencyMode};
use axum::{
    Json, Router,
    extract::{
        Query, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::StatusCode,
    response::{Html, IntoResponse},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    net::{SocketAddr, UdpSocket},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::{RwLock, broadcast};
use tracing::info;
use transport::AudioTrack;

#[derive(Clone)]
struct AppState {
    token: Arc<String>,
    mode: Arc<RwLock<LatencyMode>>,
    clients: Arc<AtomicU64>,
    next_client_id: Arc<AtomicU64>,
    client_names: Arc<RwLock<HashMap<u64, String>>>,
    events: broadcast::Sender<String>,
    tracks: Arc<RwLock<HashMap<u64, AudioTrack>>>,
    capture: Arc<Option<Arc<capture::CaptureEngine>>>,
    volume: Arc<RwLock<f32>>,
    metrics: Arc<metrics::PipelineMetrics>,
    _mdns: Option<Arc<mdns_sd::ServiceDaemon>>,
    secure: bool,
}
#[derive(Serialize)]
struct Status {
    running: bool,
    paired: bool,
    clients: u64,
    capture: bool,
    capture_stats: Option<capture::CaptureStats>,
    pipeline: metrics::MetricsSnapshot,
    volume: f32,
    format: AudioFormat,
    mode: LatencyMode,
    pairing_url: String,
    devices: Vec<DeviceStatus>,
}
#[derive(Serialize)]
struct DeviceStatus {
    id: u64,
    name: String,
}
#[derive(Deserialize)]
struct Settings {
    mode: Option<LatencyMode>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    tracing_subscriber::fmt().with_env_filter("info").init();
    let config = config::Config::from_args()?;
    let pair_command = std::env::args().nth(1).as_deref() == Some("pair");
    let token = token::from_args()?;
    if pair_command {
        let host = lan_host().unwrap_or_else(|| config.bind.to_string());
        let scheme = if config.tls_cert.is_some() {
            "https"
        } else {
            "http"
        };
        println!("{scheme}://{}:{}/?token={token}", host, config.port);
        println!("Pairing page: {scheme}://{}:{}/pair", host, config.port);
        return Ok(());
    }
    let (events, _) = broadcast::channel(32);
    let capture = capture::CaptureEngine::start(config.source_node)
        .ok()
        .map(Arc::new);
    let mdns = if config.mdns {
        match mdns::advertise(config.bind, config.port) {
            Ok(daemon) => {
                info!("mDNS discovery enabled at audiobridge.local");
                Some(Arc::new(daemon))
            }
            Err(error) => {
                tracing::warn!(%error, "mDNS discovery is unavailable");
                None
            }
        }
    } else {
        None
    };
    if capture.is_none() {
        tracing::warn!("system audio capture is unavailable; signaling remains available");
    }
    let state = AppState {
        token: Arc::new(token),
        mode: Arc::new(RwLock::new(config.mode)),
        clients: Arc::new(AtomicU64::new(0)),
        next_client_id: Arc::new(AtomicU64::new(0)),
        client_names: Arc::new(RwLock::new(HashMap::new())),
        events,
        tracks: Arc::new(RwLock::new(HashMap::new())),
        capture: Arc::new(capture),
        volume: Arc::new(RwLock::new(1.0)),
        metrics: Arc::new(metrics::PipelineMetrics::new()),
        _mdns: mdns,
        secure: config.tls_cert.is_some(),
    };
    if let Some(capture) = state.capture.as_ref().as_ref().cloned() {
        pump::spawn(
            capture,
            Arc::clone(&state.mode),
            Arc::clone(&state.tracks),
            Arc::clone(&state.metrics),
        );
    }
    let app = Router::new()
        .route("/", get(index))
        .route("/pair", get(pair))
        .route("/pair.svg", get(pair_qr))
        .route("/styles.css", get(styles))
        .route("/app.js", get(app_script))
        .route("/manifest.webmanifest", get(manifest))
        .route("/icon.svg", get(icon))
        .route("/sw.js", get(service_worker))
        .route("/api/status", get(status))
        .route("/api/metrics", get(metrics))
        .route("/api/diagnostics/tone.wav", get(tone))
        .route("/api/sources", get(source_list))
        .route("/api/settings", post(settings))
        .route("/api/volume", post(volume))
        .route("/ws", get(ws))
        .with_state(state.clone());
    let addr = SocketAddr::from((config.bind, config.port));
    let access_host = lan_host().unwrap_or_else(|| config.bind.to_string());
    let secure = config.tls_cert.is_some();
    info!(
        "AudioBridge listening on {}://{}:{}/?token={}",
        if secure { "https" } else { "http" },
        access_host,
        config.port,
        state.token
    );
    if let (Some(cert), Some(key)) = (config.tls_cert, config.tls_key) {
        let tls = axum_server::tls_rustls::RustlsConfig::from_pem_file(cert, key).await?;
        axum_server::bind_rustls(addr, tls)
            .serve(app.into_make_service())
            .await?;
    } else {
        let listener = tokio::net::TcpListener::bind(addr).await?;
        axum::serve(listener, app).await?;
    }
    Ok(())
}

fn lan_host() -> Option<String> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("1.1.1.1:80").ok()?;
    Some(socket.local_addr().ok()?.ip().to_string())
}

async fn index() -> Html<&'static str> {
    Html(include_str!("../../../web/index.html"))
}
async fn pair(State(s): State<AppState>, headers: axum::http::HeaderMap) -> impl IntoResponse {
    let host = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("localhost:8765");
    match pairing::page(&format!(
        "{}://{host}/?token={}",
        if s.secure { "https" } else { "http" },
        s.token
    )) {
        Ok(page) => Html(page).into_response(),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    }
}

async fn pair_qr(State(s): State<AppState>, headers: axum::http::HeaderMap) -> impl IntoResponse {
    let host = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("localhost:8765");
    match pairing::qr_svg(&format!(
        "{}://{host}/?token={}",
        if s.secure { "https" } else { "http" },
        s.token
    )) {
        Ok(svg) => ([("content-type", "image/svg+xml; charset=utf-8")], svg).into_response(),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    }
}

async fn styles() -> impl IntoResponse {
    (
        [("content-type", "text/css; charset=utf-8")],
        include_str!("../../../web/styles.css"),
    )
        .into_response()
}
async fn app_script() -> impl IntoResponse {
    (
        [("content-type", "text/javascript; charset=utf-8")],
        include_str!("../../../web/app.js"),
    )
        .into_response()
}
async fn manifest() -> impl IntoResponse {
    (
        [("content-type", "application/manifest+json")],
        include_str!("../../../web/manifest.webmanifest"),
    )
        .into_response()
}
async fn icon() -> impl IntoResponse {
    (
        [("content-type", "image/svg+xml")],
        include_str!("../../../web/icon.svg"),
    )
        .into_response()
}
async fn service_worker() -> impl IntoResponse {
    (
        [("content-type", "text/javascript; charset=utf-8")],
        include_str!("../../../web/sw.js"),
    )
        .into_response()
}
async fn status(State(s): State<AppState>, headers: axum::http::HeaderMap) -> impl IntoResponse {
    let host = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("localhost:8765");
    let format = s
        .capture
        .as_ref()
        .as_ref()
        .map(|capture| AudioFormat {
            sample_rate: capture.sample_rate(),
            channels: capture.channels(),
            frame_ms: 10,
        })
        .unwrap_or_default();
    Json(Status {
        running: true,
        paired: s.clients.load(Ordering::Relaxed) > 0,
        clients: s.clients.load(Ordering::Relaxed),
        capture: s.capture.is_some(),
        capture_stats: s.capture.as_ref().as_ref().map(|capture| capture.stats()),
        pipeline: s.metrics.snapshot(),
        volume: *s.volume.read().await,
        format,
        mode: *s.mode.read().await,
        pairing_url: format!(
            "{}://{host}/?token={}",
            if s.secure { "https" } else { "http" },
            s.token
        ),
        devices: s
            .client_names
            .read()
            .await
            .iter()
            .map(|(id, name)| DeviceStatus {
                id: *id,
                name: name.clone(),
            })
            .collect(),
    })
}

async fn metrics(State(s): State<AppState>) -> Json<metrics::MetricsSnapshot> {
    Json(s.metrics.snapshot())
}

async fn source_list(
    State(s): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    if query.get("token").map(String::as_str) != Some(s.token.as_str()) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match sources::list() {
        Ok(sources) => Json(sources).into_response(),
        Err(error) => (StatusCode::SERVICE_UNAVAILABLE, error.to_string()).into_response(),
    }
}

async fn tone(
    State(s): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    if query.get("token").map(String::as_str) != Some(s.token.as_str()) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let frequency = query
        .get("frequency")
        .and_then(|value| value.parse().ok())
        .unwrap_or(440.0);
    let duration = query
        .get("duration_ms")
        .and_then(|value| value.parse().ok())
        .unwrap_or(1000);
    match diagnostics::tone_wav(frequency, duration) {
        Ok(wav) => (
            [("content-type", "audio/wav"), ("cache-control", "no-store")],
            wav,
        )
            .into_response(),
        Err(error) => (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
    }
}
#[derive(Deserialize)]
struct Volume {
    volume: f32,
}
async fn volume(State(s): State<AppState>, Json(body): Json<Volume>) -> impl IntoResponse {
    if !body.volume.is_finite() || !(0.0..=1.0).contains(&body.volume) {
        return StatusCode::BAD_REQUEST;
    }
    *s.volume.write().await = body.volume;
    let _ = s
        .events
        .send(serde_json::json!({"type":"volume","value":body.volume}).to_string());
    StatusCode::NO_CONTENT
}
async fn settings(State(s): State<AppState>, Json(body): Json<Settings>) -> impl IntoResponse {
    if let Some(mode) = body.mode {
        *s.mode.write().await = mode;
        let _ = s
            .events
            .send(serde_json::json!({"type":"settings","mode":mode}).to_string());
    }
    StatusCode::NO_CONTENT
}
async fn ws(
    upgrade: WebSocketUpgrade,
    State(s): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    if q.get("token").map(String::as_str) != Some(s.token.as_str()) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    upgrade
        .on_upgrade(move |socket| socket_task(socket, s))
        .into_response()
}
async fn socket_task(mut socket: WebSocket, s: AppState) {
    let client_id = s.next_client_id.fetch_add(1, Ordering::Relaxed);
    s.clients.fetch_add(1, Ordering::Relaxed);
    s.client_names
        .write()
        .await
        .insert(client_id, format!("Device {client_id}"));
    let mut events = s.events.subscribe();
    let (client_events, _) = broadcast::channel(16);
    let mut client_events_rx = client_events.subscribe();
    let hello_mode = *s.mode.read().await;
    let _ = socket.send(Message::Text(serde_json::json!({"type":"hello","protocol":1,"format":AudioFormat::default(),"ptime":hello_mode.frame_ms(),"mode":hello_mode}).to_string().into())).await;
    let mut peer = None;
    loop {
        tokio::select! {
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Text(text))) => {
                    if let Ok(message) = serde_json::from_str::<serde_json::Value>(&text) {
                        match message.get("type").and_then(|v| v.as_str()) {
                            Some("offer") => {
                                match negotiate(&s, &client_events, message.get("sdp").and_then(|v| v.as_str()).unwrap_or_default()).await {
                                    Ok((new_peer, answer, track)) => {
                                        s.tracks.write().await.insert(client_id, track);
                                        peer = Some(new_peer);
                                        let _ = socket.send(Message::Text(serde_json::json!({"type":"answer","sdp":answer}).to_string().into())).await;
                                    },
                                    Err(error) => { let _ = socket.send(Message::Text(serde_json::json!({"type":"error","message":error.to_string()}).to_string().into())).await; }
                                }
                            }
                            Some("ice") => {
                                if let Some(peer) = &peer
                                    && let Some(candidate) = message.get("candidate")
                                    && let Ok(candidate) = serde_json::from_value::<webrtc::ice_transport::ice_candidate::RTCIceCandidateInit>(candidate.clone())
                                {
                                    let _ = peer.add_ice_candidate(candidate).await;
                                }
                            }
                            Some("device") => {
                                if let Some(name) = message.get("name").and_then(|value| value.as_str()) {
                                    let name = name.trim();
                                    if !name.is_empty() && name.len() <= 48 {
                                        s.client_names.write().await.insert(client_id, name.to_owned());
                                    }
                                }
                            }
                            Some("volume") => {
                                if let Some(value) = message.get("value").and_then(|value| value.as_f64())
                                    && (0.0..=1.0).contains(&value)
                                {
                                    *s.volume.write().await = value as f32;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Some(Ok(Message::Ping(p))) => { let _ = socket.send(Message::Pong(p)).await; }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                _ => {}
            },
            event = events.recv() =>
                if let Ok(event) = event
                    && socket.send(Message::Text(event.into())).await.is_err()
                {
                    break;
                },
            client_event = client_events_rx.recv() =>
                if let Ok(event) = client_event
                    && socket.send(Message::Text(event.into())).await.is_err()
                {
                    break;
                }
        }
    }
    if let Some(peer) = peer {
        let _ = peer.close().await;
    }
    s.tracks.write().await.remove(&client_id);
    s.client_names.write().await.remove(&client_id);
    s.clients.fetch_sub(1, Ordering::Relaxed);
}

async fn negotiate(
    s: &AppState,
    client_events: &broadcast::Sender<String>,
    offer: &str,
) -> Result<(
    Arc<webrtc::peer_connection::RTCPeerConnection>,
    String,
    AudioTrack,
)> {
    let peer = transport::create_peer().await?;
    let client_events = client_events.clone();
    peer.on_ice_candidate(Box::new(move |candidate| {
        let client_events = client_events.clone();
        Box::pin(async move {
            if let Some(candidate) = candidate
                && let Ok(candidate) = candidate.to_json()
            {
                let _ = client_events
                    .send(serde_json::json!({"type":"ice","candidate":candidate}).to_string());
            }
        })
    }));
    let track = transport::audio_track();
    peer.add_track(
        Arc::clone(&track) as Arc<dyn webrtc::track::track_local::TrackLocal + Send + Sync>
    )
    .await?;
    let answer = transport::accept_offer(&peer, offer.to_owned()).await?;
    let _ = s
        .events
        .send(serde_json::json!({"type":"state","state":"connected"}).to_string());
    Ok((peer, answer, track))
}
