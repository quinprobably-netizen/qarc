#!/bin/bash
# Install the patched xe module (oc_max_offset_mhz) next to the stock one,
# which stays in kernel/. Run from anywhere: sudo xe/install.sh
set -euo pipefail
K=7.4.0-rc1-1-mainline   # the kernel xe.ko.zst was built for
HERE=$(cd "$(dirname "$0")" && pwd)
[ "$(uname -r)" = "$K" ] || { echo "built for $K, running $(uname -r): rebuild first (see README)"; exit 1; }
[ -f "$HERE/xe.ko.zst" ] || { echo "no $HERE/xe.ko.zst: build it first (see README)"; exit 1; }
install -Dm644 "$HERE/xe.ko.zst" "/usr/lib/modules/$K/updates/xe.ko.zst"
echo "options xe oc_max_offset_mhz=300" > /etc/modprobe.d/xe-oc.conf
depmod "$K"
limine-mkinitcpio
echo "Installed. Reboot, then: dmesg | grep 'GuC PC'"
