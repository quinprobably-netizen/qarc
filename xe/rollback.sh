#!/bin/bash
# Back to the stock xe module: sudo xe/rollback.sh
set -euo pipefail
K=7.4.0-rc1-1-mainline
rm -f "/usr/lib/modules/$K/updates/xe.ko.zst" /etc/modprobe.d/xe-oc.conf
depmod "$K"
limine-mkinitcpio
echo "Stock xe restored. Reboot."
