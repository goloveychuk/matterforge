#!/usr/bin/env bash
# The published link-only Core SDKs: one per valid MCU × radio × debug combination, named <mcu>-<radio>[-debug].
#
#   scripts/sdk-matrix.sh            prints "<mcu> <radio> <debug>" rows
#   scripts/sdk-matrix.sh --names    prints the SDK names (esp32c6-wifi, ..., esp32c6-thread-mtd-debug)
#   scripts/sdk-matrix.sh --check <sdk>   exits 1 unless <sdk> is in the matrix
#
# Radio support depends on the chip (an esp32c3 would be wifi only, an esp32h2 thread only), so only valid
# combinations are listed. The Core config is ESP32-C6 specific (CONFIG_IDF_TARGET, bench fragments, flash header),
# so esp32c6 is the only MCU for now. debug=1 appends firmware/core/sdkconfig.defaults.debug (verbose logs).
set -euo pipefail

MATRIX='
# mcu    radio       debug
esp32c6  wifi        0
esp32c6  thread      0
esp32c6  thread-mtd  0
esp32c6  wifi        1
esp32c6  thread      1
esp32c6  thread-mtd  1
'

rows() { sed -e 's/#.*//' -e '/^[[:space:]]*$/d' <<<"$MATRIX" | awk '{print $1, $2, $3}'; }
names() { rows | awk '{print $1 "-" $2 ($3 == "1" ? "-debug" : "")}'; }

case "${1:-}" in
    "") rows ;;
    --names) names ;;
    --check) names | grep -qx -- "${2:?usage: sdk-matrix.sh --check <sdk>}" ;;
    *) echo "usage: $0 [--names | --check <sdk>]" >&2; exit 2 ;;
esac
