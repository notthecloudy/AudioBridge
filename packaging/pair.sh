#!/usr/bin/env bash
set -euo pipefail

url=$(journalctl --user -u audiobridge.service -n 20 --no-pager | sed -n 's/.*AudioBridge listening on \(http[^ ]*\).*/\1/p' | tail -n 1)
if [[ -z "$url" ]]; then
  printf 'AudioBridge URL was not found in the recent service log.\n' >&2
  exit 1
fi
printf '%s\n' "$url"
if command -v qrencode >/dev/null 2>&1; then
  qrencode -t ANSIUTF8 "$url"
else
  printf 'Install qrencode for a terminal QR code: sudo apt install qrencode\n'
fi
