#!/usr/bin/env bash
# Host unit tests of the portable firmware code: OTA verification (mf_ed25519 streaming API, MFFW/MFOT envelope + MTLG
# checks), whole updates, deltas and rollbacks (mf_ota.c + logic_slots.c on simulated flash), the delta decoder, AC dimmer timing (mf_mains.c in a simulated mains + MCPWM timer) and the turn-on of linked lights.
#   firmware/core/test/host/run.sh        (needs only a C11 compiler with sanitizers; CC=gcc|clang)
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
CORE="$HERE/../.."
ROOT="$CORE/../.."
LL="$CORE/components/logic_loader"
OUT="$HERE/build"
mkdir -p "$OUT"
"${CC:-cc}" -std=gnu11 -O2 -Wall -Wextra -Werror -Wno-unused-function -Wno-unused-parameter -DFIXTURES="\"$HERE/fixtures\"" \
    -I"$HERE/stub" -I"$LL" -I"$LL/include" -I"$CORE/components/cluster_wrappers/include" \
    -I"$ROOT/shared/include" -I"$ROOT/shared/mquickjs/generated" \
    "$HERE/test_ota_host.c" "$HERE/stub/idf.c" "$LL/logic_verify.c" "$LL/mf_ota_verify.c" "$LL/mf_delta.c" "$LL/mf_ota.c" "$LL/logic_slots.c" -o "$OUT/test_ota_host"
"$OUT/test_ota_host"

SAN=(-fsanitize=address,undefined -fno-sanitize-recover=undefined)
"${CC:-cc}" -std=gnu11 -O2 -Wall -Wextra -Werror "${SAN[@]}" -I"$LL" -DFIXTURES="\"$HERE/fixtures\"" \
    "$HERE/test_delta.c" "$LL/mf_delta.c" -o "$OUT/test_delta"
"$OUT/test_delta"
"${CC:-cc}" -std=gnu11 -O2 -Wall -Wextra -Werror "${SAN[@]}" -I"$CORE/components/hal_bridge/include" \
    "$HERE/test_dimmer_host.c" "$CORE/components/hal_bridge/mf_mains.c" -lm -o "$OUT/test_dimmer_host"
"$OUT/test_dimmer_host"
"${CC:-cc}" -std=gnu11 -O2 -Wall -Wextra -Werror "${SAN[@]}" -I"$CORE/main" \
    "$HERE/test_light_settle.c" -o "$OUT/test_light_settle"
"$OUT/test_light_settle"
