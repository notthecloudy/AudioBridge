mod auth;
mod capture;
mod config;
mod diagnostics;
mod mdns;
mod metrics;
mod pairing;
mod pump;
mod rate_limit;
mod sources;
mod token;
mod transport;

use anyhow::Result;
use audiobridge_core::{AudioFormat, LatencyMode};
use axum::{
    Json, Router,
    extract::{
        ConnectInfo, Query, Request, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr, UdpSocket},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::{RwLock, broadcast};
use tracing::info;
use transport::AudioTrack;

#[derive(Clone)]
struct AppState {
    token: String,
    bind: IpAddr,
    port: u16,
    mode: Arc<std::sync::RwLock<LatencyMode>>,
    clients: Arc<AtomicU64>,
    next_client_id: Arc<AtomicU64>,
    client_names: Arc<RwLock<HashMap<u64, String>>>,
    events: broadcast::Sender<String>,
    tracks: Arc<RwLock<HashMap<u64, AudioTrack>>>,
    capture: Arc<Option<Arc<capture::CaptureEngine>>>,
    volume: Arc<RwLock<f32>>,
    metrics: Arc<metrics::PipelineMetrics>,
    rate_limiter: Arc<rate_limit::RateLimiter>,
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
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let config = config::Config::from_args()?;
    let pair_command = std::env::args().nth(1).as_deref() == Some("pair");
    let token::TokenSource { token, persistent } = token::from_args()?;
    if pair_command {
        let host = display_host(config.bind);
        let scheme = if config.tls_cert.is_some() {
            "https"
        } else {
            "http"
        };
        println!("{scheme}://{}:{}/?token={token}", host, config.port);
        println!(
            "Pairing page: {scheme}://{}:{}/pair?token={token}",
            host, config.port
        );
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
        token,
        bind: config.bind,
        port: config.port,
        mode: Arc::new(std::sync::RwLock::new(config.mode)),
        clients: Arc::new(AtomicU64::new(0)),
        next_client_id: Arc::new(AtomicU64::new(0)),
        client_names: Arc::new(RwLock::new(HashMap::new())),
        events,
        tracks: Arc::new(RwLock::new(HashMap::new())),
        capture: Arc::new(capture),
        volume: Arc::new(RwLock::new(1.0)),
        metrics: Arc::new(metrics::PipelineMetrics::new()),
        rate_limiter: Arc::new(rate_limit::RateLimiter::new()),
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
    let public = Router::new()
        .route("/", get(index))
        .route("/styles.css", get(styles))
        .route("/app.js", get(app_script))
        .route("/manifest.webmanifest", get(manifest))
        .route("/icon.svg", get(icon))
        .route("/sw.js", get(service_worker));
    let protected = Router::new()
        .route("/pair", get(pair))
        .route("/pair.svg", get(pair_qr))
        .route("/api/status", get(status))
        .route("/api/metrics", get(metrics))
        .route("/api/diagnostics/tone.wav", get(tone))
        .route("/api/sources", get(source_list))
        .route("/api/settings", post(settings))
        .route("/api/volume", post(volume))
        .route("/ws", get(ws))
        .layer(middleware::from_fn_with_state(state.clone(), require_auth));
    let app = public.merge(protected).with_state(state.clone());
    let addr = SocketAddr::from((config.bind, config.port));
    let access_host = display_host(config.bind);
    let secure = config.tls_cert.is_some();
    info!(
        "AudioBridge listening on {}://{}:{}/",
        if secure { "https" } else { "http" },
        access_host,
        config.port
    );
    if persistent {
        info!(
            "Run `audiobridge pair` or read the token file to open the authenticated pairing page"
        );
    } else {
        info!("Ephemeral token in use; restart with --static-token to pair.");
    }
    if let (Some(cert), Some(key)) = (config.tls_cert, config.tls_key) {
        let tls = axum_server::tls_rustls::RustlsConfig::from_pem_file(cert, key).await?;
        axum_server::bind_rustls(addr, tls)
            .serve(app.into_make_service_with_connect_info::<SocketAddr>())
            .await?;
    } else {
        let listener = tokio::net::TcpListener::bind(addr).await?;
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await?;
    }
    Ok(())
}

/// Rejects unauthenticated requests before they reach a handler and throttles
/// repeated failures per peer address.
async fn require_auth(State(state): State<AppState>, request: Request, next: Next) -> Response {
    // `Option<ConnectInfo<_>>` is not a valid axum extractor (ConnectInfo does
    // not implement `OptionalFromRequestParts`), so read the extension that
    // `into_make_service_with_connect_info` installs directly.
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| addr.ip());
    if let Some(peer) = peer
        && let Some(remaining) = state.rate_limiter.blocked(peer)
    {
        return too_many_requests(remaining);
    }
    let query = Query::<HashMap<String, String>>::try_from_uri(request.uri())
        .map(|query| query.0)
        .unwrap_or_default();
    if !auth::authorized(&state.token, &query, request.headers()) {
        if let Some(peer) = peer
            && let Some(remaining) = state.rate_limiter.record_failure(peer)
        {
            return too_many_requests(remaining);
        }
        return unauthorized();
    }
    if let Some(peer) = peer {
        state.rate_limiter.clear(peer);
    }
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn unauthorized() -> Response {
    let mut response = StatusCode::UNAUTHORIZED.into_response();
    add_auth_headers(&mut response);
    response
}

fn too_many_requests(remaining: Duration) -> Response {
    let seconds = remaining.as_secs().max(1);
    let mut response = StatusCode::TOO_MANY_REQUESTS.into_response();
    response.headers_mut().insert(
        header::RETRY_AFTER,
        HeaderValue::from_str(&seconds.to_string())
            .unwrap_or_else(|_| HeaderValue::from_static("60")),
    );
    add_auth_headers(&mut response);
    response
}

fn add_auth_headers(response: &mut Response) {
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
}

fn display_host(bind: IpAddr) -> String {
    if bind.is_loopback() {
        bind.to_string()
    } else {
        lan_host().unwrap_or_else(|| bind.to_string())
    }
}

fn lan_host() -> Option<String> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("1.1.1.1:80").ok()?;
    Some(socket.local_addr().ok()?.ip().to_string())
}

fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 255
        && host.bytes().any(|byte| byte.is_ascii_alphanumeric())
        && host.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b':' | b'[' | b']')
        })
}

