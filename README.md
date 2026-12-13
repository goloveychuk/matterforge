# matterforge

ESP32-C6 / ESP32-H2 Matter firmware experiments on ESP-IDF v5.5.3 + `espressif/esp_matter` 1.6.1 (IDF Component Registry).

## Layout

```
firmware/bench/                 size benchmark project (EP0 + On/Off Light, optional mquickjs / 12 clusters)
  main/                         app_main.cpp, idf_component.yml (esp_matter ==1.6.1), Kconfig.projbuild
  components/mquickjs/          bellard/mquickjs (upstream/, pinned commit) + esp_port.c + generated/esp_stdlib.h
  sdkconfig.defaults            common: ESP32-C6, 4 MB flash, NimBLE commissioning, OTA requestor
  sdkconfig.defaults.wifi       Wi-Fi-only, esp-matter defaults
  sdkconfig.defaults.tuned      size levers shared by the tuned profiles
  sdkconfig.defaults.wifi_tuned / .thread_tuned
  sdkconfig.defaults.mqjs / .12clusters   variant fragments
  levers/                       one fragment per size lever (cumulative ladder + one-off experiments)
  out/<spec>/                   (git-ignored) .bin/.elf/.map, sdkconfig, idf.py size reports, ccache stats
scripts/
  idf-build.sh                  cached Docker build wrapper
  run-bench.sh                  full benchmark matrix
  lever-ladder.sh               cumulative per-lever size ladder
  report.py                     tables from out/*/
```

## Building

```sh
scripts/idf-build.sh wifi-tuned+mqjs+12clusters   # <profile>[+fragment...]
scripts/idf-build.sh thread-tuned menuconfig       # any idf.py action
scripts/idf-build.sh --shell                       # shell with the same mounts/env
scripts/run-bench.sh                               # whole matrix, then a summary table
```

Profiles: `wifi-default`, `wifi-tuned`, `thread-tuned`. A `+x` fragment appends `sdkconfig.defaults.x`
or `levers/x.defaults`. The sdkconfig is regenerated from the defaults chain on every run.

### Why it is fast

`idf-build.sh` runs `espressif/idf:v5.5.3` with three persistent named volumes (never deleted by the scripts):

| volume | mount | purpose |
|---|---|---|
| `matterforge-ccache` | `/ccache` | `CCACHE_DIR` (`IDF_CCACHE_ENABLE=1`) |
| `matterforge-idf-cache` | `/idf-cache` | `IDF_COMPONENT_CACHE_PATH` (registry downloads) |
| `matterforge-build` | `/build` | `-B /build/<profile>` build dirs, plus `managed_components/` via `volume-subpath` |

Only the small project sources come from the macOS bind mount; esp_matter/connectedhomeip sources, objects and
the ccache all live on the Docker VM's ext4 disk, avoiding virtiofs overhead. `CCACHE_BASEDIR=/` +
`CCACHE_NOHASHDIR=1` + `CCACHE_SLOPPINESS=time_macros,include_file_mtime,include_file_ctime` make the cache
hit across build directories (all build dirs sit at the same depth, so relative paths are identical), and
preprocessor-mode fallback keeps hits high even when `sdkconfig.h` changes. All `fragment` variants of a
profile share one build dir, so toggling `+mqjs` is incremental.

## CI / GitHub Pages

The Core firmware is published as link-only SDKs named `<mcu>-<radio>[-debug]`, one per valid MCU × radio × debug
combination listed once in [`scripts/sdk-matrix.sh`](scripts/sdk-matrix.sh) (`--names` prints them, `--json` the CI
matrix). Today that is
`esp32c6` × {`wifi`, `thread`, `thread-mtd`} and `esp32h2` × {`thread`, `thread-mtd`}, each × {release, `-debug`};
radio support depends on the chip, so only valid rows are listed. The scripts and `packages/web/src/targets.ts` derive
the chip and radio from the name. The defaults chain is per radio; per-target overrides live in `*.<mcu>` sibling
fragments that IDF applies right after the fragment they extend, and component versions are locked per target in
`firmware/core/dependencies.lock.<mcu>` (same versions on both chips).

ESP32-H2 has 320 KB of SRAM against the C6's 512 KB, so `firmware/core/sdkconfig.defaults.core.esp32h2` moves the
bytecode copy to an exact-size heap block, shrinks the JS arena to 24 KB, caps a device at 6 endpoints and moves
BLE-controller, FreeRTOS and flash-driver code out of IRAM (the MTD SDK also trims the radio buffers). That leaves
about 180 KB of heap (MTD) / 170 KB (FTD) instead of 72 KB; each SDK's `sdk-manifest.json` exports the resulting
`vm` capacities and `limits.max_device_endpoints`, which the CLI and web IDE check before flashing.

