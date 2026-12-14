# AudioBridge

AudioBridge is a local-network PC audio receiver for phones and tablets. The Rust daemon captures system output, encodes it with Opus, and publishes a WebRTC audio track to a mobile web receiver. Audio stays on the LAN.

## Features

- Linux PipeWire sink-monitor capture with an explicit 48 kHz stereo F32LE contract.
- Windows WASAPI loopback capture with format conversion, 5.1 downmix, and device-change/sleep-resume restart.
- Three audio profiles: `low` (10 ms, 128 kbps, FEC), `balanced` (20 ms, 192 kbps, FEC, default), and `music` (20 ms, 256 kbps).
- Callback-driven capture, bounded queueing, paced WebRTC writes, and shared encoding for multiple receivers.
- Native iOS audio over ABP/1 UDP (default port `47832`), with the browser WebRTC receiver as the fallback.
- Automatic mobile reconnect with exponential backoff.
- Background-friendly mobile playback initialization, visibility recovery, and Media Session controls.
- Installable mobile PWA with app icon, safe-area layout, and offline shell.
- Receiver controls for profile, volume, bass EQ, pairing-link copy, and live capture/network diagnostics.
- Fixed per-profile receiver jitter targets (Low 20 ms, Balanced 40 ms, Music 60 ms) applied through `jitterBufferTarget`/`playoutDelayHint`. There is no playback-rate or drift correction: the receiver does not resample or bend the playback clock.
- JSON status endpoints: `/api/status`, `/api/metrics`, token-authenticated unless `--no-auth` is set.
- Persistent 64-character static token mode with restrictive file permissions.
- Persistent TOML configuration at `~/.config/audiobridge/config.toml`.
- Built-in pairing page and QR code at `/pair`, plus `audiobridge pair`.
- Optional mDNS discovery at `audiobridge.local`.
- Optional direct HTTPS/WSS using a certificate and private key.

## Run

```sh
cargo run -p audiobridge-daemon -- --static-token --mode balanced
```

The daemon listens on `0.0.0.0:8765` by default. The default profile is `balanced`, and the receiver starts at 100% volume. Use `--bind`, `--port`, and `--mode low|balanced|music` to override defaults. Environment equivalents are `AUDIOBRIDGE_BIND`, `AUDIOBRIDGE_PORT`, and `AUDIOBRIDGE_MODE`.

The startup log prints the base URL only; it no longer contains the token. Get the tokenized phone URL with:

```sh
audiobridge pair
```

That command prints the receiver URL (`http://HOST:8765/?token=...`) on the first line and the pairing page URL on the second. It reads the same static token file as the running service, so start the daemon in static-token mode first (see below).

Configuration is loaded from `~/.config/audiobridge/config.toml` when present. CLI flags override environment variables, which override the file. Copy `packaging/audiobridge.config.toml.example` as a starting point.

### Web frontend

The browser receiver lives in `web-ui/` (React/Vite). `web-ui/dist/` is embedded into the daemon at compile time, so build it BEFORE `cargo build`:

```sh
cd web-ui && npm ci && npm run build
```

The built `dist` is committed to the repo, so a plain `cargo build` also works without Node. Hashed files under `/assets/` are served with immutable caching; unknown non-API paths fall back to `index.html` (SPA), while `/sw.js` and `/` are served `no-store` so updates land immediately.

### Native iOS app (ABP/1)

The daemon also serves the native iOS receiver over **ABP/1 UDP on port `47832`** by default. `audiobridge pair` and the `/pair` page emit a second QR for the app; `/pair/ios.svg` renders only the ABP QR. The browser receiver remains the fallback. Disable the UDP transport with `--no-audio` (or `audio = false` in the TOML file). Change the port with `--audio-port PORT`, `audio_port` in the TOML file, or `AUDIOBRIDGE_AUDIO_PORT`. Allow inbound **UDP 47832** (or the configured port) through the host firewall; on Windows the installer's firewall rule covers it. The pairing QR contains the token, so treat it as a secret.

### Authentication

Every control and data route requires the 64-character token: `/api/*` (including `/api/status`, `/api/metrics`, `/api/sources`, `/api/settings`, `/api/volume`, and `/api/diagnostics/tone.wav`), `/pair`, `/pair.svg`, `/pair/ios.svg`, and `/ws`. Present it either way:

- Query string: `?token=TOKEN` (used by QR links, the receiver, and the WebSocket).
- Header: `Authorization: Bearer TOKEN` (used by `curl` and scripts).

The web frontend (`/`, `/assets/*`, `/manifest.webmanifest`, `/icon.svg`, `/sw.js`) is served without authentication but is inert without a token. Unauthenticated requests to protected routes return `401`; ten failures from one address inside a minute block that address for a minute with `429 Too Many Requests` and `Retry-After`. Protected responses carry `Cache-Control: no-store`. The token is compared in constant time and is never written to the log. `/api/status` reports `auth_required` (`true` unless no-auth mode below is on) so a client knows whether to ask for a token.

