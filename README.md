# matterforge

Matter devices on ESP32-C6 and ESP32-H2, written in TypeScript. A `device.ts` is turned into signed firmware by a web page, by
Home Assistant or by the `matterforge` command; no compiler or ESP-IDF is needed.

| | |
|---|---|
| [`packages/sdk`](packages/sdk) | `@matterforge/sdk`, all that `device.ts` imports: the DSL and the drivers. Also the code around it on the device, and [examples](packages/sdk/examples). It is part of the web IDE and of the `matterforge` binary, which Home Assistant runs too |
| [`packages/web`](packages/web) | the web IDE |
| [`crates`](crates) | the `matterforge` command and server, and the build that the web IDE runs as wasm |
| [`firmware/core`](firmware/core) | the firmware, on ESP-IDF v5.5.3 and `espressif/esp_matter` 1.6.1 |
| [`custom_components/matterforge`](custom_components/matterforge) | the Home Assistant integration |
| [`third_party/mquickjs`](third_party/mquickjs) | [bellard/mquickjs](https://github.com/bellard/mquickjs) as a git submodule, which runs the JavaScript on the device |

[DESIGN.md](DESIGN.md) has the formats and contracts between them.

## Two modes

The web IDE works in two modes. Both make the same firmware, with [`crates/mf-build`](crates/mf-build):

| | Web only | Server |
|---|---|---|
| Where | the [public site](https://goloveychuk.github.io/matterforge/), or `packages/web/dist` on any static host with `https://` | Home Assistant, or `matterforge serve` |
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
- **Signing keys from web only mode**, like on the public site, are exported there and imported here, in the Settings of the
  device. If an older version left devices in the browser at this address, move them to the server with version 0.2.0 first: later
  ones no longer show them.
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
their linkers and the web IDE. Between releases, the SDKs are in the zip too; `MF_SDKS="esp32c6-thread" scripts/package-ha.sh` takes only
those that you need.

## The web IDE

The start page lists the devices and the boards that run them. A device opens with its code, what the code makes (endpoints,
wiring, automations), **Install** and the USB logs. It is made for phones first: there, these are tabs.

- **`board` and `radio` in `device.ts` choose the firmware**, `radio: "thread-mtd"` the one for Thread devices on batteries. They
  are only set there; a tap on them below the name of an open device leads to the line.
- **Build debug** makes the same firmware with verbose logs, about 50 KB larger. After installing it over USB, the logs open.
- **Install** over USB, over Matter (server mode) or as a file builds first if something changed.
- In web only mode, devices are in the local storage of the browser, and their signing keys in its IndexedDB: export the keys.
  Building needs `https://` or `localhost`.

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

## Building and releases

```sh
git submodule update --init      # mquickjs
npm ci && npm run build          # packages/sdk, which cargo embeds: first
cargo build --release -p mf-cli  # the matterforge command
npm test && cargo test --workspace

# The web IDE. The tools need Docker
crates/mf-wasm/build-pkg.sh && scripts/build-wasm-tools.sh && node packages/web/build.ts
# A firmware SDK. Needs Docker and GNU tar
scripts/release-sdk.sh esp32c6-wifi
```

The firmware is published as SDKs to link with, named `<chip>-<radio>[-debug]`. [`scripts/sdk-matrix.sh`](scripts/sdk-matrix.sh)
lists them: `esp32c6` with `wifi`, `thread` and `thread-mtd`, and `esp32h2` with `thread` and `thread-mtd`. The `-debug` ones have
verbose logs. [firmware/core/README.md](firmware/core/README.md) describes what is in them, and what is different on the
ESP32-H2, which has less RAM.

[`build.yml`](.github/workflows/build.yml) builds all of this on every push to `main`, and deploys the
[web IDE](https://goloveychuk.github.io/matterforge/) with every SDK. A `v*` tag makes a release of:

- `<sdk>-sdk.tar.gz`, for `matterforge build --sdk <dir>`, with a linker for x86_64 Linux
- `<sdk>-web-sdk.tar.gz`, the same without the linker, which Home Assistant downloads
- `matterforge.zip`, the Home Assistant integration

Each file has a [build provenance](https://slsa.dev/spec/v1.0/provenance) attestation:

```sh
gh attestation verify esp32c6-thread-sdk.tar.gz --repo goloveychuk/matterforge
```
