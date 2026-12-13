#!/usr/bin/env bash
# Cached ESP-IDF v5.5.3 build of the MatterForge Core firmware (firmware/core).
#
#   scripts/build-core.sh <sdk> [idf.py action...]     (default action: build)
#   scripts/build-core.sh --shell [sdk]                 (interactive shell with the same mounts/env)
#
# <sdk> = <mcu>-<radio>[-debug], one of `scripts/sdk-matrix.sh --names`:
#   esp32c6-wifi        Wi-Fi station          (bench wifi + tuned + wifi_tuned levers; HTTP POST /api/ota + Matter OTA)
#   esp32c6-thread      Thread FTD             (bench tuned + thread_tuned levers; Matter OTA only)
#   esp32c6-thread-mtd  Thread MTD (end device) (thread + levers/X_ot_mtd; Matter OTA only)
#   esp32h2-thread      Thread FTD on ESP32-H2  (same chain + the H2 RAM levers below)
#   esp32h2-thread-mtd  Thread MTD on ESP32-H2  (same chain + the H2 RAM levers + smaller radio buffers)
#   <sdk>-debug         same SDK + sdkconfig.defaults.debug (CHIP progress / IDF info / OpenThread note logs)
#
# The sdkconfig is regenerated on every run from:
#   firmware/core/sdkconfig.defaults -> proven bench fragments -> firmware/core/sdkconfig.defaults.core
#   (-> firmware/core/sdkconfig.defaults.thread for the Thread SKUs: CONFIG_MF_LOGIC_HTTP_ENABLE=n)
# Per-target overrides live in `<fragment>.<mcu>` siblings, which IDF applies right after <fragment> for that target
# only: firmware/core/sdkconfig.defaults.core.esp32h2 (VM, IRAM, CHIP pool and endpoint levers for the 320 KB H2)
# and firmware/bench/levers/X_ot_mtd.defaults.esp32h2 (H2 MTD radio buffers).
# Component versions are locked per target: firmware/core/dependencies.lock.<mcu>.
#
# Env:
#   JOBS=<n>          ninja parallelism (default: all container CPUs)
#   CLEAN=1           wipe /build/core-<sdk> first (clean build, still served by ccache; volumes are kept)
#   CCACHE_RECACHE=1  compile everything for real and refresh the cache
#   IDF_IMAGE=<ref>   ESP-IDF image (default espressif/idf:v5.5.3; CI pins it by @sha256 digest)
#
# Reuses the persistent named volumes of scripts/idf-build.sh; this script never deletes the image or volumes:
#   matterforge-ccache    -> /ccache    (CCACHE_DIR)
#   matterforge-idf-cache -> /idf-cache (IDF_COMPONENT_CACHE_PATH)
#   matterforge-build     -> /build     (/build/core-<sdk> build dirs; core_managed_components subpath)
# MF_CACHE_DIR=<dir> (CI) bind-mounts <dir>/{ccache,idf-cache,build} instead, and <dir>/build/core_managed_components
# as managed_components; MF_CCACHE_MAXSIZE overrides CCACHE_MAXSIZE (default 30G).
# Outputs land in firmware/core/out/<sdk>/ (git-ignored).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
CORE=firmware/core
IMAGE="${IDF_IMAGE:-espressif/idf:v5.5.3}"
MC_SUBPATH=core_managed_components

if [[ -n "${MF_CACHE_DIR:-}" ]]; then
    # CI: plain host directories (cacheable with actions/cache) instead of the named volumes
    cache_mounts=(
        -v "$MF_CACHE_DIR/ccache":/ccache
        -v "$MF_CACHE_DIR/idf-cache":/idf-cache
        -v "$MF_CACHE_DIR/build":/build
        -v "$MF_CACHE_DIR/build/$MC_SUBPATH":"/project/$CORE/managed_components"
    )
else
    cache_mounts=(
        -v matterforge-ccache:/ccache
        -v matterforge-idf-cache:/idf-cache
        -v matterforge-build:/build
        # Keep the ~1 GB of managed components off the macOS bind mount (separate subpath from firmware/bench)
        --mount "type=volume,src=matterforge-build,dst=/project/$CORE/managed_components,volume-subpath=$MC_SUBPATH"
    )
fi

docker_args=(
    --rm
    -v "$ROOT":/project
    "${cache_mounts[@]}"
    -e IDF_COMPONENT_CACHE_PATH=/idf-cache
    -e CCACHE_DIR=/ccache
    -e IDF_CCACHE_ENABLE=1
    -e CCACHE_BASEDIR=/
    -e CCACHE_NOHASHDIR=1
    -e CCACHE_SLOPPINESS=time_macros,include_file_mtime,include_file_ctime
    -e CCACHE_MAXSIZE="${MF_CCACHE_MAXSIZE:-30G}"
    -w "/project/$CORE"
)

ensure_volumes() {
    if [[ -n "${MF_CACHE_DIR:-}" ]]; then
        mkdir -p "$MF_CACHE_DIR"/{ccache,idf-cache} "$MF_CACHE_DIR/build/$MC_SUBPATH" "$ROOT/$CORE/managed_components"
        return
    fi
    for v in matterforge-ccache matterforge-idf-cache matterforge-build; do
        docker volume inspect "$v" >/dev/null 2>&1 || docker volume create "$v" >/dev/null
    done
    # volume-subpath requires the directory to exist inside the volume
    docker run --rm --entrypoint /bin/mkdir -v matterforge-build:/build "$IMAGE" -p "/build/$MC_SUBPATH"
    mkdir -p "$ROOT/$CORE/managed_components"
}

