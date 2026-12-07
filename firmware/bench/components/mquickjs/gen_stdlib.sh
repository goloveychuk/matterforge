#!/usr/bin/env bash
# Regenerates generated/{esp_stdlib.h,mquickjs_atom.h} from upstream/mqjs_stdlib.c.
# The tables are emitted for a 32-bit target (-m32), matching ESP32 RISC-V/Xtensa.
# Runs with any host C compiler (macOS clang or the gcc inside espressif/idf).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
up="$here/upstream"
gen="$here/generated"
work="$here/.gen-build"
mkdir -p "$gen" "$work"
"${HOST_CC:-cc}" -O2 -D_GNU_SOURCE -o "$work/esp_stdlib_gen" "$up/mqjs_stdlib.c" "$up/mquickjs_build.c"
"$work/esp_stdlib_gen" -m32 > "$gen/esp_stdlib.h"
"$work/esp_stdlib_gen" -a -m32 > "$gen/mquickjs_atom.h"
rm -rf "$work"
echo "generated: $gen/esp_stdlib.h $gen/mquickjs_atom.h"