#### No-pairing mode (`--no-auth`)

`--no-auth` (or `AUDIOBRIDGE_NO_AUTH=1|true|yes`, case-insensitive, or `no_auth = true` in `config.toml`) turns off token checks on the web receiver: anyone on the LAN opens `http://HOST:8765/` with no token and no pairing, and the rate limiter is skipped. The daemon still generates and stores its token, and the native iOS app (ABP/1) still pairs with a token QR; only the web routes are open. Startup logs a loud `AUTH DISABLED (--no-auth)` warning.

Risk: any device on the LAN — guests, IoT gadgets, compromised phones — can connect, hear the captured audio (`/stream.wav`, `/ws`), and change settings and volume (`/api/settings`, `/api/volume`). Use it only on LANs where every device is trusted; never with port forwarding or on shared/guest networks.

Persist it across reboots by adding the flag to the service unit, e.g. `ExecStart=%h/.local/bin/audiobridge --static-token --mode balanced --no-auth`, then `systemctl --user daemon-reload` and restart the service.

With `mdns = true`, the daemon advertises `_audiobridge._tcp.local.` as `audiobridge.local` with TXT `path=/`. That advertisement is unauthenticated and carries no token: `/` serves the inert app shell, and every control/audio route behind it requires the token. Use `audiobridge pair` for a tokenized URL, or open `http://audiobridge.local:8765/?token=TOKEN`.

On Linux, call `/api/sources?token=TOKEN` to list real PipeWire audio nodes, then set `source_node` to a node ID from that list to capture a specific sink or application stream instead of the default sink monitor. The node must expose a compatible 48 kHz stereo stream. Application streams appear when the application is actively producing audio; this is not a substring guess or a fake selector. The receiver does not yet have an in-page source picker; set `source_node` in the config file. The Health screen reports the current WebRTC jitter-buffer playout delay and packet loss while connected.

## Install on Linux

```sh
cargo build --release -p audiobridge-daemon
mkdir -p ~/.local/bin
ln -sfn "$PWD/target/release/audiobridge-daemon" ~/.local/bin/audiobridge

audiobridge --static-token --mode balanced
```

The first static-token run creates `~/.config/audiobridge/token` with mode `600`; subsequent runs reuse it. Rotate or display the token with:

```sh
audiobridge --static-token --rotate-token   # prints the new token; restart the service afterward
audiobridge --show-token                    # prints the token and exits
cat ~/.config/audiobridge/token             # same token, no daemon start
```

`--show-token` prints the token and exits, creating the token file if needed; it never starts the daemon. Prefer `audiobridge pair` for a ready-to-open URL.

For startup, install `packaging/audiobridge.service` into `~/.config/systemd/user/`, then run:

```sh
systemctl --user daemon-reload
systemctl --user enable --now audiobridge.service
audiobridge pair
```

The service unit runs with `--static-token`, so `audiobridge pair` always reads the same token the service uses. `journalctl --user -u audiobridge.service -f` shows status and errors only; the token is not logged.

## Diagnostics and testing

```sh
TOKEN=$(cat ~/.config/audiobridge/token)          # or: audiobridge --show-token
curl "http://127.0.0.1:8765/api/status?token=$TOKEN"
curl "http://127.0.0.1:8765/api/metrics?token=$TOKEN"
curl -H "Authorization: Bearer $TOKEN" http://127.0.0.1:8765/api/metrics
curl "http://127.0.0.1:8765/api/diagnostics/tone.wav?token=$TOKEN&frequency=440&duration_ms=1000" -o /tmp/audiobridge-tone.wav
curl "http://127.0.0.1:8765/api/sources?token=$TOKEN"
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo test --release -p audiobridge-daemon opus_throughput_benchmark -- --ignored --nocapture
```

The authenticated `/api/diagnostics/tone.wav` endpoint generates a deterministic WAV test tone for capture, clipping, and latency experiments. The tests cover packet corruption, ordering and duplicate handling, bounded capture queues, PipeWire chunk boundaries, preset encoder configuration, metrics, QR generation, test-tone WAV generation, Opus encoding, and tone round trips. The benchmark measures encoder throughput but does not replace physical LAN latency and packet-loss testing.

### Windows install and build

Build a Windows x64 package on Windows with Rustup and the MSVC Build Tools:

```powershell
Set-ExecutionPolicy -Scope Process Bypass
.\packaging\build-windows.ps1
```

From Linux, a MinGW build is available with `./packaging/build-windows.sh` (archive: `dist/audiobridge-windows-x64-gnu.zip`). Both scripts create `dist/windows-x64` and a zip containing `audiobridge.exe`, `README.md`, `install.ps1`, `uninstall.ps1`, and `pair.cmd`.

