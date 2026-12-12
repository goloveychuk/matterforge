#!/usr/bin/env bash
# Host unit test of the portable OTA verification code (mf_ed25519 streaming API, MFFW/MFOT envelope + MTLG checks).
#   firmware/core/test/host/run.sh        (needs only a C99 compiler; CC=gcc|clang)
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
CORE="$HERE/../.."
ROOT="$CORE/../.."
LL="$CORE/components/logic_loader"
OUT="$HERE/build"
mkdir -p "$OUT"
"${CC:-cc}" -std=gnu11 -O2 -Wall -Wextra -Werror -Wno-unused-function \
    -I"$HERE/stub" -I"$LL" -I"$LL/include" -I"$CORE/components/cluster_wrappers/include" \
    -I"$ROOT/shared/include" -I"$ROOT/shared/mquickjs/generated" \
    "$HERE/test_ota_host.c" "$LL/logic_verify.c" "$LL/mf_ota_verify.c" -o "$OUT/test_ota_host"
"$OUT/test_ota_host"
