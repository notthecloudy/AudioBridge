#!/usr/bin/env bash
set -euo pipefail

if ! command -v audiobridge >/dev/null 2>&1; then
  printf 'audiobridge was not found on PATH. Install it or run %s from the project checkout.\n' \
    "$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/target/release/audiobridge-daemon pair" >&2
  exit 1
fi

url=$(audiobridge pair | sed -n '1p')
if [[ -z "$url" ]]; then
  printf 'audiobridge pair did not return a URL.\n' >&2
  exit 1
fi
printf '%s\n' "$url"
if command -v qrencode >/dev/null 2>&1; then
  qrencode -t ANSIUTF8 "$url"
else
  printf 'Install qrencode for a terminal QR code: sudo apt install qrencode\n'
fi
