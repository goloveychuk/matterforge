#!/usr/bin/env bash
# Builds, packages, verifies and archives one link-only Core SDK (one CI matrix leg of .github/workflows/build.yml):
#
#   scripts/release-sdk.sh <sdk>          <mcu>-<radio>[-debug], one of `scripts/sdk-matrix.sh --names`
#
# 1. scripts/build-core.sh <sdk>
# 2. SKIP_BUILD=1 scripts/package-sdk.sh <sdk>     dist/sdks/<sdk>/ + its standalone relink check
# 3. scripts/package-web-sdk.sh <sdk>              packages/web/public/sdks/<sdk>.{tar.gz,json}
# 4. dist/release/<sdk>-sdk.tar.gz                 all of dist/sdks/<sdk>/ incl. bin/riscv32-esp-elf-ld (linux-x86_64)
#                                                  for `matterforge build --sdk <dir>`; deterministic GNU tar (sorted,
#                                                  uid/gid 0, mtime 0) | pigz -n -9 (gzip -n -9 without pigz)
#
# Needs Docker and GNU tar (`gtar` on macOS). Env as for build-core.sh / package-sdk.sh (MF_CACHE_DIR, IDF_IMAGE, ...).
# CI hashes this script with the build inputs to decide whether an SDK must be rebuilt, so every step that shapes
# the published bytes belongs here rather than in the workflow.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
sdk="${1:?usage: release-sdk.sh <mcu>-<radio>[-debug]  (see scripts/sdk-matrix.sh --names)}"
"$ROOT/scripts/sdk-matrix.sh" --check "$sdk" || { echo "unknown sdk: $sdk" >&2; exit 2; }

tar=tar
command -v gtar >/dev/null && tar=gtar
"$tar" --version 2>/dev/null | grep -q "GNU tar" || { echo "GNU tar is required (macOS: brew install gnu-tar)" >&2; exit 1; }
gz=(gzip -n -9)
command -v pigz >/dev/null && gz=(pigz -n -9)

step() { if [[ -n "${GITHUB_ACTIONS:-}" ]]; then echo "::group::$sdk: $*"; else echo ">> $sdk: $*"; fi; }
end() { if [[ -n "${GITHUB_ACTIONS:-}" ]]; then echo "::endgroup::"; fi; }

step build-core
"$ROOT/scripts/build-core.sh" "$sdk"
end
step "package-sdk (+ standalone relink verification)"
SKIP_BUILD=1 "$ROOT/scripts/package-sdk.sh" "$sdk"
end
step package-web-sdk
"$ROOT/scripts/package-web-sdk.sh" "$sdk"
end

step "release archive (${gz[0]})"
mkdir -p "$ROOT/dist/release"
"$tar" --sort=name --owner=0 --group=0 --numeric-owner --mtime=@0 -C "$ROOT/dist/sdks" -cf - "$sdk" |
    "${gz[@]}" >"$ROOT/dist/release/$sdk-sdk.tar.gz"
ls -l "$ROOT/dist/release/$sdk-sdk.tar.gz"
end
cat "$ROOT/firmware/core/out/$sdk/summary.txt"
