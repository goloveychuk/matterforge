#!/usr/bin/env bash
# Builds crates/mf-wasm/pkg/ (wasm-bindgen `--target web` ES module + mf_wasm_bg.wasm) for packages/web:
#
#   crates/mf-wasm/build-pkg.sh            # then: node crates/mf-wasm/tests/smoke.mjs
#
# Uses `wasm-bindgen` from PATH when it matches the crate's pinned version, else installs that exact
# wasm-bindgen-cli into target/tools/ (never globally).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
CRATE="$ROOT/crates/mf-wasm"
cd "$ROOT"

VERSION="$(grep -A1 '^name = "wasm-bindgen"$' Cargo.lock | sed -n 's/^version = "\(.*\)"$/\1/p')"
bindgen_ok() { [ -x "$1" ] || command -v "$1" >/dev/null 2>&1 && [ "$("$1" --version 2>/dev/null | cut -d' ' -f2)" = "$VERSION" ]; }

BINDGEN="${WASM_BINDGEN:-wasm-bindgen}"
if ! bindgen_ok "$BINDGEN"; then
    BINDGEN="$ROOT/target/tools/bin/wasm-bindgen"
    bindgen_ok "$BINDGEN" || cargo install wasm-bindgen-cli --version "$VERSION" --locked --root "$ROOT/target/tools"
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
