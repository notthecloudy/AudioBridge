#!/usr/bin/env bash
set -euo pipefail

base_url=${AUDIOBRIDGE_URL:-http://127.0.0.1:8765}
token_file=${AUDIOBRIDGE_TOKEN_FILE:-$HOME/.config/audiobridge/token}
iface=${1:-$(ip route get 1.1.1.1 | awk '{print $5; exit}')}
mode=${2:-jitter}

token=${AUDIOBRIDGE_TOKEN:-}
if [[ -z "$token" && -r "$token_file" ]]; then
  token=$(tr -d '[:space:]' <"$token_file")
fi
if [[ -z "$token" ]] && command -v audiobridge >/dev/null 2>&1; then
  token=$(timeout 5 audiobridge --show-token 2>/dev/null | sed -n '1p' || true)
  if [[ ! "$token" =~ ^[0-9a-fA-F]{64}$ ]]; then
    token=
  fi
fi
if [[ -z "$token" ]]; then
  printf 'No AudioBridge token found.\n' >&2
  printf 'Set AUDIOBRIDGE_TOKEN, write the token file (%s), or run:\n' "$token_file" >&2
  printf '  audiobridge --show-token\n' >&2
  printf 'Every /api/* route now requires ?token=... or Authorization: Bearer.\n' >&2
  exit 1
fi

metrics_url="${base_url%/}/api/metrics?token=$token"

cleanup() {
  sudo tc qdisc del dev "$iface" root 2>/dev/null || true
}
trap cleanup EXIT

case "$mode" in
  clean) exit 0 ;;
  jitter) sudo tc qdisc replace dev "$iface" root netem delay 40ms 15ms distribution normal loss 1% ;;
  loss) sudo tc qdisc replace dev "$iface" root netem delay 20ms loss 5% ;;
  bandwidth) sudo tc qdisc replace dev "$iface" root netem rate 2mbit delay 30ms 10ms ;;
  *) printf 'Usage: %s [interface] [jitter|loss|bandwidth|clean]\n' "$0" >&2; exit 2 ;;
esac

printf 'Applied %s impairment on %s. Play audio, then inspect:\n' "$mode" "$iface"
printf '  curl --fail --silent "%s"\n' "$metrics_url"
printf 'Press Ctrl-C when finished; the original qdisc is removed automatically.\n'
while sleep 2; do curl --fail --silent "$metrics_url" || true; printf '\n'; done