fn host_name(host: &str) -> &str {
    if let Some(rest) = host.strip_prefix('[')
        && let Some((name, _)) = rest.split_once(']')
    {
        return name;
    }
    match host.rsplit_once(':') {
        Some((name, port))
            if !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            name
        }
        _ => host,
    }
}

/// Host header for pairing links. Untrusted input is rejected, and loopback
/// hosts are replaced with the LAN address when the daemon listens on a
/// non-loopback interface so a phone can reach the link.
fn pairing_host(state: &AppState, headers: &HeaderMap) -> String {
    let fallback = || format!("{}:{}", display_host(state.bind), state.port);
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if !valid_host(host) {
        return fallback();
    }
    if !state.bind.is_loopback() {
        let name = host_name(host);
        if name.eq_ignore_ascii_case("localhost")
            || name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
        {
            return fallback();
        }
    }
    host.to_owned()
}

fn pairing_url(state: &AppState, headers: &HeaderMap) -> String {
    format!(
        "{}://{}/?token={}",
        if state.secure { "https" } else { "http" },
        pairing_host(state, headers),
        state.token
    )
}

fn read_mode(mode: &std::sync::RwLock<LatencyMode>) -> LatencyMode {
    *mode.read().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn write_mode(mode: &std::sync::RwLock<LatencyMode>, selected: LatencyMode) {
    *mode
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = selected;
}

async fn index() -> Html<&'static str> {
    Html(include_str!("../../../web/index.html"))
}
async fn pair(State(s): State<AppState>, headers: HeaderMap) -> impl IntoResponse {
    match pairing::page(&pairing_url(&s, &headers)) {
        Ok(page) => Html(page).into_response(),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    }
}

