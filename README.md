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

## Two modes

The web IDE works in two modes. Both make the same firmware, with [`crates/mf-build`](crates/mf-build):

| | Web only | Server |
|---|---|---|
| Where | the [public site](https://goloveychuk.github.io/matterforge/), or `packages/web/dist` on any static host | Home Assistant, or `matterforge serve` |
| `device.ts` and signing keys | in the browser | folders on the server |
| Builds | in the browser: `mf-build` as wasm, `ld.wasm` | on the server: `mf-build`, native GNU ld. They go on when the page is closed |
| Flashing over USB | yes | yes, from the browser. With `matterforge serve`, the board then joins MatterForge's fabric by itself |
| Updates over Matter | `update.ota` for other apps | yes, as a delta: in Home Assistant over its own fabric, else over MatterForge's |

On the server, `device.ts` can also import other files of its folder. The live preview in the browser cannot, and shows an
error for that; the build works.

`mf-build` has all but the two tools that each side runs in its own way, the mquickjs compiler and the linker: code
generation, limits, signing, `firmware.bin`, updates and the report. The CLI uses it too.

## Updates

Every update has firmware and logic, signed together. It always goes over Matter, to Wi-Fi as well as Thread devices, and
as a **delta**: only the difference to the firmware that the device runs. If only `device.ts` changed, that is about as much as
the logic (some 15 KB) instead of 1.7 MB. The device rebuilds the complete update in its free slot, checks the signature of
that, and restarts.

- The sender needs the firmware that the device runs. The fabric directory has what each device got from `matterforge serve`
  or `matterforge fabric push`, and what the page of `matterforge serve` flashed; Home Assistant has the last builds that were
  sent or flashed there. Without it, or if the device refuses the delta, the whole update is sent.
- In [Home Assistant](#home-assistant), the device only has to be paired with that. Otherwise it has to be on MatterForge's
  fabric: one flashed from the page of `matterforge serve` joins by itself, others are paired with a code (below).
- A device reports the sequence of its build as its version, also after flashing over USB (firmware built before
  2 January 2027: 1, until its first update).
- Firmware built before 1 January 2027, 19:30 needs one whole update first.
- The flash of the device is always written completely, which takes it a moment, and the new firmware is on trial for 30 s.
  If it or its logic fails in that time, both go back together. The next update has to wait for the end of the trial.
- Other Matter providers send the whole `update.ota`.
- The CLI and the server need a GNU ld for riscv32-esp-elf. The one in the SDKs only starts on Linux with glibc;
  `scripts/build-ld.sh aarch64-macos` (or `x86_64-macos`, `aarch64-linux`, `x86_64-linux`) makes one in Docker, which is found in
  `dist/ld` and, as `riscv32-esp-elf-ld`, in `~/.matterforge/bin`.

## Updates over Matter (`matterforge fabric`)

`matterforge fabric` has a Matter fabric of its own, which a device joins next to Home Assistant or Apple Home, and which sends
it updates and opens pairing windows for other apps.

```sh
matterforge fabric pair 3497-011-2332      # the code of "Share device" in Home Assistant, or of pairing mode in Apple Home
matterforge fabric list
matterforge fabric push "Living Room"      # builds ./device.ts, sends firmware + logic
matterforge fabric open-pairing 2          # QR code for another app, valid for 15 minutes
```

- **Pair with Home Assistant or Apple Home first.** They put the device on Wi-Fi or Thread; this only works over the network.
- **Thread devices need IPv6** on this computer (macOS: Wi-Fi details > TCP/IP > Configure IPv6: Automatically), in the same
  network as the border router.
- **Back up `~/.matterforge/fabric`** (`--fabric-dir`, `$MATTERFORGE_HOME/fabric`). It has the keys of the fabric: who has them
  controls the devices, and without them every device has to be paired again. One process can use it at a time.
- **Firmware built before 31 December 2026** has a bug, which goes with the next update: after an update that it refused, a
  device ignores further ones until it restarts.
- For more detail: `RUST_LOG=mf_matter=info,rs_matter=warn`.

### In the browser (`matterforge serve`)

```sh
node packages/web/build.ts                      # once, and after changes to the web IDE
matterforge serve --projects ~/my-devices       # prints a link: open it. Default: the current directory
```

This is the server mode. The page lists the folders in `--projects` that have a `device.ts`, and the boards on the fabric that
run them. **Update** builds and sends in one click, **Add running board** pairs one that is on another fabric, and the menu of a
board opens pairing for other apps with a QR code. Each folder is a project like `matterforge init` makes, so other editors and
the CLI work on the same files. An edit from elsewhere shows up in the browser within seconds; if both sides changed the file,
the IDE asks. Signing keys are in `<name>/.matterforge` too, and a deleted device moves to `.trash`.

- **The link controls the devices.** The server only listens on this computer and needs the token in the link, which is kept in
  the fabric directory.
- **Devices and keys that an older version left in the browser** show up under "Still in this browser", to be moved to the server.
  Those of another address, like the public site, are exported there and imported in the Settings of the device.
- SDKs are taken from `~/.matterforge/sdk/<target>` and `dist/sdks/<target>`, or downloaded with `--sdks <list>`.
- While the server runs, `matterforge fabric` cannot use the same fabric.
- Development: `node packages/web/build.ts --serve`, while `matterforge serve` runs on its default port.

### Devices flashed here join by themselves

A board that is fully flashed in server mode needs no second
code. Pair it with Home Assistant or Apple Home as usual: right after that, it joins the MatterForge fabric too. The server
does not have to run at that moment.

- While it writes the board, the server makes a key and a certificate for it, by its MAC address. They only go into the
  `fctry` partition of the board: the server does not keep the key, and the `fctry.bin` of a build does not have it.
- A board that is flashed again stays the same device. One that was paired with a code before gets a new entry; remove the old
  one.
- **Remove** in the menu of a board erases the key on the board as well. A factory reset does not: the board joins again after it is
  paired again.
- **Before you give a board away, remove it here.** Like the keys of every other app, this one is not encrypted in flash.
- Needs firmware built after 1 January 2027, 19:00. `matterforge flash` does not do this: use a code.

`matterforge flash` makes one pairing code per project (`.matterforge/pairing/code`) instead of using the public
3497-011-2332. Two boards from one project have the same code.

The code is in [`crates/mf-matter`](crates/mf-matter), on [rs-matter](https://github.com/project-chip/rs-matter). Its tests
run against a virtual device over the real mDNS of the computer. To try the commands without hardware:
`cargo run -p mf-matter --example virtual_device`.

## Home Assistant

An integration with a page in the sidebar: the list of devices, an editor for each, and **Update**, which builds and sends in one
click. Only administrators see it. It needs Home Assistant 2026.11 or newer, on aarch64 or x86_64.

1. **Settings > Marketplace**: add `goloveychuk/matterforge` as a custom repository of the type Integration, and install it.
2. **Settings > Devices & services > Add integration**: MatterForge.

| | |
|---|---|
| Sources and signing keys | `/config/matterforge/<name>/`, in the layout of `matterforge init` |

- **Backups of Home Assistant include them**, and whoever has the signing keys can make updates that the devices take.
- Signing keys of `matterforge serve` on a computer go in with **Import** in the Settings of the device.
- **USB flashing needs `https://`**: browsers only give pages on `https://` and `localhost` access to USB. Everything else works
  over `http://homeassistant.local:8123`.
- **Each version is pinned to its firmware SDKs**, by URL and SHA-256. At the first build for a target, Home Assistant downloads
  the SDK (about 20 MB) from the GitHub release of that version, and keeps it unpacked (80 MB) in `/config/.cache`, which backups
  leave out. New firmware only comes with an update of the integration.

### Updates in Home Assistant

Home Assistant sends them over the Matter fabric that it has anyway: the integration gives the file to its Matter Server, which
passes it on to the board. There is nothing to pair but the board with Home Assistant, and it then shows up in MatterForge by
itself. The code is in [`boards.py`](custom_components/matterforge/boards.py).

- **Turn on "Enable test-net DCL"** in the configuration of the Matter Server app (`--enable-test-net-dcl` without the app), and
  restart it. It only pairs and updates boards without a certification with that. It has to be Matter Server 1.4 (app 9.2) or
  newer.
- What a board runs is told by its version. For a board that was built elsewhere, or reports version 1, choose it once under
  "Other boards in Home Assistant".
- All boards have the same vendor and product for Matter. So each update is only for the version that the board runs, and Home
  Assistant does not offer it to others. Those with version 1 cannot be told apart: one can show an update that is for another.
  It refuses that one, as it has another signature.
- After an update that failed or went back, Home Assistant can still show it as available, and offer it to the board once more
  by itself some minutes later.
- The Matter Server keeps every file that it got: some 20 KB for a delta, 1.7 MB for a whole update.
- **Boards from version 0.2 and older** are on MatterForge's own fabric too, whose keys are in
  `/config/.storage/matterforge/fabric/`. Those that are also in Home Assistant now get their updates from there, and can leave
  the old fabric in their menu. Those that are not still get them as before. Without such boards, there is no fabric.

The integration ([`custom_components/matterforge`](custom_components/matterforge)) runs `matterforge serve --home-assistant` as a child process and
passes the requests of administrators on to it. [`scripts/package-ha.sh`](scripts/package-ha.sh) makes the zip, with the servers,
their linkers, the web IDE, and the packages that `device.ts` imports. Between releases, the SDKs are in the zip too; `MF_SDKS="esp32c6-thread" scripts/package-ha.sh` takes only
those that you need.

## The web IDE

The start page lists the devices and the boards that run them. A device opens with its code, what the code makes (endpoints,
wiring, automations), **Install** and the USB logs. It is made for phones first: there, these are tabs.

- **`board` and `radio` in `device.ts` choose the firmware**, `radio: "thread-mtd"` the one for Thread devices on batteries. They
  are only set there; a tap on them below the name of an open device leads to the line.
- **Build debug** makes the same firmware with verbose logs, about 50 KB larger. After installing it over USB, the logs open.
- **Install** over USB, over Matter (server mode) or as a file builds first if something changed.
- In web only mode, devices are in the local storage of the browser, and their signing keys in its IndexedDB: export the keys.

State and actions are in [`src/app`](packages/web/src/app), outside of [React](https://react.dev), so that builds and updates go on
whatever is on the screen; the components are in [`src/ui`](packages/web/src/ui).

### Without `npm install`

`node packages/web/build.ts` (Node 24) is the whole build: it strips the types, compiles JSX with the copy of
[sucrase](https://github.com/alangpierce/sucrase) that the page uses too, and links the modules. Libraries are copies of
their [esm.sh](https://esm.sh) builds, downloaded once and checked against the SHA-256 in
[`vendor.lock.json`](packages/web/vendor.lock.json), so the built page loads nothing from a CDN. To change a version, edit
`LIBRARIES` in [`build.ts`](packages/web/build.ts) and run it with `--lock`. The firmware SDKs in `packages/web/public/sdks/` are
pinned as well: the page has their SHA-256 from the build and refuses all others, so build it again after packaging an SDK. Only
type checking needs `npm ci` (`npm run typecheck`).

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
  `web-sdks` artifact holds the browser archives + `index.json`; a release has them as `<sdk>-web-sdk.tar.gz`, for the Home
  Assistant integration of that version (`matterforge.zip`, artifact `ha-integration`).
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
