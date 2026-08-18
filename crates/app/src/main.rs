//! AudioBridge CLI test tool.
//!
//! Subcommands:
//! - `devices` — enumerate output devices and their default configs
//! - `capture [--seconds N]` — capture loopback audio for N seconds (default 10)

use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use audiobridge_audio::{CaptureConfig, CaptureStream};
use cpal::traits::{DeviceTrait, HostTrait};

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();

    let Some(cmd) = args.first().map(String::as_str) else {
        print_usage();
        return ExitCode::from(2);
    };

    match cmd {
        "devices" => match run_devices() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e:#}");
                ExitCode::FAILURE
            }
        },
        "capture" => {
            let seconds = match parse_seconds(&args[1..]) {
                Ok(s) => s,
                Err(msg) => {
                    eprintln!("error: {msg}");
                    print_usage();
                    return ExitCode::from(2);
                }
            };
            match run_capture(seconds) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("error: {e:#}");
                    ExitCode::FAILURE
                }
            }
        }
        other => {
            eprintln!("error: unknown subcommand `{other}`");
            print_usage();
            ExitCode::from(2)
        }
    }
}

fn print_usage() {
    eprintln!(
        "usage: audiobridge <command> [options]

commands:
  devices                   list output devices and their default configs
  capture [--seconds N]     capture loopback audio for N seconds (default 10)"
    );
}

fn parse_seconds(args: &[String]) -> std::result::Result<u64, String> {
    let mut seconds = 10u64;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--seconds" => {
                i += 1;
                let Some(value) = args.get(i) else {
                    return Err("missing value for --seconds".to_string());
                };
                seconds = value
                    .parse()
                    .map_err(|_| format!("invalid --seconds value `{value}`"))?;
            }
            other => return Err(format!("unexpected argument `{other}`")),
        }
        i += 1;
    }
    Ok(seconds)
}

fn run_devices() -> Result<()> {
    let host = cpal::default_host();

    match host.default_output_device() {
        Some(device) => {
            let desc = device
                .description()
                .map(|d| d.to_string())
                .unwrap_or_else(|_| "unknown".to_string());
            println!("default output device: {desc}");
            match device.default_output_config() {
                Ok(config) => println!(
                    "  default config: {} Hz, {} ch, {:?}, buffer {:?}",
                    config.sample_rate(),
                    config.channels(),
                    config.sample_format(),
                    config.buffer_size(),
                ),
                Err(e) => println!("  default config: error: {e}"),
            }
        }
        None => println!("default output device: none"),
    }

    println!("output devices:");
    for device in host.output_devices()? {
        let desc = device
            .description()
            .map(|d| d.to_string())
            .unwrap_or_else(|_| "unknown".to_string());
        match device.default_output_config() {
            Ok(config) => println!(
                "  {desc}: {} Hz, {} ch, {:?}, buffer {:?}",
                config.sample_rate(),
                config.channels(),
                config.sample_format(),
                config.buffer_size(),
            ),
            Err(e) => println!("  {desc}: default config error: {e}"),
        }
    }

    Ok(())
}

fn run_capture(seconds: u64) -> Result<()> {
    let stream =
        CaptureStream::start(CaptureConfig::default()).context("starting loopback capture")?;

    println!(
        "[INFO] device: {} | {} Hz | {} ch | buffer {:?}",
        stream.device_description(),
        stream.sample_rate(),
        stream.channels(),
        stream.buffer_size(),
    );

    let running = Arc::new(AtomicBool::new(true));
    let running_cb = Arc::clone(&running);
    ctrlc::set_handler(move || {
        running_cb.store(false, Ordering::SeqCst);
    })
    .context("installing ctrl-c handler")?;

    let start = Instant::now();
    let mut last_report = start;

    while running.load(Ordering::SeqCst) && start.elapsed().as_secs() < seconds {
        std::thread::sleep(Duration::from_millis(100));
        if last_report.elapsed() >= Duration::from_secs(1) {
            let stats = stream.stats();
            println!(
                "[INFO] {:.1}s | frames: {} | last cb: {} frames | rms: {:.3} | peak: {:.3} | dropouts: {}",
                start.elapsed().as_secs_f32(),
                stats.frames,
                stats.last_frame_frames,
                stats.recent_rms,
                stats.peak_rms,
                stats.dropouts,
            );
            last_report = Instant::now();
        }
    }

    // Pause cleanly on timeout or Ctrl-C.
    stream.pause().context("pausing capture stream")?;
    println!(
        "[INFO] capture finished after {:.1}s",
        start.elapsed().as_secs_f32()
    );
    Ok(())
}
