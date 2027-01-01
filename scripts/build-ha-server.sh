#!/usr/bin/env bash
# Static Linux builds of `matterforge`, which run in every Home Assistant container: <out>/matterforge-<arch>
#
#   scripts/build-ha-server.sh <out> [aarch64] [x86_64]      # default: both
#
# Zig compiles and links for the other architecture: under emulation, the linker crashes. Caches are Docker volumes, or
# directories in $MF_CACHE_DIR.
set -euo pipefail
cd "$(dirname "$0")/.."

out="${1:?usage: build-ha-server.sh <out> [aarch64] [x86_64]}"
shift
[ $# -gt 0 ] || set -- aarch64 x86_64
for arch in "$@"; do
    case "$arch" in
        aarch64 | x86_64) ;;
        *) echo "unknown architecture $arch" >&2; exit 1 ;;
    esac
done
mkdir -p "$out"
out="$(cd "$out" && pwd)"

target=matterforge-ha-target cargo=matterforge-ha-cargo
if [ -n "${MF_CACHE_DIR:-}" ]; then
    target=$MF_CACHE_DIR/ha/target cargo=$MF_CACHE_DIR/ha/cargo
    mkdir -p "$target" "$cargo"
fi
docker run --rm \
    -v "$PWD":/src:ro -v "$out":/out -v "$target":/target -v "$cargo":/usr/local/cargo/registry \
    -w /src "${RUST_IMAGE:-rust:1-alpine}" sh -ec '
        apk add --no-cache musl-dev gcc g++ make clang-dev linux-headers perl zig >/dev/null
        export PATH=/target/tools/bin:$PATH
        command -v cargo-zigbuild >/dev/null || cargo install -q --locked --root /target/tools cargo-zigbuild
        for arch in "$@"; do
            target=$arch-unknown-linux-musl
            rustup -q target add "$target"
            cargo zigbuild --release --locked -p mf-cli --target "$target" --target-dir /target
            install -m 755 "/target/$target/release/matterforge" "/out/matterforge-$arch"
        done' sh "$@"
