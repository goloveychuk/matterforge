#!/usr/bin/env bash
# Builds the in-browser MatterForge toolchain with Emscripten (Docker `emscripten/emsdk`):
#
#   scripts/build-wasm-tools.sh [all|ld|mquickjs]        (default: all)
#
#   ld        GNU ld 2.43.1 for riscv32-esp-elf from espressif/binutils-gdb tag esp-2.43.1_20251107 (the exact
#             linker of espressif/idf:v5.5.3) -> packages/web/public/wasm/ld.{wasm,mjs}  (ES6 factory `createLd`,
#             MEMFS + callMain: `ld @link.rsp -o /out.elf` runs the SDK link-time cluster treeshaking in the browser)
#   mquickjs  bellard/mquickjs 32-bit bytecode compiler (firmware/bench/components/mquickjs/upstream + the canonical
#             shared/mquickjs/generated/mf_stdlib_32.h ROM table)
#             -> packages/web/public/wasm/mquickjs.{wasm,mjs}  (ES6 factory `createMqjs`, `_mf_mqjs_compile_32`)
#
# Everything heavy lives in the persistent Docker volume `matterforge-emsdk-cache` (never deleted here):
#   /cache/em            Emscripten system-library cache (EM_CACHE)
#   /cache/apt           bison/flex/m4 .debs (only needed when ld has to be (re)configured)
#   /cache/binutils      source tarball + out-of-tree build dir keyed by tag + configure flags
# so a rebuild with nothing changed only relinks (seconds). The repo is mounted read-only; only
# packages/web/public/wasm/ is written.
#
# Env: EMSDK_IMAGE (default emscripten/emsdk:latest), JOBS (default: container nproc), FORCE_LD_REBUILD=1,
#      MF_CACHE_DIR=<dir> (CI: bind-mount <dir>/emsdk as /cache instead of the named volume).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
IMAGE="${EMSDK_IMAGE:-emscripten/emsdk:latest}"
VOLUME=matterforge-emsdk-cache
[[ -n "${MF_CACHE_DIR:-}" ]] && VOLUME="$MF_CACHE_DIR/emsdk"
BINUTILS_REPO=https://github.com/espressif/binutils-gdb
BINUTILS_TAG=esp-2.43.1_20251107
OUT="$ROOT/packages/web/public/wasm"

what="${1:-all}"
case "$what" in
    all | ld | mquickjs) ;;
    *) echo "usage: $0 [all|ld|mquickjs]" >&2; exit 2 ;;
esac

command -v docker >/dev/null || { echo "docker is required" >&2; exit 1; }
mkdir -p "$OUT"
if [[ -n "${MF_CACHE_DIR:-}" ]]; then
    mkdir -p "$VOLUME"
else
    docker volume inspect "$VOLUME" >/dev/null 2>&1 || docker volume create "$VOLUME" >/dev/null
fi

run_emsdk() {
    docker run --rm -i \
        -v "$ROOT":/project:ro \
        -v "$OUT":/out \
        -v "$VOLUME":/cache \
        -e MF_EM_CACHE=/cache/em \
        -e JOBS="${JOBS:-}" \
        -e FORCE_LD_REBUILD="${FORCE_LD_REBUILD:-}" \
        -e BINUTILS_REPO="$BINUTILS_REPO" \
        -e BINUTILS_TAG="$BINUTILS_TAG" \
        -w /cache \
        "$IMAGE" bash -s
}

