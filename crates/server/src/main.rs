//! AudioBridge WebSocket streaming server binary.
//!
//! Usage: `audiobridge-server [--port N] [--ui]` (default port 8765).
//!
//! Firewall flags:
//!   `--install-firewall`  add the inbound allow rule (UAC prompt), then exit
//!   `--remove-firewall`   remove the rule (UAC prompt), then exit
//!
//! UI flag:
//!   `--ui`  open the desktop UI in a native WebView2 window (wry) instead of
//!           a browser tab; the window closes the app
//!
//! Test mode:
//!   `--capture-wav <path>`  capture the raw WASAPI loopback stream to a WAV
//!                           file (32-bit IEEE float), then exit
//!   `--capture-seconds <n>` with `--capture-wav`: capture for n seconds
//!                           (default: until the stream errors)
//!   `--analyze-wav <path>`  print audio metrics (RMS/peak dBFS, DC offset,
//!                           clipping, per-channel levels, stereo correlation)
//!                           for a captured WAV file, then exit
//!
//! On normal startup the server checks for the rule and adds it if missing
//! (best-effort; one UAC prompt on first run).

use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;

use audiobridge_server::{AppState, pairing_url, run};

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--install-firewall") {
        let ok = audiobridge_server::firewall::install_rule();
        println!(
            "firewall rule install: {}",
            if ok { "ok" } else { "failed" }
        );
        return if ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    if args.iter().any(|a| a == "--remove-firewall") {
        let ok = audiobridge_server::firewall::remove_rule();
        println!(
            "firewall rule removal: {}",
            if ok { "ok" } else { "failed" }
        );
        return if ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }

    // Test mode: capture the raw loopback stream to a WAV file, then exit.
    if let Some(path) = capture_wav_path(&args) {
        return run_capture_wav(&args, path);
    }

    // Test mode: analyze a captured WAV file, then exit.
    if let Some(path) = analyze_wav_path(&args) {
        return run_analyze_wav(&path);
    }

    let port = parse_port();
    let addr = SocketAddr::from(([0, 0, 0, 0], port));

    let mut state = AppState::new();
    state.port = port;
    let state = Arc::new(state);
    print_urls(&state);

    ensure_firewall_rule();

    let ui = args.iter().any(|a| a == "--ui");

    match tokio::runtime::Runtime::new() {
        Ok(rt) => {
            if ui {
                run_ui(rt, state, addr)
            } else {
                match rt.block_on(run(state, addr)) {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(e) => {
                        eprintln!("error: {e:#}");
                        ExitCode::FAILURE
                    }
                }
            }
        }
        Err(e) => {
            eprintln!("error: failed to start tokio runtime: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Run the server on a background thread and open the desktop UI in a native
/// WebView2 window on the main thread (wry). The tao/wry event loop must run
/// on the main thread, so the tokio runtime is driven on a background thread.
/// Closing the window exits the event loop, main returns, and the process
/// ends (which stops the server).
#[cfg(windows)]
fn run_ui(rt: tokio::runtime::Runtime, state: Arc<AppState>, addr: SocketAddr) -> ExitCode {
    std::thread::spawn(move || {
        if let Err(e) = rt.block_on(run(state, addr)) {
            eprintln!("error: {e:#}");
            std::process::exit(1);
        }
    });

    use tao::{
        dpi::LogicalSize,
        event::{Event, WindowEvent},
        event_loop::{ControlFlow, EventLoop},
        window::WindowBuilder,
    };
    use wry::WebViewBuilder;

    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title("AudioBridge")
        .with_inner_size(LogicalSize::new(1100.0, 720.0))
        .with_resizable(true)
        .build(&event_loop)
        .expect("failed to create window");

    // Loopback so the UI renders the desktop dashboard view.
    let url = format!("http://127.0.0.1:{}/", addr.port());
    // Keep the webview alive for the lifetime of the window (avoids a
    // Windows double-free when the host window is destroyed first).
    let _webview = WebViewBuilder::new()
        .with_url(url)
        .with_background_color((9, 9, 9, 255))
        .with_new_window_req_handler(|_url, _features| wry::NewWindowResponse::Allow)
        .build(&window)
        .expect("failed to create webview (WebView2 runtime required)");

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        if let Event::WindowEvent {
            event: WindowEvent::CloseRequested,
            ..
        } = event
        {
            *control_flow = ControlFlow::Exit;
        }
    })
}

#[cfg(not(windows))]
fn run_ui(_rt: tokio::runtime::Runtime, _state: Arc<AppState>, _addr: SocketAddr) -> ExitCode {
    eprintln!("error: --ui is only supported on Windows");
    ExitCode::FAILURE
}

/// Best-effort first-run firewall setup: if the inbound allow rule is missing,
/// add it (this triggers one UAC prompt). Never blocks startup; failures are
/// logged with a hint to run `--install-firewall` manually. Only runs from
/// `main()` — never from library code or tests.
///
/// Setting `AUDIOBRIDGE_SKIP_FIREWALL` (any value) skips the check and install
/// entirely — a test/dev escape hatch so automated runs never trigger a UAC
/// prompt. Normal startup behavior is unchanged.
fn ensure_firewall_rule() {
    if std::env::var_os("AUDIOBRIDGE_SKIP_FIREWALL").is_some() {
        tracing::debug!("AUDIOBRIDGE_SKIP_FIREWALL set; skipping firewall rule check");
        return;
    }
    #[cfg(windows)]
    {
        if audiobridge_server::firewall::rule_exists() {
            return;
        }
        tracing::warn!("Firewall rule missing — adding (UAC prompt may appear)");
        if audiobridge_server::firewall::install_rule() {
            tracing::info!("firewall rule installed");
        } else {
            tracing::warn!(
                "failed to install firewall rule; run `audiobridge-server --install-firewall` manually"
            );
        }
    }
    #[cfg(not(windows))]
    {
        // No firewall rule management outside Windows.
    }
}

fn print_usage() {
    eprintln!(
        "usage: audiobridge-server [--port N]

options:
  --port N             listen port (default 8765)
  --ui                 open the desktop UI in a native window (WebView2), then exit when it closes
  --install-firewall   add the inbound allow firewall rule (UAC prompt), then exit
  --remove-firewall    remove the firewall rule (UAC prompt), then exit
  --capture-wav PATH   capture the raw loopback stream to a WAV file, then exit
  --capture-seconds N  with --capture-wav: capture for N seconds (default: until the stream errors)
  --analyze-wav PATH   print audio metrics for a captured WAV file, then exit"
    );
}

/// Parse `--analyze-wav <path>`; returns the path when present.
fn analyze_wav_path(args: &[String]) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--analyze-wav" {
            i += 1;
            return match args.get(i) {
                Some(p) => Some(p.clone()),
                None => {
                    eprintln!("error: missing value for --analyze-wav");
                    print_usage();
                    std::process::exit(2);
                }
            };
        }
        i += 1;
    }
    None
}

