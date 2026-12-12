# matterforge

ESP32-C6 Matter firmware experiments on ESP-IDF v5.5.3 + `espressif/esp_matter` 1.6.1 (IDF Component Registry).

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
combination listed once in [`scripts/sdk-matrix.sh`](scripts/sdk-matrix.sh) (`--names` prints them). Today that is
`esp32c6` × {`wifi`, `thread`, `thread-mtd`} × {release, `-debug`}; the Core config is ESP32-C6 specific, and radio
support depends on the chip, so only valid rows are listed. The scripts and `packages/web/src/targets.ts` derive the
chip and radio from the name.

[`.github/workflows/build.yml`](.github/workflows/build.yml) (push to `main`, `v*` tags, manual dispatch) loops over
the matrix in one job that shares a single restored cache: `scripts/build-core.sh` → `scripts/package-sdk.sh` (its
standalone relink of the all-12 manifest is the link smoke test) → `scripts/package-web-sdk.sh`, then builds
`ld.wasm` / `mquickjs.wasm`, `crates/mf-wasm` and the web IDE.

- **Web IDE:** <https://goloveychuk.github.io/matterforge/>, deployed with every SDK (`sdks/index.json`), so it links
  and flashes entirely in the browser (WebSerial). The `-debug` SDKs are selectable targets.
- **Artifacts** (each run) / **Release assets** (`v*` tags): `<mcu>-<radio>[-debug]-sdk.tar.gz`, the linkable SDK
  including `bin/riscv32-esp-elf-ld` (linux-x86_64) for `matterforge build --sdk <dir>`, plus `SHA256SUMS`. The
  `web-sdks` artifact holds the browser archives + `index.json`.
- The SDKs are link-only bases: CI never builds device firmware. Each device is linked locally by the CLI or in the
  browser IDE from its `device.ts`.
- `-debug` SDKs have verbose logs (CHIP progress, ESP-IDF info, OpenThread note) and are about 50 KB larger.
- `MF_CACHE_DIR=<dir>` makes `build-core.sh`, `package-sdk.sh` and `build-wasm-tools.sh` bind-mount
  `<dir>/{ccache,idf-cache,build,emsdk}` instead of the named Docker volumes (CI caches all but the build dirs with
  `actions/cache`); `MF_CCACHE_MAXSIZE` overrides the 30G ccache limit (CI: 6G).

## mquickjs

`components/mquickjs/upstream/` is an unmodified copy of [bellard/mquickjs](https://github.com/bellard/mquickjs)
(commit in `UPSTREAM_COMMIT`). `generated/esp_stdlib.h` and `generated/mquickjs_atom.h` are the 32-bit stdlib
tables built from `upstream/mqjs_stdlib.c` by `gen_stdlib.sh`. `esp_port.c` supplies the host functions the
stdlib references (`print`, `Date`, `performance.now`, …), including the `js_date_constructor` stub.
The component compiles only with `CONFIG_ENABLE_MQUICKJS=y`.

Benchmark results: [firmware/bench/RESULTS.md](firmware/bench/RESULTS.md).