Install per user, with no administrator rights:

```powershell
Expand-Archive audiobridge-windows-x64.zip -DestinationPath audiobridge
cd audiobridge
.\install.ps1                 # optional: .\install.ps1 -Autostart
audiobridge pair
```

`install.ps1` copies the app to `%LOCALAPPDATA%\AudioBridge`, adds that folder to the user PATH, creates a Start Menu shortcut, and optionally registers autostart under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`. It does not install a Windows service. Adding inbound firewall rules for TCP 8765 and UDP 47832 normally needs elevation; if the script cannot add them, it prints the exact elevated `New-NetFirewallRule` commands, and the first launch may instead show the standard Windows Firewall prompt. `uninstall.ps1` removes the app, shortcut, PATH entry, autostart entry, and tries to remove the firewall rules.

Start the daemon from the Start Menu shortcut (it opens a console window) or run:

```powershell
audiobridge --static-token --mode balanced
```

Then `audiobridge pair` (or `pair.cmd` in the install folder) prints the phone URL. The tray app is deferred, so the daemon remains a console process; closing the window stops it.

Known Windows limitations: there is no tray app or Windows service yet; WASAPI fidelity on Bluetooth endpoints, 5.1 devices, DRM-protected audio, and sleep/resume still needs a real Windows machine (hosted CI has no audio device and runs unit tests only); channel counts other than mono, stereo, and 5.1 are rejected and reported as capture unavailable.

The Music profile remains high-quality Opus rather than mathematically lossless PCM. The receiver EQ and limiter are client-side Web Audio processing, so they do not add server bandwidth or encode cost. A true lossless PCM/DataChannel mode is intentionally separate work because it needs negotiated flow control and substantially higher LAN bandwidth.

For local installation and testing helpers:

```sh
./packaging/install-linux.sh
./packaging/pair.sh
./packaging/network-test.sh                 # reversible jitter test
./packaging/network-test.sh enp3s0 loss     # 5% loss test
```

The network helper requires `tc` and `sudo`, plus a token from `$AUDIOBRIDGE_TOKEN`, `$AUDIOBRIDGE_TOKEN_FILE`, or the default token file; it removes its temporary impairment on exit. It calls `/api/metrics?token=...` and fails with a clear message if no token is available.

## Platform capture status

Linux uses the native PipeWire backend and captures the default sink monitor with `STREAM_CAPTURE_SINK=true`. It requests and enforces 48 kHz stereo F32LE; it disables capture rather than silently resampling or misinterpreting audio. Debian-family systems need `libpipewire-0.3-dev` and PipeWire/WirePlumber at runtime.

Windows uses native WASAPI loopback on the default render endpoint in shared mode, with a ~10 ms event-driven buffer. It accepts 44.1/48/96 kHz, 16/24/32-bit integer or f32 samples, and mono/stereo/5.1 layouts, then converts to the 48 kHz stereo f32 pipeline contract. 5.1 is downmixed with `-3 dB` center/surround and `-6 dB` LFE coefficients, clamped, and denormal-flushed. A watchdog polls the default render endpoint every second and restarts the client after a device change, stream error, or a sleep/resume stall. Unsupported formats leave `format_valid` false and are reported as capture unavailable with a warning. This path must still be exercised on real Windows hardware before production claims.

macOS currently fails explicitly instead of treating the default output device as an input. The researched native path is Apple's Core Audio Tap API introduced for system/process capture on macOS 14.4+, which requires a dedicated adapter and user audio-capture permission. It is not falsely represented as complete here.

For direct TLS/WSS, set both `tls_cert` and `tls_key` in the TOML file (or `AUDIOBRIDGE_TLS_CERT` and `AUDIOBRIDGE_TLS_KEY`). The daemon then serves HTTPS and the browser automatically upgrades signaling to WSS. Use a certificate whose SAN includes the hostname/IP used by the phone; self-signed certificates may require one-time browser trust. Do not expose the service directly to the internet.

The `/pair` page, `/pair.svg`, and `/pair/ios.svg` endpoints generate QR codes internally and require the token, so open them through `audiobridge pair`. `pair.sh` remains available for terminal workflows; it prints the URL from `audiobridge pair` and adds a terminal QR code when `qrencode` is installed.

### Background playback notes

On iPhone/iPad, connect while AudioBridge is visible so Safari can authorize audio playback from the user gesture. Then lock the device or switch apps normally; the receiver keeps the WebRTC media element and Web Audio context alive, resumes suspended contexts after visibility changes, and exposes Media Session controls where Safari supports them. iOS may still stop playback if Safari is force-quit, the tab is discarded, Low Power Mode suspends it, or the operating system terminates background work. Reopen the PWA and tap Connect again in those cases.
