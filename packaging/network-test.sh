#!/usr/bin/env bash
set -euo pipefail

iface=${1:-$(ip route get 1.1.1.1 | awk '{print $5; exit}')}
mode=${2:-jitter}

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
printf '  curl http://127.0.0.1:8765/api/metrics\n'
printf 'Press Ctrl-C when finished; the original qdisc is removed automatically.\n'
while sleep 2; do curl --fail --silent http://127.0.0.1:8765/api/metrics || true; printf '\n'; done
