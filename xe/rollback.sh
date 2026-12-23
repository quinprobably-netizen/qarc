#!/bin/bash
# Back to the stock xe module: sudo xe/rollback.sh
set -euo pipefail
K=7.4.0-rc1-1-mainline
rm -f "/usr/lib/modules/$K/updates/xe.ko.zst" /etc/modprobe.d/xe-oc.conf
# A later kernel may have replaced that one, and its folder with it.
if [ -d "/usr/lib/modules/$K/" ]; then depmod "$K"; fi
limine-mkinitcpio
echo "Stock xe restored. Reboot."