build_mquickjs() {
    echo ">> mquickjs.wasm (emcc $(docker run --rm "$IMAGE" emcc --version | head -1 | sed 's/.*) //'))"
    run_emsdk <<'SH'
set -euo pipefail
export EM_CACHE="$MF_EM_CACHE" # the image entrypoint (emsdk_env.sh) clears EM_CACHE
up=/project/firmware/bench/components/mquickjs/upstream
gen=/project/shared/mquickjs/generated
src=/project/packages/web/wasm-src
emcc -Oz -flto -fwasm-exceptions -sSUPPORT_LONGJMP=wasm \
    -D_GNU_SOURCE -fno-math-errno -fno-trapping-math -w \
    -I"$src/include" -I"$up" -I"$gen" \
    "$src/mqjs_wasm_compile.c" "$up/mquickjs.c" "$up/dtoa.c" "$up/libm.c" "$up/cutils.c" \
    -sMODULARIZE=1 -sEXPORT_ES6=1 -sEXPORT_NAME=createMqjs \
    -sEXPORTED_FUNCTIONS=_mf_mqjs_compile_32,_mf_mqjs_compile_32_named,_mf_mqjs_run_32,_malloc,_free \
    -sEXPORTED_RUNTIME_METHODS=HEAPU8,HEAPU16,HEAPU32,stringToUTF8,lengthBytesUTF8,UTF8ToString \
    -sALLOW_MEMORY_GROWTH=1 -sINITIAL_MEMORY=16MB -sSTACK_SIZE=1MB \
    -sFILESYSTEM=0 -sENVIRONMENT=web,worker,node \
    -o /out/mquickjs.mjs
ls -l /out/mquickjs.wasm /out/mquickjs.mjs
SH
}

