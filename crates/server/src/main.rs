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
//!   `--sweep-test <path>`   play a 20 Hz-20 kHz sweep through the default
//!                           output device while capturing loopback to <path>,
//!                           then measure per-frequency amplitudes (plays
//!                           audible tones briefly)
//!   `--sweep-seconds <n>`   with `--sweep-test`: total capture duration in
//!                           seconds (default 8)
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

    // Test mode: play a frequency sweep while capturing loopback, then measure
    // the captured per-frequency amplitudes.
    if let Some(path) = sweep_test_path(&args) {
        return run_sweep_test(&args, path);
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
  --analyze-wav PATH   print audio metrics for a captured WAV file, then exit
  --sweep-test PATH    play a 20 Hz-20 kHz sweep while capturing loopback to PATH, then measure it
  --sweep-seconds N    with --sweep-test: capture duration in seconds (default 8)"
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

/// Parse `--sweep-test <path>`; returns the path when present.
fn sweep_test_path(args: &[String]) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--sweep-test" {
            i += 1;
            return match args.get(i) {
                Some(p) => Some(p.clone()),
                None => {
                    eprintln!("error: missing value for --sweep-test");
                    print_usage();
                    std::process::exit(2);
                }
            };
        }
        i += 1;
    }
    None
}

/// Parse `--sweep-seconds <n>`; returns the capture duration in seconds.
fn parse_sweep_seconds(args: &[String]) -> Option<u64> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--sweep-seconds" {
            i += 1;
            return match args.get(i).and_then(|v| v.parse().ok()) {
                Some(s) => Some(s),
                None => {
                    eprintln!("error: invalid or missing value for --sweep-seconds");
                    print_usage();
                    std::process::exit(2);
                }
            };
        }
        i += 1;
    }
    None
}

/// One per-frequency measurement of a captured sweep, with an optional reason
/// when the segment could not be measured cleanly.
struct SweepMeasurement {
    point: audiobridge_audio::analysis::FrequencyResponsePoint,
    reason: Option<&'static str>,
}

