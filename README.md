# AudioBridge

AudioBridge is a local-network PC audio receiver for phones and tablets. The Rust daemon captures system output, encodes it with Opus, and publishes a WebRTC audio track to a mobile web receiver. Audio stays on the LAN.

## Features

- Linux PipeWire sink-monitor capture with an explicit 48 kHz stereo F32LE contract.
- Three audio profiles: `low`/Game (10 ms, 128 kbps, FEC), `balanced` (20 ms, 192 kbps, FEC), and `music` (20 ms, 256 kbps).
- Callback-driven capture, bounded queueing, paced WebRTC writes, and shared encoding for multiple receivers.
- Automatic mobile reconnect with exponential backoff.
- Background-friendly mobile playback initialization, visibility recovery, and Media Session controls.
- Installable mobile PWA with app icon, safe-area layout, and offline shell.
- Receiver controls for profile, volume, bass EQ, pairing-link copy, and live capture/network diagnostics.
- Browser-side adaptive jitter-buffer targets and bounded playback clock correction based on WebRTC jitter-buffer delay and emitted-sample telemetry, with smoothed proportional/integral correction.
- JSON status endpoints: `/api/status`, `/api/metrics`.
- Persistent 64-character static token mode with restrictive file permissions.
- Persistent TOML configuration at `~/.config/audiobridge/config.toml`.
- Built-in pairing page and QR code at `/pair`, plus `audiobridge pair`.
- Optional mDNS discovery at `audiobridge.local`.
- Optional direct HTTPS/WSS using a certificate and private key.

## Run

```sh
cargo run -p audiobridge-daemon -- --static-token --mode music
```

The daemon listens on `0.0.0.0:8765` by default. Open the LAN URL printed in the logs on the phone. Use `--bind`, `--port`, and `--mode low|balanced|music` to override defaults. Environment equivalents are `AUDIOBRIDGE_BIND`, `AUDIOBRIDGE_PORT`, and `AUDIOBRIDGE_MODE`.

Configuration is loaded from `~/.config/audiobridge/config.toml` when present. CLI flags override environment variables, which override the file. Copy `packaging/audiobridge.config.toml.example` as a starting point. Print the current static-token pairing links with:

```sh
audiobridge pair
```

With `mdns = true`, the service advertises `_audiobridge._tcp.local.` and can be opened as `http://audiobridge.local:8765/pair` on networks that support mDNS. On Linux, call `/api/sources?token=TOKEN` to list real PipeWire audio nodes, then set `source_node` to a node ID from that list to capture a specific sink or application stream instead of the default sink monitor. The node must expose a compatible 48 kHz stereo stream. Application streams appear when the application is actively producing audio; this is not a substring guess or a fake selector. The Health screen reports the current WebRTC jitter-buffer playout delay and packet loss while connected.

## Install on Linux

```sh
cargo build --release -p audiobridge-daemon
mkdir -p ~/.local/bin
ln -sfn "$PWD/target/release/audiobridge-daemon" ~/.local/bin/audiobridge

audiobridge --static-token --mode music
```

The first static-token run creates `~/.config/audiobridge/token` with mode `600`; subsequent runs reuse it. Rotate or display the token with:

```sh
audiobridge --static-token --rotate-token   # restart the service afterward
audiobridge --static-token --show-token
```

For startup, install `packaging/audiobridge.service` into `~/.config/systemd/user/`, then run:

```sh
systemctl --user daemon-reload
systemctl --user enable --now audiobridge.service
journalctl --user -u audiobridge.service -f
```

## Diagnostics and testing

```sh
curl http://127.0.0.1:8765/api/status
curl http://127.0.0.1:8765/api/metrics
curl "http://127.0.0.1:8765/api/diagnostics/tone.wav?token=TOKEN&frequency=440&duration_ms=1000" -o /tmp/audiobridge-tone.wav
curl "http://127.0.0.1:8765/api/sources?token=TOKEN"
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo test --release -p audiobridge-daemon opus_throughput_benchmark -- --ignored --nocapture
```

The authenticated `/api/diagnostics/tone.wav` endpoint generates a deterministic WAV test tone for capture, clipping, and latency experiments. The tests cover packet corruption, ordering and duplicate handling, bounded capture queues, PipeWire chunk boundaries, preset encoder configuration, metrics, QR generation, test-tone WAV generation, Opus encoding, and tone round trips. The benchmark measures encoder throughput but does not replace physical LAN latency and packet-loss testing.

### Windows build

A Windows x64 package script is provided at `packaging/build-windows.ps1`. Run it from a Windows machine with Rustup and the MSVC Build Tools installed:

```powershell
Set-ExecutionPolicy -Scope Process Bypass
.\packaging\build-windows.ps1
```

It creates `dist\audiobridge-windows-x64.zip` containing `audiobridge.exe`. From Linux, MinGW builds are available with `./packaging/build-windows.sh`; this creates `dist/audiobridge-windows-x64-gnu.zip`. The generated GNU executable was run under Wine for CLI, token persistence, startup, and HTTP smoke tests. Native Windows WASAPI loopback fidelity still requires testing on Windows hardware.

The Music profile remains high-quality Opus rather than mathematically lossless PCM. The receiver EQ and limiter are client-side Web Audio processing, so they do not add server bandwidth or encode cost. A true lossless PCM/DataChannel mode is intentionally separate work because it needs negotiated flow control and substantially higher LAN bandwidth.

For local installation and testing helpers:

```sh
./packaging/install-linux.sh
./packaging/pair.sh
./packaging/network-test.sh                 # reversible jitter test
./packaging/network-test.sh enp3s0 loss     # 5% loss test
```

The network helper requires `tc` and `sudo`; it removes its temporary impairment on exit.

## Platform capture status

Linux uses the native PipeWire backend and captures the default sink monitor with `STREAM_CAPTURE_SINK=true`. It requests and enforces 48 kHz stereo F32LE; it disables capture rather than silently resampling or misinterpreting audio. Debian-family systems need `libpipewire-0.3-dev` and PipeWire/WirePlumber at runtime.

Windows uses CPAL's WASAPI host loopback behavior: it builds an input stream from the default output device using the output device's `default_output_config()`, which maps to `AUDCLNT_STREAMFLAGS_LOOPBACK`. This implementation is target-gated and research-backed but must be compiled and exercised on Windows hardware before production claims.

macOS currently fails explicitly instead of treating the default output device as an input. The researched native path is Apple's Core Audio Tap API introduced for system/process capture on macOS 14.4+, which requires a dedicated adapter and user audio-capture permission. It is not falsely represented as complete here.

For direct TLS/WSS, set both `tls_cert` and `tls_key` in the TOML file (or `AUDIOBRIDGE_TLS_CERT` and `AUDIOBRIDGE_TLS_KEY`). The daemon then serves HTTPS and the browser automatically upgrades signaling to WSS. Use a certificate whose SAN includes the hostname/IP used by the phone; self-signed certificates may require one-time browser trust. Do not expose the service directly to the internet.

The `/pair` page and `/pair.svg` endpoint generate QR codes internally; `pair.sh` remains available for terminal workflows and no longer requires `qrencode` for browser pairing.

### Background playback notes

On iPhone/iPad, connect while AudioBridge is visible so Safari can authorize audio playback from the user gesture. Then lock the device or switch apps normally; the receiver keeps the WebRTC media element and Web Audio context alive, resumes suspended contexts after visibility changes, and exposes Media Session controls where Safari supports them. iOS may still stop playback if Safari is force-quit, the tab is discarded, Low Power Mode suspends it, or the operating system terminates background work. Reopen the PWA and tap Connect again in those cases.
