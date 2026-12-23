#!/bin/bash
# Raise PL2 (and PL1 with it) in steps, with 30 s of GPU load at each step.
#
# Writes: PL2 through `qarc pl2`, PL1 through xe's hwmon file (power2_max).
# Both go back to their starting values on exit, including Ctrl-C.
#
#   sudo scripts/pl2-ladder.sh            steps 165 175 190
#   sudo scripts/pl2-ladder.sh 165        only the steps you name
#   sudo KEEP_PL1=1 scripts/pl2-ladder.sh 120     move PL2 only, leave PL1 alone
#
# LOAD is the command that loads the GPU for about 34 s; it runs as the user
# who called sudo. The default needs omarchy-oc.
set -u
[ "$(id -u)" = 0 ] || { echo "run with sudo"; exit 1; }
: "${SUDO_USER:?run through sudo, so the load can run as you}"
LOAD=${LOAD:-omarchy-oc stress gpu --seconds 34 --mode compute}
HERE=$(cd "$(dirname "$0")/.." && pwd)
Q=$HERE/target/release/qarc
[ -x "$Q" ] || { echo "build first: cargo build --release"; exit 1; }
NOW=$("$Q" power)
PL2_START=$(awk '$1=="PL2" {printf "%d", $2}' <<< "$NOW")
[ -n "$PL2_START" ] || { echo "could not read PL2 with qarc power"; exit 1; }
# `qarc pl2` writes 100..=190 W only, so any other start could not be restored.
[ "$PL2_START" -ge 100 ] && [ "$PL2_START" -le 190 ] || { echo "PL2 is $PL2_START W, which qarc pl2 could not put back; not starting"; exit 1; }
# PL1 of the card qarc talks to, not of another xe card.
CARD=$(awk '$1=="card" {print $2}' <<< "$NOW")
HW=$(dirname "$(echo "$CARD"/hwmon/hwmon*/power2_max)")
[ -f "$HW/power2_max" ] || { echo "no xe hwmon power2_max found for $CARD"; exit 1; }
PL1_START=$(cat "$HW/power2_max")
SAMPLES=$(mktemp)
restore() {
  local ok=restored
  "$Q" pl2 "$PL2_START" || ok='NOT RESTORED (a reboot does it)'
  echo "$PL1_START" > "$HW/power2_max" || ok='NOT RESTORED (a reboot does it)'
  rm -f "$SAMPLES"
  echo "== $ok: PL2 $PL2_START W, PL1 $((PL1_START / 1000000)) W"
}
trap restore EXIT
trap 'exit 130' INT TERM

load() {
  sudo -u "$SUDO_USER" $LOAD >/dev/null 2>&1 &
  sleep 3
  "$Q" power 30 | sed -n '/limited-by/,$p' | tee "$SAMPLES" | awk 'NR==1 || NR%6==0'
  wait
  awk 'NR>5 {w+=$2; m+=$3; n++} END {printf "   average after 2 s: %.1f W  %.0f MHz\n", w/n, m/n}' "$SAMPLES"
  echo "   end: gpu $(( $(cat "$HW/temp2_input") / 1000 )) °C  vram $(( $(cat "$HW/temp3_input") / 1000 )) °C  fan $(cat "$HW/fan1_input") rpm"
}

echo "== baseline: PL2 $PL2_START W, PL1 $((PL1_START / 1000000)) W"; load
for W in ${@:-165 175 190}; do
  sleep 5; echo; echo "== step: PL2 = $W W${KEEP_PL1:+ (PL1 left alone)}"
  "$Q" pl2 "$W" || { echo "PL2 write failed; stopping"; exit 1; }
  [ -n "${KEEP_PL1:-}" ] || echo $(( W * 1000000 )) > "$HW/power2_max"
  "$Q" power | grep -E '^PL[12]'
  load
  if [ "$(cat "$HW/temp2_input")" -ge 85000 ] || [ "$(cat "$HW/temp3_input")" -ge 90000 ]; then
    echo "temperature guard (gpu 85 °C / vram 90 °C) hit; stopping the ladder"; break
  fi
done
