#!/bin/bash
# Build and install arc-fan, its config and the systemd service.
#   ./install.sh             install and enable arc-fan.service
#   ./install.sh --uninstall stop, disable and remove everything
set -euo pipefail
cd "$(dirname "$0")"

if [[ ${1:-} == --uninstall ]]; then
  sudo systemctl disable --now arc-fan.service 2>/dev/null || true
  sudo /usr/local/bin/arc-fan auto 2>/dev/null || true
  sudo rm -f /usr/local/bin/arc-fan /etc/systemd/system/arc-fan.service
  sudo systemctl daemon-reload
  echo "Removed (left /etc/arc-fan.conf in place)."
  exit 0
fi

cargo build --release
sudo install -Dm755 target/release/arc-fan /usr/local/bin/arc-fan
sudo install -Dm644 systemd/arc-fan.service /etc/systemd/system/arc-fan.service
if [[ ! -e /etc/arc-fan.conf ]]; then
  sudo install -Dm644 arc-fan.conf /etc/arc-fan.conf
fi
sudo /usr/local/bin/arc-fan check
sudo systemctl daemon-reload
sudo systemctl enable --now arc-fan.service
sleep 2
/usr/local/bin/arc-fan status