/// Analyze a captured WAV file and print its audio metrics, then exit.
fn run_analyze_wav(path: &str) -> ExitCode {
    match audiobridge_audio::wav::read_wav_f32(std::path::Path::new(path)) {
        Ok((sample_rate, channels, samples)) => {
            let m = audiobridge_audio::analysis::measure_audio(&samples, sample_rate, channels);
            println!("WAV analysis: {path}");
            println!("  sample rate: {} Hz", m.sample_rate);
            println!("  channels: {}", m.channels);
            println!("  frames: {}", m.frames);
            println!(
                "  duration: {:.3} s",
                m.frames as f64 / f64::from(m.sample_rate)
            );
            println!(
                "  RMS: {:.2} dBFS",
                audiobridge_audio::capture::linear_to_dbfs(m.rms)
            );
            println!(
                "  peak: {:.2} dBFS",
                audiobridge_audio::capture::linear_to_dbfs(m.peak)
            );
            println!("  DC offset: {:.6}", m.dc_offset);
            println!("  clipped samples: {}", m.clipped_samples);
            for (ch, (rms, peak)) in m.channel_rms.iter().zip(&m.channel_peak).enumerate() {
                println!(
                    "  channel {ch}: RMS {:.2} dBFS, peak {:.2} dBFS",
                    audiobridge_audio::capture::linear_to_dbfs(*rms),
                    audiobridge_audio::capture::linear_to_dbfs(*peak)
                );
            }
            match m.stereo_correlation {
                Some(c) => println!("  stereo correlation: {c:.4}"),
                None => println!("  stereo correlation: n/a (mono)"),
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: failed to read {path}: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Parse `--capture-wav <path>`; returns the path when present.
fn capture_wav_path(args: &[String]) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--capture-wav" {
            i += 1;
            return match args.get(i) {
                Some(p) => Some(p.clone()),
                None => {
                    eprintln!("error: missing value for --capture-wav");
                    print_usage();
                    std::process::exit(2);
                }
            };
        }
        i += 1;
    }
    None
}

/// Parse `--capture-seconds <n>`; returns the duration in seconds when present.
fn parse_capture_seconds(args: &[String]) -> Option<u64> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--capture-seconds" {
            i += 1;
            return match args.get(i).and_then(|v| v.parse().ok()) {
                Some(s) => Some(s),
                None => {
                    eprintln!("error: invalid or missing value for --capture-seconds");
                    print_usage();
                    std::process::exit(2);
                }
            };
        }
        i += 1;
    }
    None
}

/// Run the WAV capture test mode (blocking) and exit.
fn run_capture_wav(args: &[String], path: String) -> ExitCode {
    let duration = parse_capture_seconds(args).map(std::time::Duration::from_secs);
    println!("capturing loopback audio to {path}");
    match duration {
        Some(d) => println!("  duration: {}s", d.as_secs()),
        None => println!("  duration: until the stream errors or the process is stopped"),
    }
    match audiobridge_audio::wav::capture_to_wav(std::path::Path::new(&path), duration) {
        Ok(frames) => {
            println!("capture complete: {frames} frames written to {path}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn parse_port() -> u16 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut port = 8765u16;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--port" => {
                i += 1;
                match args.get(i).and_then(|v| v.parse().ok()) {
                    Some(p) => port = p,
                    None => {
                        eprintln!("error: invalid or missing value for --port");
                        print_usage();
                        std::process::exit(2);
                    }
                }
            }
            "--ui" => {
                // Handled in main(); nothing to do here.
            }
            other => {
                eprintln!("error: unexpected argument `{other}`");
                print_usage();
                std::process::exit(2);
            }
        }
        i += 1;
    }
    port
}

fn print_urls(state: &AppState) {
    let ip = state.lan_ip;
    println!(
        "AudioBridge listening: http://{ip}:{}  (http://127.0.0.1:{} local)",
        state.port, state.port
    );
    println!(
        "[INFO] Pairing URL: {}",
        pairing_url(&ip, state.port, &state.pairing_token)
    );
    println!("Desktop UI: http://127.0.0.1:{}/", state.port);
    println!(
        "If the phone cannot connect, allow audiobridge-server through Windows Firewall (private networks)."
    );
}
