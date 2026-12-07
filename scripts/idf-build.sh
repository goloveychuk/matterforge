#!/usr/bin/env bash
# Cached ESP-IDF v5.5.3 build wrapper for firmware/bench.
#
#   scripts/idf-build.sh <spec> [idf.py action...]      (default action: build)
#   scripts/idf-build.sh --shell                         (interactive shell with the same mounts/env)
#
# <spec> = <profile>[+fragment...]
#   profiles : wifi-default | wifi-tuned | thread-tuned
#   fragment : "+x" appends sdkconfig.defaults.x (or levers/x.defaults), e.g. +mqjs, +12clusters
#   example  : scripts/idf-build.sh wifi-tuned+mqjs+12clusters
#
# Env:
#   BUILD_NAME=<name>  build directory under /build (default: <profile>, shared by all fragment variants
#                      of a profile so toggling +mqjs is an incremental rebuild)
#   BENCH_LTO=1        experimental whole-program -flto (separate "<name>-lto" build directory)
#   BENCH_LTO=matter   -flto only for esp_matter + main ("<name>-lto-matter")
#   OUT_NAME=<name>    output directory under firmware/bench/out (default: <spec>)
#   JOBS=<n>           ninja parallelism (default: all container CPUs)
#   CCACHE_RECACHE=1   compile everything for real (measures a cold build) and refresh the cache
#
# Caches live in persistent named volumes and are never deleted by this script:
#   matterforge-ccache    -> /ccache    (CCACHE_DIR)
#   matterforge-idf-cache -> /idf-cache (IDF_COMPONENT_CACHE_PATH)
#   matterforge-build     -> /build     (build dirs + managed_components, container-local ext4)
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BENCH=firmware/bench
IMAGE=espressif/idf:v5.5.3

docker_args=(
    --rm
    -v "$ROOT":/project
    -v matterforge-ccache:/ccache
    -v matterforge-idf-cache:/idf-cache
    -v matterforge-build:/build
    # Keep the ~1 GB of managed components off the macOS bind mount
    --mount "type=volume,src=matterforge-build,dst=/project/$BENCH/managed_components,volume-subpath=managed_components"
    -e IDF_COMPONENT_CACHE_PATH=/idf-cache
    -e CCACHE_DIR=/ccache
    -e IDF_CCACHE_ENABLE=1
    -e CCACHE_BASEDIR=/
    -e CCACHE_NOHASHDIR=1
    -e CCACHE_SLOPPINESS=time_macros,include_file_mtime,include_file_ctime
    -e CCACHE_MAXSIZE=30G
    -w "/project/$BENCH"
)

ensure_volumes() {
    for v in matterforge-ccache matterforge-idf-cache matterforge-build; do
        docker volume inspect "$v" >/dev/null 2>&1 || docker volume create "$v" >/dev/null
    done
    # volume-subpath requires the directory to exist inside the volume
    docker run --rm --entrypoint /bin/mkdir -v matterforge-build:/build "$IMAGE" -p /build/managed_components
    mkdir -p "$ROOT/$BENCH/managed_components"
}

if [[ "${1:-}" == "--shell" ]]; then
    ensure_volumes
    exec docker run -it "${docker_args[@]}" "$IMAGE" bash
fi

spec="${1:?usage: idf-build.sh <profile>[+fragment...] [idf.py action...]}"
shift
actions=("${@:-build}")

IFS='+' read -r -a parts <<<"$spec"
profile="${parts[0]}"
case "$profile" in
    wifi-default) defaults=(sdkconfig.defaults sdkconfig.defaults.wifi) ;;
    wifi-tuned)   defaults=(sdkconfig.defaults sdkconfig.defaults.wifi sdkconfig.defaults.tuned sdkconfig.defaults.wifi_tuned) ;;
    thread-tuned) defaults=(sdkconfig.defaults sdkconfig.defaults.tuned sdkconfig.defaults.thread_tuned) ;;
    *) echo "unknown profile: $profile" >&2; exit 2 ;;
