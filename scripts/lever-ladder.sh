#!/usr/bin/env bash
# Cumulative size-lever ladder on top of a profile (default: wifi-default), one cached build per step.
#   scripts/lever-ladder.sh [profile] [lever...]
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
profile="${1:-wifi-default}"
shift || true
levers=("$@")
if [[ ${#levers[@]} -eq 0 ]]; then
    levers=(L1_os L2_espressif_clusters L3_noshell L4_min_clusters L5_chiplog_error L6_idflog_warn
            L7_silent_asserts L8_misc_strings L9_nimble_trim L10_wifi_trim)
fi
mkdir -p "$ROOT/firmware/bench/out/logs"
spec="$profile"
"$ROOT/scripts/idf-build.sh" "$spec" >"$ROOT/firmware/bench/out/logs/ladder-$spec.log" 2>&1
for lever in "${levers[@]}"; do
    spec="$spec+$lever"
    echo ">> $spec"
    "$ROOT/scripts/idf-build.sh" "$spec" >"$ROOT/firmware/bench/out/logs/ladder-$spec.log" 2>&1 || {
        echo "FAILED: $spec (see out/logs/ladder-$spec.log)"; exit 1; }
    grep -E '^(bin_bytes|build_seconds|ccache_hits)' "$ROOT/firmware/bench/out/$spec/summary.txt" | tr '\n' ' '; echo
done
