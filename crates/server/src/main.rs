//! AudioBridge WebSocket streaming server binary.
//!
//! Usage: `audiobridge-server [--port N]` (default port 8765).

use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;

use audiobridge_server::{AppState, run};

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let port = parse_port();
    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    print_urls(port);

    let state = Arc::new(AppState::new());
    match tokio::runtime::Runtime::new() {
        Ok(rt) => match rt.block_on(run(state, addr)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e:#}");
                ExitCode::FAILURE
            }
        },
        Err(e) => {
            eprintln!("error: failed to start tokio runtime: {e}");
            ExitCode::FAILURE
        }
    }
}

fn print_usage() {
    eprintln!(
        "usage: audiobridge-server [--port N]

options:
  --port N    listen port (default 8765)"
    );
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

fn print_urls(port: u16) {
    match local_ip_address::local_ip() {
        Ok(ip) => {
            println!("AudioBridge listening: http://{ip}:{port}  (http://127.0.0.1:{port} local)");
        }
        Err(e) => {
            tracing::warn!(error = %e, "could not detect LAN IP");
            println!("AudioBridge listening: http://127.0.0.1:{port}  (LAN IP detection failed)");
        }
    }
    println!("If the phone cannot connect, allow audiobridge-server through Windows Firewall (private networks).");
}