esac
for frag in ${parts[@]:1}; do
    if [[ -f "$ROOT/$BENCH/sdkconfig.defaults.$frag" ]]; then
        defaults+=("sdkconfig.defaults.$frag")
    elif [[ -f "$ROOT/$BENCH/levers/$frag.defaults" ]]; then
        defaults+=("levers/$frag.defaults")
    else
        echo "unknown fragment: $frag" >&2; exit 2
    fi
done

build_name="${BUILD_NAME:-$profile}"
lto_env=()
lto_suffix=""
if [[ -n "${BENCH_LTO:-}" ]]; then
    lto_suffix="-lto"
    [[ "$BENCH_LTO" != 1 ]] && lto_suffix="-lto-$BENCH_LTO"
    build_name="$build_name$lto_suffix"
    lto_env=(-e BENCH_LTO="$BENCH_LTO")
fi
out_rel="$BENCH/out/${OUT_NAME:-$spec$lto_suffix}"
defaults_list="$(IFS=';'; echo "${defaults[*]}")"

ensure_volumes
mkdir -p "$ROOT/$out_rel"
echo ">> spec=$spec build=/build/$build_name defaults=$defaults_list"

t0=$(date +%s)
docker run "${docker_args[@]}" ${lto_env[@]+"${lto_env[@]}"} \
    -e B="/build/$build_name" -e OUT="/project/$out_rel" -e SPEC="$spec" \
    -e DEFAULTS="$defaults_list" -e JOBS="${JOBS:-}" ${CCACHE_RECACHE:+-e CCACHE_RECACHE=1} \
    "$IMAGE" bash -c '
set -euo pipefail
mkdir -p "$B"
# Always regenerate sdkconfig from the defaults chain so every run is reproducible
rm -f "$B/sdkconfig"
ccache -z >/dev/null
t0=$(date +%s)
idf.py -B "$B" -D IDF_TARGET=esp32c6 -D SDKCONFIG="$B/sdkconfig" -D SDKCONFIG_DEFAULTS="$DEFAULTS" \
    ${JOBS:+-j "$JOBS"} '"${actions[*]}"'
t1=$(date +%s)

map=$(ls "$B"/*.map)
elf=${map%.map}.elf
bin=${map%.map}.bin
cp "$bin" "$elf" "$map" "$B/sdkconfig" "$OUT/"
cp "$B/bootloader/bootloader.bin" "$B/partition_table/partition-table.bin" "$OUT/" 2>/dev/null || true
idf.py -B "$B" size >"$OUT/size.txt"
idf.py -B "$B" size-components >"$OUT/size-components.txt"
idf.py -B "$B" size-files >"$OUT/size-files.txt"
idf.py -B "$B" size --format json2 --output-file "$OUT/size.json" >/dev/null
idf.py -B "$B" size-components --format json2 --output-file "$OUT/size-components.json" >/dev/null
ccache --print-stats >"$OUT/ccache-stats.txt"
ccache -s >"$OUT/ccache-summary.txt"

bin_bytes=$(stat -c %s "$bin")
hits=$(awk "\$1==\"direct_cache_hit\"||\$1==\"preprocessed_cache_hit\"{s+=\$2} END{print s+0}" "$OUT/ccache-stats.txt")
miss=$(awk "\$1==\"cache_miss\"{print \$2}" "$OUT/ccache-stats.txt")
rate=$(awk -v h="$hits" -v m="$miss" "BEGIN{ if (h+m) printf \"%.1f\", 100*h/(h+m); else print \"n/a\" }")
{
    echo "spec=$SPEC"
    echo "build_dir=$B"
    echo "sdkconfig_defaults=$DEFAULTS"
    echo "bin_bytes=$bin_bytes"
    echo "bin_kib=$(awk -v b="$bin_bytes" "BEGIN{printf \"%.1f\", b/1024}")"
    echo "build_seconds=$((t1 - t0))"
    echo "ccache_hits=$hits ccache_misses=$miss ccache_hit_rate=$rate%"
} >"$OUT/summary.txt"
cat "$OUT/size.txt"
echo "---- ccache -s (this run) ----"
cat "$OUT/ccache-summary.txt"
echo "---- summary ----"
cat "$OUT/summary.txt"
'
t1=$(date +%s)
echo "wall_seconds=$((t1 - t0))" | tee -a "$ROOT/$out_rel/summary.txt"