build_ld() {
    echo ">> riscv32-esp-elf-ld.wasm from $BINUTILS_REPO @ $BINUTILS_TAG"
    run_emsdk <<'SH'
set -euo pipefail
export EM_CACHE="$MF_EM_CACHE" # the image entrypoint (emsdk_env.sh) clears EM_CACHE
jobs="${JOBS:-$(nproc)}"
base=/cache/binutils
mkdir -p "$base" /cache/apt/archives/partial

src="$base/src-$BINUTILS_TAG"
if [[ ! -f "$src/.extracted" ]]; then
    echo "   fetching $BINUTILS_TAG source"
    rm -rf "$src" && mkdir -p "$src"
    curl -fsSL "$BINUTILS_REPO/archive/refs/tags/$BINUTILS_TAG.tar.gz" -o "$base/$BINUTILS_TAG.tar.gz.part"
    mv "$base/$BINUTILS_TAG.tar.gz.part" "$base/$BINUTILS_TAG.tar.gz"
    tar -xzf "$base/$BINUTILS_TAG.tar.gz" -C "$src" --strip-components=1
    touch "$src/.extracted"
fi

configure_flags="--target=riscv32-esp-elf --host=i686-pc-linux-gnu --disable-nls --disable-gdb --disable-gas \
--disable-binutils --disable-plugins --disable-lto --without-zlib --without-zstd \
--disable-gdbserver --disable-sim --disable-gprof --disable-gprofng --disable-readline --disable-libdecnumber \
--disable-werror"
cflags="-Oz -DHAVE_PSIGNAL=1"
key=$(printf '%s|%s|%s' "$configure_flags" "$cflags" "$(emcc --version | head -1)" | sha256sum | cut -c1-12)
build="$base/build-$BINUTILS_TAG-$key"
[[ -n "${FORCE_LD_REBUILD:-}" ]] && rm -rf "$build"

if [[ ! -f "$build/ld/ld-new.wasm" ]]; then
    # The tag tarball has no pre-generated ldgram.c/ldlex.c: bison + flex (+ m4) are build-time only.
    if ! command -v bison >/dev/null || ! command -v flex >/dev/null; then
        echo "   installing bison flex m4 (debs cached in /cache/apt)"
        apt-get -o Dir::Cache::Archives=/cache/apt/archives update -qq >/dev/null
        DEBIAN_FRONTEND=noninteractive apt-get -o Dir::Cache::Archives=/cache/apt/archives \
            install -y -qq --no-install-recommends bison flex m4 >/dev/null
    fi
    mkdir -p "$build"
    cd "$build"
    if [[ ! -f config.status ]]; then
        echo "   configuring ($build)"
        # shellcheck disable=SC2086
        CFLAGS="$cflags" CXXFLAGS="$cflags" emconfigure "$src/configure" $configure_flags >configure.log 2>&1 \
            || { tail -40 configure.log; exit 1; }
    fi
    echo "   make -j$jobs all-ld"
    t0=$(date +%s)
    AR=emar RANLIB=emranlib CC=emcc CFLAGS="$cflags" emmake make -j"$jobs" MAKEINFO=true all-ld >make.log 2>&1 \
        || { grep -n -B2 -A8 -i "error" make.log | tail -60; exit 1; }
    echo "   compiled in $(( $(date +%s) - t0 )) s"
fi

# Relink ld-new as an ES6 module: replay libtool's final link command (objects + libbfd/libctf/libsframe/
# libiberty in the right order) with our output flags.
cd "$build/ld"
rm -f ld-new ld-new.wasm
emmake make MAKEINFO=true ld-new V=1 >relink.log 2>&1 || { tail -30 relink.log; exit 1; }
link_cmd=$(sed -n 's/^libtool: link: \([^ ]*emcc .* -o ld-new .*\)$/\1/p' relink.log | tail -1)
[[ -n "$link_cmd" ]] || link_cmd=$( (grep -E '^[^ ]*emcc .* -o ld-new ' relink.log || true) | tail -1)
[[ -n "$link_cmd" ]] || { echo "could not find the ld-new link command in relink.log" >&2; tail -20 relink.log; exit 1; }
link_cmd="${link_cmd/ -o ld-new / -o /out/ld.mjs }"
eval "$link_cmd" -Oz \
    -sMODULARIZE=1 -sEXPORT_ES6=1 -sEXPORT_NAME=createLd -sINVOKE_RUN=0 -sEXIT_RUNTIME=0 \
    -sFORCE_FILESYSTEM=1 -sEXPORTED_RUNTIME_METHODS=FS,callMain \
    -sALLOW_MEMORY_GROWTH=1 -sMAXIMUM_MEMORY=2GB -sSTACK_SIZE=8MB -sENVIRONMENT=web,worker,node

{
cat <<EOF
ld.wasm / ld.mjs — GNU ld (riscv32-esp-elf), compiled to WebAssembly with Emscripten.

Source:      $BINUTILS_REPO/tree/$BINUTILS_TAG
             ($BINUTILS_REPO/archive/refs/tags/$BINUTILS_TAG.tar.gz, unmodified)
Version:     GNU ld 2.43.1 (crosstool-NG esp-14.2.0_20251107 toolchain of espressif/idf:v5.5.3)
Build:       scripts/build-wasm-tools.sh ld  (configure: --target=riscv32-esp-elf --host=i686-pc-linux-gnu
             --disable-nls --disable-gdb --disable-gas --disable-binutils --disable-plugins --disable-lto
             --without-zlib --without-zstd; CFLAGS="-Oz -DHAVE_PSIGNAL=1"; emmake make all-ld)

GNU ld is free software, licensed under the GNU General Public License version 3 or later (COPYING3 of the
source tree, reproduced below). The complete corresponding source code is available at the link above; the
build script that produced these files is part of the MatterForge repository. ld.wasm runs as a separate
program (invoked with command-line arguments inside a Web Worker) and is not linked into MatterForge code.

==============================================================================================================
COPYING3
==============================================================================================================

EOF
cat "$src/COPYING3"
} >/out/LICENSE-BINUTILS.txt
ls -l /out/ld.wasm /out/ld.mjs
SH
}

case "$what" in
    mquickjs) build_mquickjs ;;
    ld) build_ld ;;
    all) build_mquickjs; build_ld ;;
esac

printf '*.wasm\n*.mjs\n' >"$OUT/.gitignore"

echo ">> outputs ($OUT)"
for f in "$OUT"/*.wasm "$OUT"/*.mjs; do
    [[ -f "$f" ]] || continue
    printf '   %-16s %9d bytes raw  %8d bytes gzip -9\n' "$(basename "$f")" "$(wc -c <"$f")" "$(gzip -9c "$f" | wc -c)"
done
