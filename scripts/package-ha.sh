#!/usr/bin/env bash
# The Home Assistant integration as the Marketplace installs it: dist/ha/matterforge.zip
#
#   scripts/package-ha.sh [aarch64] [x86_64]      # builds these servers and linkers in Docker (default: both)
#   MF_HA_BIN=<dir> scripts/package-ha.sh         # takes matterforge-<arch>, ld-<arch>-linux and LICENSE-BINUTILS.txt there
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
bin=${MF_HA_BIN:-}
if [ -z "$bin" ]; then
    scripts/build-ha-server.sh dist/ld "${arches[@]}"
    scripts/build-ld.sh "${arches[@]/%/-linux}"
    bin=dist/ld
fi
for arch in "${arches[@]}"; do
    cp "$bin/matterforge-$arch" "$stage/bin/"
    cp "$bin/ld-$arch-linux" "$stage/bin/ld-$arch"
done
# GNU ld is GPLv3: this goes with it
cp "$bin/LICENSE-BINUTILS.txt" "$stage/bin/"

cp -R custom_components/matterforge/. "$stage/"
if [ -n "${MF_VERSION:-}" ]; then
    MANIFEST=$stage/manifest.json node -e '
        const fs = require("node:fs");
        const { MANIFEST, MF_VERSION } = process.env;
        const manifest = { ...JSON.parse(fs.readFileSync(MANIFEST, "utf8")), version: MF_VERSION };
        fs.writeFileSync(MANIFEST, JSON.stringify(manifest, null, 2) + "\n");'
fi
find "$stage" -name __pycache__ -prune -exec rm -rf {} +
node packages/web/build.ts --server --out "$stage/www"
node packages/web/build.ts --packages "$stage/packages"
STAGE=$stage MF_SDK_URL="${MF_SDK_URL:-}" MF_SDKS="${MF_SDKS:-}" node -e '
    const fs = require("node:fs");
    const { STAGE, MF_SDK_URL, MF_SDKS } = process.env;
    const from = "packages/web/public/sdks";
    const { sdks } = JSON.parse(fs.readFileSync(`${from}/index.json`, "utf8"));
    const wanted = MF_SDKS.split(/\s+/).filter(Boolean);
    const missing = wanted.filter(name => !sdks.some(({ sdk }) => sdk === name));
    if (!sdks.length || missing.length) throw new Error(`no SDK ${missing} in ${from}`);
    const pins = {};
    for (const { sdk, archive, tar_gz_sha256: sha256, tar_gz_bytes: bytes } of sdks) {
        if (wanted.length && !wanted.includes(sdk)) continue;
        pins[sdk] = { sha256, bytes, from: MF_SDK_URL ? `${MF_SDK_URL}/${sdk}-web-sdk.tar.gz` : `sdks/${archive}` };
        if (!MF_SDK_URL) {
            fs.mkdirSync(`${STAGE}/sdks`, { recursive: true });
            fs.copyFileSync(`${from}/${archive}`, `${STAGE}/sdks/${archive}`);
        }
    }
    fs.writeFileSync(`${STAGE}/sdks.json`, JSON.stringify(pins, null, 2) + "\n");
    console.log(`SDKs ${MF_SDK_URL ? `from ${MF_SDK_URL}` : "in the zip"}: ${Object.keys(pins).join(" ")}`);'
mv "$stage/panel.js" "$stage/www/"
(cd "$stage" && zip -qr -X ../matterforge.zip .)
ls -lh "$out/matterforge.zip"
