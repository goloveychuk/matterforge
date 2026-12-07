#!/usr/bin/env bash
# Full ESP32-C6 benchmark matrix (each build reuses ccache + the per-profile build dir).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
specs=(
    wifi-default wifi-default+mqjs
    wifi-tuned wifi-tuned+mqjs wifi-tuned+mqjs+12clusters
    thread-tuned thread-tuned+mqjs thread-tuned+mqjs+12clusters
)
[[ $# -gt 0 ]] && specs=("$@")
mkdir -p "$ROOT/firmware/bench/out/logs"
for spec in "${specs[@]}"; do
    echo ">> $spec"
    "$ROOT/scripts/idf-build.sh" "$spec" >"$ROOT/firmware/bench/out/logs/$spec.log" 2>&1 || {
        echo "FAILED: $spec (see firmware/bench/out/logs/$spec.log)"; exit 1; }
    grep -E '^(bin_bytes|build_seconds|ccache_hits|wall_seconds)' "$ROOT/firmware/bench/out/$spec/summary.txt" | tr '\n' ' '; echo
done
"$ROOT/scripts/report.py" table "${specs[@]}"