/// Run the capture-path sweep verification: generate a frequency sweep, play
/// it through the default output device while capturing loopback, then measure
/// per-frequency amplitudes in the captured WAV.
fn run_sweep_test(args: &[String], path: String) -> ExitCode {
    const SAMPLE_RATE: u32 = 48_000;
    const TONE_SECONDS: f32 = 0.4;
    const SILENCE_SECONDS: f32 = 0.15;
    const AMPLITUDE: f32 = 0.5;
    let seconds = parse_sweep_seconds(args).unwrap_or(8);
    let frequencies = &audiobridge_audio::analysis::AUDIBLE_SWEEP_FREQUENCIES;

    // 1. Generate the sweep WAV (16-bit PCM so any tool can play it).
    let sweep_path =
        std::env::temp_dir().join(format!("audiobridge_sweep_{}.wav", std::process::id()));
    let (segments, sweep_samples) = match audiobridge_audio::wav::generate_sweep_wav(
        &sweep_path,
        SAMPLE_RATE,
        frequencies,
        TONE_SECONDS,
        SILENCE_SECONDS,
        AMPLITUDE,
    ) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error: failed to generate sweep WAV: {e}");
            return ExitCode::FAILURE;
        }
    };
    let sweep_seconds = segments.len() as f32 * (TONE_SECONDS + SILENCE_SECONDS);
    println!(
        "sweep test: {} segments, {sweep_seconds:.2} s sweep, capturing {seconds} s to {path}",
        segments.len()
    );
    println!("generated sweep file: {}", sweep_path.display());

    // 2. Capture loopback in a background thread, then play the sweep.
    let capture_path = std::path::PathBuf::from(&path);
    let capture_duration = std::time::Duration::from_secs(seconds);
    let capture_thread = std::thread::spawn(move || {
        audiobridge_audio::wav::capture_to_wav(&capture_path, Some(capture_duration))
    });

    // Give the capture stream time to start before playback begins.
    std::thread::sleep(std::time::Duration::from_millis(500));

    let playback = match build_sweep_playback(&sweep_samples) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };

    let frames = match capture_thread.join() {
        Ok(Ok(frames)) => frames,
        Ok(Err(e)) => {
            eprintln!("error: capture failed: {e}");
            return ExitCode::FAILURE;
        }
        Err(_) => {
            eprintln!("error: capture thread panicked");
            return ExitCode::FAILURE;
        }
    };
    use cpal::traits::StreamTrait;
    let _ = playback.pause();
    drop(playback);
    println!("captured {frames} frames to {path}");

    // 3. Measure per-frequency amplitudes in the captured WAV.
    let measurements =
        match analyze_sweep_capture(&path, frequencies, TONE_SECONDS, SILENCE_SECONDS) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::FAILURE;
            }
        };
    let pass = print_sweep_results(&measurements);
    let _ = std::fs::remove_file(&sweep_path);
    if pass {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Build and start a 48 kHz stereo f32 output stream that plays `samples`
/// once, then silence.
fn build_sweep_playback(samples: &[f32]) -> Result<cpal::Stream, String> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| "no default output device available for playback".to_string())?;
    let stream_config = cpal::StreamConfig {
        channels: 2,
        sample_rate: 48_000,
        buffer_size: cpal::BufferSize::Default,
    };
    let samples = std::sync::Arc::new(samples.to_vec());
    let pos = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let data_cb = {
        let samples = std::sync::Arc::clone(&samples);
        let pos = std::sync::Arc::clone(&pos);
        move |out: &mut [f32], _info: &cpal::OutputCallbackInfo| {
            let mut p = pos.load(std::sync::atomic::Ordering::Relaxed);
            for o in out.iter_mut() {
                *o = samples.get(p).copied().unwrap_or(0.0);
                p += 1;
            }
            pos.store(p, std::sync::atomic::Ordering::Relaxed);
        }
    };
    let err_cb = move |err: cpal::Error| {
        eprintln!("playback stream error: {err}");
    };
    let stream = device
        .build_output_stream::<f32, _, _>(stream_config, data_cb, err_cb, None)
        .map_err(|e| format!("failed to build playback stream: {e}"))?;
    stream
        .play()
        .map_err(|e| format!("failed to start playback: {e}"))?;
    Ok(stream)
}

/// Find the first frame where the captured signal shows sustained energy —
/// the start of the sweep playback in the loopback capture. Uses a 20 ms
/// two-window RMS check so a single spurious click does not misalign the
/// segment windows.
fn find_sweep_start(samples: &[f32], channels: u16) -> usize {
    let ch = usize::from(channels.max(1));
    let window = 480; // 10 ms at 48 kHz
    let mut i = 0;
    while i + 2 * window <= samples.len() / ch {
        let w1 = &samples[i * ch..(i + window) * ch];
        let w2 = &samples[(i + window) * ch..(i + 2 * window) * ch];
        let rms1 = (w1.iter().map(|s| s * s).sum::<f32>() / w1.len() as f32).sqrt();
        let rms2 = (w2.iter().map(|s| s * s).sum::<f32>() / w2.len() as f32).sqrt();
        if rms1 > 0.05 && rms2 > 0.05 {
            return i;
        }
        i += window;
    }
    0
}