async fn pair_qr(State(s): State<AppState>, headers: HeaderMap) -> impl IntoResponse {
    match pairing::qr_svg(&pairing_url(&s, &headers)) {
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
async fn status(State(s): State<AppState>) -> impl IntoResponse {
    let mode = read_mode(&s.mode);
    let mut format = s
        .capture
        .as_ref()
        .as_ref()
        .map(|capture| AudioFormat {
            sample_rate: capture.sample_rate(),
            channels: capture.channels(),
            ..Default::default()
        })
        .unwrap_or_default();
    format.frame_ms = mode.frame_ms();
    let capture_stats = s.capture.as_ref().as_ref().map(|capture| capture.stats());
    // A PipeWire graph that negotiated a non-48 kHz/stereo format is not
    // producing usable audio even though the engine exists.
    let capture_ready = capture_stats
        .as_ref()
        .is_some_and(|stats| stats.format_valid);
    Json(Status {
        running: true,
        paired: s.clients.load(Ordering::Relaxed) > 0,
        clients: s.clients.load(Ordering::Relaxed),
        capture: capture_ready,
        capture_stats,
        pipeline: s.metrics.snapshot(),
        volume: *s.volume.read().await,
        format,
        mode,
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
    .into_response()
}

async fn metrics(State(s): State<AppState>) -> impl IntoResponse {
    Json(s.metrics.snapshot()).into_response()
}

async fn source_list() -> impl IntoResponse {
    match sources::list() {
        Ok(sources) => Json(sources).into_response(),
        Err(error) => (StatusCode::SERVICE_UNAVAILABLE, error.to_string()).into_response(),
    }
}

async fn tone(query: Query<HashMap<String, String>>) -> impl IntoResponse {
    let frequency = query
        .0
        .get("frequency")
        .and_then(|value| value.parse().ok())
        .unwrap_or(440.0);
    let duration = query
        .0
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
        write_mode(&s.mode, mode);
        let _ = s
            .events
            .send(serde_json::json!({"type":"settings","mode":mode}).to_string());
    }
    StatusCode::NO_CONTENT
}
async fn ws(upgrade: WebSocketUpgrade, State(s): State<AppState>) -> impl IntoResponse {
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
    let hello_mode = read_mode(&s.mode);
    let _ = socket.send(Message::Text(serde_json::json!({"type":"hello","protocol":1,"format":AudioFormat { frame_ms: hello_mode.frame_ms(), ..Default::default() },"ptime":hello_mode.frame_ms(),"mode":hello_mode}).to_string().into())).await;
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

#[cfg(test)]
mod tests {
    use super::{host_name, valid_host};

    #[test]
    fn host_validation_allows_dns_ipv4_and_ipv6_literals() {
        assert!(valid_host("bridge.local:8765"));
        assert!(valid_host("192.168.1.5:8765"));
        assert!(valid_host("[::1]:8765"));
    }

    #[test]
    fn host_validation_rejects_markup_paths_and_long_values() {
        assert!(!valid_host(""));
        assert!(!valid_host(":"));
        assert!(!valid_host("."));
        assert!(!valid_host("[]"));
        assert!(!valid_host("evil<script>"));
        assert!(!valid_host("bridge.local/path"));
        assert!(!valid_host(&"a".repeat(256)));
    }

    #[test]
    fn host_name_strips_ports() {
        assert_eq!(host_name("bridge.local:8765"), "bridge.local");
        assert_eq!(host_name("127.0.0.1:8765"), "127.0.0.1");
        assert_eq!(host_name("[::1]:8765"), "::1");
        assert_eq!(host_name("localhost"), "localhost");
    }
}
