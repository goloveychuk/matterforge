#!/usr/bin/env bash
# The Home Assistant integration as the Marketplace installs it: dist/ha/matterforge.zip
#
#   scripts/package-ha.sh [aarch64] [x86_64]      # builds these servers in Docker (default: both)
#   MF_HA_BIN=<dir> scripts/package-ha.sh         # takes matterforge-<arch> from there instead
#   MF_VERSION=1.2.3 scripts/package-ha.sh        # the version of the release, for manifest.json
#
# The web IDE comes without the firmware SDKs, which are 150 MB: it gets them from the public site.
set -euo pipefail
cd "$(dirname "$0")/.."

RUST_IMAGE="${RUST_IMAGE:-rust:1-alpine}"
out=dist/ha
stage=$out/matterforge
rm -rf "$stage" "$out/matterforge.zip"
mkdir -p "$stage/bin"

arches=("$@")
[ ${#arches[@]} -gt 0 ] || arches=(aarch64 x86_64)
for arch in "${arches[@]}"; do
    case "$arch" in
        aarch64 | x86_64) ;;
        *) echo "unknown architecture $arch" >&2; exit 1 ;;
    esac
    if [ -n "${MF_HA_BIN:-}" ]; then
        cp "$MF_HA_BIN/matterforge-$arch" "$stage/bin/"
    fi
done
if [ -z "${MF_HA_BIN:-}" ]; then
    # Zig compiles and links for the other architecture: under emulation, the linker crashes
    docker run --rm \
        -v "$PWD":/src:ro -v "$PWD/$stage/bin":/out \
        -v matterforge-ha-target:/target -v matterforge-ha-cargo:/usr/local/cargo/registry \
        -w /src "$RUST_IMAGE" sh -ec '
            apk add --no-cache musl-dev gcc g++ make clang-dev linux-headers perl zig >/dev/null
            export PATH=/target/tools/bin:$PATH
            command -v cargo-zigbuild >/dev/null || cargo install -q --locked --root /target/tools cargo-zigbuild
            for arch in "$@"; do
                target=$arch-unknown-linux-musl
                rustup -q target add "$target"
                cargo zigbuild --release --locked -p mf-cli --target "$target" --target-dir /target
                install -m 755 "/target/$target/release/matterforge" "/out/matterforge-$arch"
            done' sh "${arches[@]}"
fi

cp -R custom_components/matterforge/. "$stage/"
if [ -n "${MF_VERSION:-}" ]; then
    MANIFEST=$stage/manifest.json node -e '
        const fs = require("node:fs");
        const { MANIFEST, MF_VERSION } = process.env;
        const manifest = { ...JSON.parse(fs.readFileSync(MANIFEST, "utf8")), version: MF_VERSION };
        fs.writeFileSync(MANIFEST, JSON.stringify(manifest, null, 2) + "\n");'
fi
find "$stage" -name __pycache__ -prune -exec rm -rf {} +
node packages/web/build.ts --out "$stage/www"
rm -rf "$stage/www/sdks"
mv "$stage/panel.js" "$stage/www/"
[ -f "$stage/www/wasm/ld.wasm" ] && [ -d "$stage"/www/app-*/crates/mf-wasm ] || {
    echo "build the tools first: scripts/build-wasm-tools.sh and crates/mf-wasm/build-pkg.sh" >&2
    exit 1
}
(cd "$stage" && zip -qr -X ../matterforge.zip .)
ls -lh "$out/matterforge.zip"
