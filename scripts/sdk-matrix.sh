#!/usr/bin/env bash
# The published link-only Core SDKs: one per valid MCU × radio × debug combination, named <mcu>-<radio>[-debug].
#
#   scripts/sdk-matrix.sh            prints "<mcu> <radio> <debug>" rows
#   scripts/sdk-matrix.sh --names    prints the SDK names (esp32c6-wifi, ..., esp32c6-thread-mtd-debug)
#   scripts/sdk-matrix.sh --json     one-line GitHub Actions matrix: {"include":[{"sdk":…,"mcu":…,"radio":…,"debug":0},…]}
#   scripts/sdk-matrix.sh --check <sdk>   exits 1 unless <sdk> is in the matrix
#
# Radio support depends on the chip (esp32c6: wifi + thread; esp32h2: thread only; an esp32c3 would be wifi only), so
# only valid combinations are listed. The defaults chain is per radio (scripts/build-core.sh); per-target overrides
# live in `*.<mcu>` sibling fragments that IDF applies right after the fragment they extend (the ESP32-H2 RAM levers:
# firmware/core/sdkconfig.defaults.core.esp32h2, firmware/core/sdkconfig.defaults.thread_mtd.esp32h2).
# debug=1 appends firmware/core/sdkconfig.defaults.debug (verbose logs).
# packages/web/src/targets.ts lists the same SDKs in the same order (CI checks it).
set -euo pipefail

MATRIX='
# mcu    radio       debug
esp32c6  wifi        0
esp32c6  thread      0
esp32c6  thread-mtd  0
esp32c6  wifi        1
esp32c6  thread      1
esp32c6  thread-mtd  1
esp32h2  thread      0
esp32h2  thread-mtd  0
esp32h2  thread      1
esp32h2  thread-mtd  1
'

rows() { sed -e 's/#.*//' -e '/^[[:space:]]*$/d' <<<"$MATRIX" | awk '{print $1, $2, $3}'; }
names() { rows | awk '{print $1 "-" $2 ($3 == "1" ? "-debug" : "")}'; }
json() {
    rows | awk '{
        printf "%s{\"sdk\":\"%s-%s%s\",\"mcu\":\"%s\",\"radio\":\"%s\",\"debug\":%d}",
            (NR > 1 ? "," : "{\"include\":["), $1, $2, ($3 == "1" ? "-debug" : ""), $1, $2, $3
    } END { print "]}" }'
}

case "${1:-}" in
    "") rows ;;
    --names) names ;;
    --json) json ;;
    --check) names | grep -qx -- "${2:?usage: sdk-matrix.sh --check <sdk>}" ;;
    *) echo "usage: $0 [--names | --json | --check <sdk>]" >&2; exit 2 ;;
esac