# Prints the ';'-separated SDKCONFIG_DEFAULTS chain (paths relative to firmware/core) for an SDK name
# <mcu>-<radio>[-debug]. The chain is per radio; per-target overrides are `*.<mcu>` siblings of these fragments,
# which IDF appends by itself (e.g. sdkconfig.defaults.core.esp32h2)
defaults_for() {
    local bench=../bench sdk="$1" radio chain
    "$ROOT/scripts/sdk-matrix.sh" --check "$sdk" || return 1
    radio="${sdk#*-}"
    radio="${radio%-debug}"
    case "$radio" in
        wifi)
            chain="sdkconfig.defaults;$bench/sdkconfig.defaults.wifi;$bench/sdkconfig.defaults.tuned;$bench/sdkconfig.defaults.wifi_tuned;sdkconfig.defaults.core" ;;
        thread)
            chain="sdkconfig.defaults;$bench/sdkconfig.defaults.tuned;$bench/sdkconfig.defaults.thread_tuned;sdkconfig.defaults.core;sdkconfig.defaults.thread" ;;
        thread-mtd)
            chain="sdkconfig.defaults;$bench/sdkconfig.defaults.tuned;$bench/sdkconfig.defaults.thread_tuned;$bench/levers/X_ot_mtd.defaults;sdkconfig.defaults.core;sdkconfig.defaults.thread" ;;
        *) return 1 ;;
    esac
    [[ "$sdk" == *-debug ]] && chain="$chain;sdkconfig.defaults.debug"
    echo "$chain"
}

if [[ "${1:-}" == "--shell" ]]; then
    ensure_volumes
    sdk="${2:-esp32c6-wifi}"
    exec docker run -it "${docker_args[@]}" -e B="/build/core-$sdk" -e DEFAULTS="$(defaults_for "$sdk")" "$IMAGE" bash
fi

sdk="${1:?usage: build-core.sh <mcu>-<radio>[-debug] [idf.py action...]  (see scripts/sdk-matrix.sh --names)}"
shift
actions=("${@:-build}")
defaults="$(defaults_for "$sdk")" || { echo "unknown sdk: $sdk" >&2; exit 2; }
chip="${sdk%%-*}"

out_rel="$CORE/out/$sdk"
ensure_volumes
mkdir -p "$ROOT/$out_rel"
echo ">> sdk=$sdk build=/build/core-$sdk defaults=$defaults"

t0=$(date +%s)
docker run "${docker_args[@]}" \
    -e B="/build/core-$sdk" -e OUT="/project/$out_rel" -e SDK="$sdk" -e CHIP="$chip" \
    -e DEFAULTS="$defaults" -e JOBS="${JOBS:-}" -e CLEAN="${CLEAN:-}" ${CCACHE_RECACHE:+-e CCACHE_RECACHE=1} \
    "$IMAGE" bash -c '
set -euo pipefail
[[ -n "$CLEAN" ]] && rm -rf "$B"
mkdir -p "$B"
# Always regenerate sdkconfig from the defaults chain so every run is reproducible
rm -f "$B/sdkconfig"
ccache -z >/dev/null
t0=$(date +%s)
idf.py -B "$B" -D IDF_TARGET="$CHIP" -D SDKCONFIG="$B/sdkconfig" -D SDKCONFIG_DEFAULTS="$DEFAULTS" \
    ${JOBS:+-j "$JOBS"} '"${actions[*]}"'
t1=$(date +%s)

bin="$B/matterforge_core.bin"
[[ -f "$bin" ]] || { echo "no $bin (action was not a build?)"; exit 0; }
cp "$bin" "$B/matterforge_core.elf" "$B/matterforge_core.map" "$B/sdkconfig" "$OUT/"
cp "$B/bootloader/bootloader.bin" "$B/partition_table/partition-table.bin" "$B/ota_data_initial.bin" "$OUT/"
idf.py -B "$B" size >"$OUT/size.txt"
idf.py -B "$B" size-components >"$OUT/size-components.txt"
idf.py -B "$B" size --format json2 --output-file "$OUT/size.json" >/dev/null
ccache --print-stats >"$OUT/ccache-stats.txt"
ccache -s >"$OUT/ccache-summary.txt"

bin_bytes=$(stat -c %s "$bin")
slot_bytes=$((0x1E0000))
hits=$(awk "\$1==\"direct_cache_hit\"||\$1==\"preprocessed_cache_hit\"{s+=\$2} END{print s+0}" "$OUT/ccache-stats.txt")
miss=$(awk "\$1==\"cache_miss\"{print \$2}" "$OUT/ccache-stats.txt")
rate=$(awk -v h="$hits" -v m="$miss" "BEGIN{ if (h+m) printf \"%.1f\", 100*h/(h+m); else print \"n/a\" }")
{
    echo "sdk=$SDK"
    echo "build_dir=$B"
    echo "sdkconfig_defaults=$DEFAULTS"
    echo "bin_bytes=$bin_bytes"
    echo "bin_kib=$(awk -v b="$bin_bytes" "BEGIN{printf \"%.1f\", b/1024}")"
    echo "ota_slot_bytes=$slot_bytes"
    echo "ota_slot_headroom_bytes=$((slot_bytes - bin_bytes))"
    echo "build_seconds=$((t1 - t0))"
    echo "ccache_hits=$hits ccache_misses=$miss ccache_hit_rate=$rate%"
} >"$OUT/summary.txt"
cat "$OUT/size.txt"
echo "---- ccache -s (this run) ----"
cat "$OUT/ccache-summary.txt"
echo "---- summary ----"
cat "$OUT/summary.txt"
if (( bin_bytes > slot_bytes )); then
    echo "ERROR: $bin_bytes B image does not fit the $slot_bytes B ota_0 slot" >&2
    exit 1
fi
'
t1=$(date +%s)
echo "wall_seconds=$((t1 - t0))" | tee -a "$ROOT/$out_rel/summary.txt"
