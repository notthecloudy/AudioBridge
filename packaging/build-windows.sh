#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
export PATH="$root/packaging:$PATH"
export CMAKE_POLICY_VERSION_MINIMUM=3.5

if ! command -v x86_64-w64-mingw32-gcc >/dev/null 2>&1; then
    printf 'error: x86_64-w64-mingw32-gcc not found; install mingw-w64\n' >&2
    exit 1
fi
if ! command -v zip >/dev/null 2>&1; then
    printf 'error: zip not found; install zip\n' >&2
    exit 1
fi

target=x86_64-pc-windows-gnu
cargo build --release --target "$target" -p audiobridge-daemon
out="$root/dist/windows-x64"
rm -rf "$out"
mkdir -p "$out"
cp "$root/target/$target/release/audiobridge-daemon.exe" "$out/audiobridge.exe"
cp "$root/README.md" "$out/README.md"
for file in install.ps1 uninstall.ps1 pair.cmd; do
    cp "$root/packaging/$file" "$out/$file"
done
archive="$root/dist/audiobridge-windows-x64-gnu.zip"
rm -f "$archive"
(cd "$out" && zip -q "$archive" audiobridge.exe README.md install.ps1 uninstall.ps1 pair.cmd)
printf 'Created %s\n' "$archive"
