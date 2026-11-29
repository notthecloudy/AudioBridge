#!/usr/bin/env bash
set -euo pipefail

project_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cargo build --release -p audiobridge-daemon
mkdir -p "$HOME/.local/bin" "$HOME/.config/systemd/user"
ln -sfn "$project_root/target/release/audiobridge-daemon" "$HOME/.local/bin/audiobridge"
cp "$project_root/packaging/audiobridge.service" "$HOME/.config/systemd/user/audiobridge.service"
systemctl --user daemon-reload
systemctl --user enable --now audiobridge.service

if command -v ufw >/dev/null 2>&1 && ufw status 2>/dev/null | grep -q active; then
  sudo ufw allow 8765/tcp comment 'AudioBridge LAN receiver'
fi

case ":${PATH}:" in
  *:"$HOME/.local/bin":*) ;;
  *) printf 'Add this to your shell profile: export PATH="$HOME/.local/bin:$PATH"\n' ;;
esac
printf 'AudioBridge is active. Pair with: journalctl --user -u audiobridge.service -n 5 --no-pager\n'