/// Measure per-frequency tone amplitudes in a captured sweep WAV. Segment
/// windows are computed from the sweep timing at the capture's sample rate,
/// anchored at the detected sweep start; each tone is measured over the center
/// half of its window to avoid onset/offset edge effects.
fn analyze_sweep_capture(
    path: &str,
    frequencies: &[f32],
    tone_seconds: f32,
    silence_seconds: f32,
) -> Result<Vec<SweepMeasurement>, String> {
    let (rate, channels, samples) =
        audiobridge_audio::wav::read_wav_f32(std::path::Path::new(path))
            .map_err(|e| format!("failed to read capture {path}: {e}"))?;
    let ch = usize::from(channels.max(1));
    let start = find_sweep_start(&samples, channels);
    let seg_frames = ((tone_seconds + silence_seconds) * rate as f32).round() as usize;
    let tone_frames = (tone_seconds * rate as f32).round() as usize;
    let expected = audiobridge_audio::capture::linear_to_dbfs(0.5);

    let mut measurements = Vec::with_capacity(frequencies.len());
    for (k, &freq) in frequencies.iter().enumerate() {
        let seg_start = start + k * seg_frames;
        let center_start = seg_start + tone_frames / 4;
        let center_len = tone_frames / 2;
        let window = samples
            .get(center_start * ch..(center_start + center_len) * ch)
            .unwrap_or(&[]);
        let peak = window.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        let amp = if window.is_empty() {
            0.0
        } else {
            audiobridge_audio::analysis::tone_amplitude(window, rate, channels, freq)
        };
        let measured = audiobridge_audio::capture::linear_to_dbfs(amp);
        let reason = if window.is_empty() {
            Some("no signal (segment not captured)")
        } else if peak >= 0.999 {
            Some("clipping")
        } else if amp < 0.01 {
            Some("no signal (silence)")
        } else {
            None
        };
        measurements.push(SweepMeasurement {
            point: audiobridge_audio::analysis::FrequencyResponsePoint {
                frequency_hz: freq,
                source_dbfs: expected,
                test_dbfs: measured,
                delta_db: measured - expected,
            },
            reason,
        });
    }
    Ok(measurements)
}

/// Print the measured sweep table and PASS/FAIL summary. Returns true if all
/// measured bands pass. Bass (20-250 Hz) must stay within ±1 dB, mid
/// (500 Hz-10 kHz) within ±2 dB; above 10 kHz is informational.
fn print_sweep_results(measurements: &[SweepMeasurement]) -> bool {
    println!("--- sweep capture frequency response ---");
    println!("  freq(Hz)  expected(dBFS)  measured(dBFS)  delta(dB)  band   status");
    let mut bass_worst: Option<&SweepMeasurement> = None;
    let mut mid_worst: Option<&SweepMeasurement> = None;
    let mut hf_worst: Option<&SweepMeasurement> = None;
    let mut pass = true;
    for m in measurements {
        let p = &m.point;
        let (band, limit) = if p.frequency_hz <= 250.0 {
            ("bass", 1.0)
        } else if p.frequency_hz <= 10_000.0 {
            ("mid", 2.0)
        } else {
            ("hf", f32::INFINITY)
        };
        let ok = m.reason.is_none() && p.delta_db.abs() <= limit;
        let worst = match band {
            "bass" => &mut bass_worst,
            "mid" => &mut mid_worst,
            _ => &mut hf_worst,
        };
        if worst.is_none_or(|w| p.delta_db.abs() > w.point.delta_db.abs()) {
            *worst = Some(m);
        }
        if band != "hf" && !ok {
            pass = false;
        }
        let status = match (band, m.reason, ok) {
            ("hf", _, _) => "info",
            (_, Some(reason), _) => reason,
            (_, None, true) => "PASS",
            (_, None, false) => "FAIL",
        };
        println!(
            "  {:>7.0}  {:>13.2}  {:>14}  {:>+8.2}  {band:<5} {status}",
            p.frequency_hz,
            p.source_dbfs,
            if p.test_dbfs.is_finite() {
                format!("{:.2}", p.test_dbfs)
            } else {
                "-inf".to_string()
            },
            p.delta_db
        );
    }

    println!("--- PASS/FAIL summary ---");
    let summarize = |name: &str, worst: Option<&SweepMeasurement>| match worst {
        Some(w) => println!(
            "  {name}: worst delta {:.2} dB at {} Hz",
            w.point.delta_db, w.point.frequency_hz
        ),
        None => println!("  {name}: no segments measured"),
    };
    summarize("bass (20-250 Hz)", bass_worst);
    summarize("mid (500 Hz-10 kHz)", mid_worst);
    summarize("high (15-20 kHz, informational)", hf_worst);
    println!("  result: {}", if pass { "PASS" } else { "FAIL" });
    pass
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
