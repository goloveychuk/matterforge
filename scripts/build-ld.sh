#!/usr/bin/env bash
# The linker of server builds: GNU ld 2.43.1 for riscv32-esp-elf, the same source as ld.wasm (scripts/build-wasm-tools.sh).
# The one of ESP-IDF needs glibc, so it does not start in Home Assistant's container.
#
#   scripts/build-ld.sh [aarch64-linux] [x86_64-linux] [aarch64-macos] [x86_64-macos]     # default: both for Linux
#
# Writes dist/ld/ld-<target> (static on Linux) and dist/ld/LICENSE-BINUTILS.txt, which has to go with it: GNU ld is GPLv3.
# To use one on this computer, copy it to ~/.matterforge/bin/riscv32-esp-elf-ld.
#
# Zig compiles for all of them in one container. The cache is a Docker volume, or a directory in $MF_CACHE_DIR.
set -euo pipefail
cd "$(dirname "$0")/.."

TAG=esp-2.43.1_20251107
REPO=https://github.com/espressif/binutils-gdb
SHA256=4526e900e217193821e2e3e80031006bc15543b0ef82d693c32d56d9ef59bb49

[ $# -gt 0 ] || set -- aarch64-linux x86_64-linux
for target in "$@"; do
    case "$target" in
        aarch64-linux | x86_64-linux | aarch64-macos | x86_64-macos) ;;
        *) echo "unknown target $target" >&2; exit 2 ;;
    esac
done
mkdir -p dist/ld
cache=matterforge-ld-cache
if [ -n "${MF_CACHE_DIR:-}" ]; then
    cache=$MF_CACHE_DIR/ld
    mkdir -p "$cache"
fi

docker run --rm -i -v "$PWD/dist/ld":/out -v "$cache":/cache -e TAG=$TAG -e REPO=$REPO -e SHA256=$SHA256 \
    "${ALPINE_IMAGE:-alpine:3.25}" sh -s "$@" <<'SH'
set -eu
apk add --no-cache zig gcc musl-dev make bison flex m4 curl file perl bash >/dev/null
src=/cache/src-$TAG
if [ ! -f "$src/.extracted" ]; then
    curl -fsSL "$REPO/archive/refs/tags/$TAG.tar.gz" -o /cache/src.tar.gz
    echo "$SHA256  /cache/src.tar.gz" | sha256sum -c -
    rm -rf "$src"
    mkdir -p "$src"
    tar -xzf /cache/src.tar.gz -C "$src" --strip-components=1
    rm /cache/src.tar.gz
    touch "$src/.extracted"
fi
export ZIG_GLOBAL_CACHE_DIR=/cache/zig
for target in "$@"; do
    arch=${target%-*}
    case "$target" in
        *-linux) zig=$arch-linux-musl host=$arch-linux-musl static=-static cflags= ;;
        *-macos) zig=$arch-macos.12.0 host=$arch-apple-darwin21 static= cflags=-Dfdopen=fdopen ;; # the old zlib in there takes it for Mac OS 9
    esac
    build=/cache/build-$TAG-$target
    if [ ! -x "$build/ld/ld-new" ]; then
        rm -rf "$build"
        mkdir -p "$build/tools"
        # libtool and configure want commands without arguments
        printf '#!/bin/sh\nexec zig cc -target %s "$@"\n' "$zig" >"$build/tools/cc"
        printf '#!/bin/sh\nexec zig c++ -target %s "$@"\n' "$zig" >"$build/tools/c++"
        printf '#!/bin/sh\nexec zig ar "$@"\n' >"$build/tools/ar"
        printf '#!/bin/sh\nexec zig ranlib "$@"\n' >"$build/tools/ranlib"
        chmod +x "$build"/tools/*
        cd "$build"
        t=$build/tools
        CC=$t/cc CXX=$t/c++ AR=$t/ar RANLIB=$t/ranlib CC_FOR_BUILD=gcc \
            CFLAGS="-O2 -g0 -fno-sanitize=undefined $cflags" CXXFLAGS="-O2 -g0 -fno-sanitize=undefined" LDFLAGS="-s $static" \
            "$src/configure" --build="$(gcc -dumpmachine)" --host="$host" --target=riscv32-esp-elf \
            --disable-nls --disable-gdb --disable-gas --disable-binutils --disable-plugins --disable-lto --disable-shared \
            --without-zlib --without-zstd --disable-gdbserver --disable-sim --disable-gprof --disable-gprofng \
            --disable-readline --disable-libdecnumber --disable-werror >configure.log 2>&1 || {
            tail -40 configure.log
            exit 1
        }
        make -j"$(nproc)" MAKEINFO=true all-ld >make.log 2>&1 || {
            grep -n -i -A6 "error" make.log | tail -60
            exit 1
        }
    fi
    install -m 755 "$build/ld/ld-new" "/out/ld-$target"
    file "/out/ld-$target"
done
{
    cat <<EOF
GNU ld 2.43.1 (riscv32-esp-elf), which MatterForge runs as a separate program to link firmware.

Source:      $REPO/tree/$TAG
             ($REPO/archive/refs/tags/$TAG.tar.gz, sha256 $SHA256, unmodified)
Build:       scripts/build-ld.sh of https://github.com/goloveychuk/matterforge

GNU ld is free software, licensed under the GNU General Public License version 3 or later, which follows.

EOF
    cat "$src/COPYING3"
} >/out/LICENSE-BINUTILS.txt
SH