[`.github/workflows/build.yml`](.github/workflows/build.yml) (push to `main`, `v*` tags, manual dispatch) runs in
parallel:

- **`sdk`**, one matrix job per SDK: [`scripts/release-sdk.sh <sdk>`](scripts/release-sdk.sh) = `scripts/build-core.sh`
  → `scripts/package-sdk.sh` (its standalone relink of the all-12 manifest is the link smoke test) →
  `scripts/package-web-sdk.sh` → the release archive (both archives compressed with `pigz`). Run it locally to
  reproduce one leg (needs Docker + GNU tar).
- **`wasm-tools`** (`ld.wasm` / `mquickjs.wasm`), **`mf-wasm`** (`crates/mf-wasm`, prebuilt `wasm-bindgen` pinned by
  `Cargo.lock`) and **`test`** (`cargo test --workspace`, `npm test`), none of which need the firmware caches.
- Then **`site`** merges the SDKs into one `index.json` (`package-web-sdk.sh --index`) + `SHA256SUMS`, builds the web
  IDE, attests, and feeds `deploy` (Pages, `main`) / `release` (`v*` tags).

Caching: an `sdk` leg whose inputs (everything `release-sdk.sh` reads: `firmware/core`, the bench fragments, the
mquickjs sources, `shared/`, the scripts, the digest-pinned IDF image) hash to a cached output restores it and skips
Docker and the build entirely; `wasm-tools` does the same. Tags never use these output caches, so every released
byte is built (with warm ccache) in the run that attests it. Each SDK has its own ccache (variants share almost
nothing), saved under a run-scoped key even when the leg fails; the IDF component cache is shared per MCU (keyed on
its `dependencies.lock.<mcu>`); bump
`OUTPUT_CACHE_VERSION` in the workflow to force a full rebuild.

- **Web IDE:** <https://goloveychuk.github.io/matterforge/>, deployed with every SDK (`sdks/index.json`), so it links
  and flashes entirely in the browser (WebSerial). The `-debug` SDKs are selectable targets.
- **Artifacts** (each run) / **Release assets** (`v*` tags): `<mcu>-<radio>[-debug]-sdk.tar.gz`, the linkable SDK
  including `bin/riscv32-esp-elf-ld` (linux-x86_64) for `matterforge build --sdk <dir>`, plus `SHA256SUMS`. The
  `web-sdks` artifact holds the browser archives + `index.json`.
- **Provenance:** every SDK archive, `SHA256SUMS` and every file of the Pages site (web SDKs, `ld.wasm`,
  `mquickjs.wasm`, the IDE bundle) gets a Sigstore-signed [SLSA build provenance](https://slsa.dev/spec/v1.0/provenance)
  attestation from `actions/attest`, binding its sha256 to this repo, the exact commit, the workflow file and the run.
  Verify a download (needs the [GitHub CLI](https://cli.github.com/)):

  ```sh
  gh attestation verify esp32c6-thread-sdk.tar.gz --repo goloveychuk/matterforge
  # stricter: only accept release builds made by this workflow from a v* tag
  gh attestation verify esp32c6-thread-sdk.tar.gz --repo goloveychuk/matterforge \
    --signer-workflow goloveychuk/matterforge/.github/workflows/build.yml --source-ref refs/tags/v0.1.0
  ```

  The attestations are listed under the repo's **Actions → Attestations**; each links to the commit and run that built
  the file.
- The SDKs are link-only bases: CI never builds device firmware. Each device is linked locally by the CLI or in the
  browser IDE from its `device.ts`.
- `-debug` SDKs have verbose logs (CHIP progress, ESP-IDF info, OpenThread note) and are about 50 KB larger.
- `MF_CACHE_DIR=<dir>` makes `build-core.sh`, `package-sdk.sh` and `build-wasm-tools.sh` bind-mount
  `<dir>/{ccache,idf-cache,build,emsdk}` instead of the named Docker volumes (CI caches all but the build dirs with
  `actions/cache`); `MF_CCACHE_MAXSIZE` overrides the 30G ccache limit (CI: 2G per SDK); `IDF_IMAGE` overrides the
  `espressif/idf:v5.5.3` image (CI pins it by digest).

## mquickjs

`components/mquickjs/upstream/` is an unmodified copy of [bellard/mquickjs](https://github.com/bellard/mquickjs)
(commit in `UPSTREAM_COMMIT`). `generated/esp_stdlib.h` and `generated/mquickjs_atom.h` are the 32-bit stdlib
tables built from `upstream/mqjs_stdlib.c` by `gen_stdlib.sh`. `esp_port.c` supplies the host functions the
stdlib references (`print`, `Date`, `performance.now`, …), including the `js_date_constructor` stub.
The component compiles only with `CONFIG_ENABLE_MQUICKJS=y`.

Benchmark results: [firmware/bench/RESULTS.md](firmware/bench/RESULTS.md).
