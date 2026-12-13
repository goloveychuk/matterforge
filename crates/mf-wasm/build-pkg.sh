#!/usr/bin/env bash
# Builds crates/mf-wasm/pkg/ (wasm-bindgen `--target web` ES module + mf_wasm_bg.wasm) for packages/web:
#
#   crates/mf-wasm/build-pkg.sh            # then: node crates/mf-wasm/tests/smoke.mjs
#
# Uses `wasm-bindgen` from PATH when it matches the crate's pinned version, else puts that exact wasm-bindgen into
# target/tools/bin/ (never globally): the prebuilt binary of the upstream GitHub release when one exists for this
# host, otherwise `cargo install wasm-bindgen-cli`.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
CRATE="$ROOT/crates/mf-wasm"
cd "$ROOT"

VERSION="$(grep -A1 '^name = "wasm-bindgen"$' Cargo.lock | sed -n 's/^version = "\(.*\)"$/\1/p')"
bindgen_ok() { [ -x "$1" ] || command -v "$1" >/dev/null 2>&1 && [ "$("$1" --version 2>/dev/null | cut -d' ' -f2)" = "$VERSION" ]; }

# Prebuilt release binary (seconds instead of a ~1.5 min cargo install); the .sha256sum from the same release only
# guards against a corrupt download
download_bindgen() {
    local triple tmp name url
    case "$(uname -s)-$(uname -m)" in
        Linux-x86_64) triple=x86_64-unknown-linux-musl ;;
        Linux-aarch64) triple=aarch64-unknown-linux-musl ;;
        Darwin-arm64) triple=aarch64-apple-darwin ;;
        Darwin-x86_64) triple=x86_64-apple-darwin ;;
        *) return 1 ;;
    esac
    name="wasm-bindgen-$VERSION-$triple"
    url="https://github.com/wasm-bindgen/wasm-bindgen/releases/download/$VERSION/$name.tar.gz"
    tmp="$(mktemp -d)"
    if curl -fsSL -o "$tmp/$name.tar.gz" "$url" && curl -fsSL -o "$tmp/sum" "$url.sha256sum" &&
        [ "$(cut -d' ' -f1 "$tmp/sum")" = "$(shasum -a 256 "$tmp/$name.tar.gz" | cut -d' ' -f1)" ] &&
        tar -xzf "$tmp/$name.tar.gz" -C "$tmp" "$name/wasm-bindgen"; then
        mkdir -p "$ROOT/target/tools/bin"
        mv "$tmp/$name/wasm-bindgen" "$ROOT/target/tools/bin/wasm-bindgen"
    fi
    rm -rf "$tmp"
    bindgen_ok "$ROOT/target/tools/bin/wasm-bindgen"
}

BINDGEN="${WASM_BINDGEN:-wasm-bindgen}"
if ! bindgen_ok "$BINDGEN"; then
    BINDGEN="$ROOT/target/tools/bin/wasm-bindgen"
    bindgen_ok "$BINDGEN" || download_bindgen ||
        cargo install wasm-bindgen-cli --version "$VERSION" --locked --root "$ROOT/target/tools"
fi

rustup target list --installed | grep -qx wasm32-unknown-unknown || rustup target add wasm32-unknown-unknown
cargo build --target wasm32-unknown-unknown --release -p mf-wasm
"$BINDGEN" --target web --remove-name-section --remove-producers-section \
    --out-dir "$CRATE/pkg" "$ROOT/target/wasm32-unknown-unknown/release/mf_wasm.wasm"

CRATE_VERSION="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)"
cat >"$CRATE/pkg/package.json" <<JSON
{
  "name": "mf-wasm",
  "version": "$CRATE_VERSION",
  "description": "MatterForge in-browser toolchain (wasm-bindgen, --target web)",
  "type": "module",
  "main": "mf_wasm.js",
  "types": "mf_wasm.d.ts",
  "files": ["mf_wasm.js", "mf_wasm.d.ts", "mf_wasm_bg.wasm", "mf_wasm_bg.wasm.d.ts"],
  "sideEffects": false
}
JSON
ls -l "$CRATE/pkg/mf_wasm_bg.wasm"
