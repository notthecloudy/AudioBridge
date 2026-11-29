#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
export PATH="$root/packaging:$PATH"
target=x86_64-pc-windows-gnu
cargo build --release --target "$target" -p audiobridge-daemon
out="$root/dist/windows-x64"
mkdir -p "$out"
cp "$root/target/$target/release/audiobridge-daemon.exe" "$out/audiobridge.exe"
cp "$root/README.md" "$out/README.md"
rm -f "$root/dist/audiobridge-windows-x64-gnu.zip"
(cd "$out" && zip -q "$root/dist/audiobridge-windows-x64-gnu.zip" audiobridge.exe README.md)
printf 'Created %s\n' "$root/dist/audiobridge-windows-x64-gnu.zip"
