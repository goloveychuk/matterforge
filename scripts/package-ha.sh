#!/usr/bin/env bash
# The Home Assistant integration as the Marketplace installs it: dist/ha/matterforge.zip
#
#   scripts/package-ha.sh [aarch64] [x86_64]      # builds these servers in Docker (default: both)
#   MF_HA_BIN=<dir> scripts/package-ha.sh         # takes matterforge-<arch> from there instead
#   MF_VERSION=1.2.3 scripts/package-ha.sh        # the version of the release, for manifest.json
#
# The firmware SDKs in packages/web/public/sdks/ are pinned: this version builds with them and no others.
#
#   MF_SDK_URL=https://…/download/v1.2.3          # Home Assistant gets <sdk>-web-sdk.tar.gz there, and checks the SHA-256.
#                                                 # Without this, the archives go into the zip, some 20 MB each
#   MF_SDKS="esp32c6-thread"                      # only these, for a smaller zip
set -euo pipefail
cd "$(dirname "$0")/.."

out=dist/ha
stage=$out/matterforge
rm -rf "$stage" "$out/matterforge.zip"
mkdir -p "$stage/bin"

arches=("$@")
[ ${#arches[@]} -gt 0 ] || arches=(aarch64 x86_64)
if [ -z "${MF_HA_BIN:-}" ]; then
    scripts/build-ha-server.sh "$stage/bin" "${arches[@]}"
else
    for arch in "${arches[@]}"; do
        cp "$MF_HA_BIN/matterforge-$arch" "$stage/bin/"
    done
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
rm -f "$stage"/www/sdks/*.json
STAGE=$stage MF_SDK_URL="${MF_SDK_URL:-}" MF_SDKS="${MF_SDKS:-}" node -e '
    const fs = require("node:fs");
    const { STAGE, MF_SDK_URL, MF_SDKS } = process.env;
    const { sdks } = JSON.parse(fs.readFileSync("packages/web/public/sdks/index.json", "utf8"));
    const wanted = MF_SDKS.split(/\s+/).filter(Boolean);
    const missing = wanted.filter(name => !sdks.some(({ sdk }) => sdk === name));
    if (!sdks.length || missing.length) throw new Error(`no SDK ${missing} in packages/web/public/sdks`);
    const out = {};
    for (const { sdk, archive, tar_gz_sha256, tar_gz_bytes } of sdks) {
        const take = !wanted.length || wanted.includes(sdk);
        if (take) {
            const url = MF_SDK_URL ? `${MF_SDK_URL}/${sdk}-web-sdk.tar.gz` : null;
            out[archive] = { sha256: tar_gz_sha256, bytes: tar_gz_bytes, url };
        }
        if (!take || MF_SDK_URL) fs.rmSync(`${STAGE}/www/sdks/${archive}`);
    }
    fs.writeFileSync(`${STAGE}/sdks.json`, JSON.stringify(out, null, 2) + "\n");
    console.log(`SDKs ${MF_SDK_URL ? `from ${MF_SDK_URL}` : "in the zip"}: ${Object.keys(out).join(" ")}`);'
mv "$stage/panel.js" "$stage/www/"
[ -f "$stage/www/wasm/ld.wasm" ] && [ -d "$stage"/www/app-*/crates/mf-wasm ] || {
    echo "build the tools first: scripts/build-wasm-tools.sh and crates/mf-wasm/build-pkg.sh" >&2
    exit 1
}
(cd "$stage" && zip -qr -X ../matterforge.zip .)
ls -lh "$out/matterforge.zip"
