#!/bin/bash
# Build and install qarc, the fan config and the fan systemd service.
#   ./install.sh             install and enable qarc-fan.service
#   ./install.sh --uninstall stop, disable and remove the binary and the unit
set -euo pipefail
cd "$(dirname "$0")"

if [[ ${1:-} == --uninstall ]]; then
  sudo systemctl disable --now qarc-fan.service 2>/dev/null || true
  sudo /usr/local/bin/qarc fan auto 2>/dev/null || true
  sudo rm -f /usr/local/bin/qarc /etc/systemd/system/qarc-fan.service
  sudo systemctl daemon-reload
  echo "Removed (left /etc/qarc/fan.conf and /etc/arc-fan.conf in place)."
  exit 0
fi

cargo build --release
# Read-only. First, so that without a usable card nothing below has happened.
sudo target/release/qarc fan check
sudo install -Dm755 target/release/qarc /usr/local/bin/qarc
sudo install -Dm644 systemd/qarc-fan.service /etc/systemd/system/qarc-fan.service
if [[ ! -e /etc/qarc/fan.conf && ! -e /etc/arc-fan.conf ]]; then
  sudo install -Dm644 qarc-fan.conf /etc/qarc/fan.conf
fi
# The old unit writes the same fan table.
sudo systemctl disable --now arc-fan.service 2>/dev/null || true
sudo systemctl daemon-reload
sudo systemctl enable qarc-fan.service
# Not `enable --now`: that leaves an older daemon running after an upgrade.
sudo systemctl restart qarc-fan.service
sleep 2
/usr/local/bin/qarc fan status
