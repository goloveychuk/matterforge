# MatterForge Core firmware (v1)

ESP-IDF v5.5.3 + `espressif/esp_matter` 1.6.1 + bellard/mquickjs. The Core is shipped to users only as a
link-only SDK (`scripts/package-sdk.sh`); `matterforge build` relinks it with a generated `device_manifest.o`.

```sh
scripts/build-core.sh esp32c6-wifi          # any `scripts/sdk-matrix.sh --names`: esp32c6-{wifi,thread,thread-mtd}, esp32h2-{thread,thread-mtd}[-debug]
scripts/package-sdk.sh esp32c6-wifi         # -> dist/sdks/esp32c6-wifi (+ standalone relink verification)
scripts/package-web-sdk.sh esp32c6-wifi     # -> packages/web/public/sdks/esp32c6-wifi.tar.gz + index.json (git-ignored)
firmware/core/test/host/run.sh              # host unit tests: OTA verification, dimmer timing, light turn-on
```

The sdkconfig is regenerated on every build from `sdkconfig.defaults` → the proven bench fragments
(`../bench/sdkconfig.defaults.{wifi,tuned,wifi_tuned,thread_tuned}`, `../bench/levers/X_ot_mtd.defaults`) →
`sdkconfig.defaults.core` (12 starter clusters, bridged endpoints, `CONFIG_DEVICE_SOFTWARE_VERSION_NUMBER=1`) →
`sdkconfig.defaults.thread` on the Thread SKUs (`CONFIG_MF_LOGIC_HTTP_ENABLE=n`). Flash layout: `partitions_4mb.csv`
(DESIGN.md §3). Component versions are locked per target (`dependencies.lock.<mcu>`, selected in `CMakeLists.txt`).

**ESP32-H2** (320 KB SRAM; static RAM must fit `sram_seg`, 258,000 B, and the heap is 327,680 B − static): IDF applies
`sdkconfig.defaults.core.esp32h2` right after `sdkconfig.defaults.core` on H2 only. It switches the VM to
`CONFIG_MF_VM_BC_HEAP` (grow-only exact-size heap block for the bytecode instead of the 40 KB static buffer) with a
24 KB arena, moves the BLE controller, FreeRTOS/ringbuf and the flash driver (ROM) out of IRAM, shrinks the Matter
event log, CHIP pools (`main/mf_chip_project_config.h`), NimBLE pools and task stacks, and caps the node at 8 dynamic
endpoints (6 device endpoints, `MF_MAX_ENDPOINTS`). The MTD SDK also gets `../bench/levers/X_ot_mtd.defaults.esp32h2`
(44 OpenThread message buffers, 12 802.15.4 RX buffers). At the 30 s health gate the Core logs one
`health: heap free=… min=… largest=…; stack free: …` line (warning level) with the real margins.

## Components

| component | role |
|---|---|
| `mf_abi` | header-only: `shared/include/mf_abi.h` + generated stdlib fingerprint |
| `cluster_wrappers` | `libcluster_wrappers.a`: `core_dispatch.cpp` (weak empty `g_device_clusters` / `g_device_cluster_count`) + one object per `wrap_*` |
| `hal_bridge` | 8 HAL primitives (gpio, i2c, pwm, adc, uart, rmt, ac dimmer, kv); IRAM GPIO ISR → 16-byte events in a static DRAM queue; light outputs linked to an endpoint |
| `mquickjs_rt` | mquickjs built from `../bench/components/mquickjs/upstream` + `shared/mquickjs/generated/mf_stdlib_32.h`; 19 `__mf.*` host functions; static `CONFIG_MF_VM_ARENA_SIZE` arena (32 KB C6, 24 KB H2) + bytecode copy of at most `CONFIG_MF_VM_BC_MAX_SIZE` (40 KB; static buffer on C6, heap block on H2); 50 ms interrupt watchdog |
| `logic_loader` | `logic.lbc` validation + Ed25519 (self-contained one-shot/streaming verifier), A/B slot state with firmware binding, unified `mf_ota` engine, HTTP endpoint (Wi-Fi) |
| `main` | `hw_irq_dispatch_task`, `matter_task` (aggregator EP1, bridged endpoints, Shadow Attribute Cache), `vm_task` (EventBus routing, timers), `ota_storage_task`, `light_link.cpp` (OnOff + CurrentLevel → linked light outputs), `mf_matter_ota.cpp` (Matter OTA requestor glue) |

## Runtime contracts (beyond DESIGN.md)

**`__mf_dispatch(handlerId, arg)`** — route handler ids are 1-based. `handlerId 0` is reserved for
`__mf.after/every` timers (`arg` = timerId). Route `arg`: gpio_click → 1, matter_attr → new attribute value
(booleans as 0/1), uart_frame → bytes buffered, timer_interval/driver_poll → `nowMs()`. `matter_attr` routes
match `param` = attribute id (`0xFFFF` = any) in the endpoint's cluster number `cluster` (1 = the first; 0 = any, see DESIGN.md).
When the VM queue is full, attribute events are not lost but merged: the handler gets the latest value once there is space.
A chain of handlers that write attributes ends after `MF_EVENT_MAX_HOPS` events: the last handlers still run, but their
attribute writes are refused (`matterSet` returns `false`).
`timer_interval` routes fire every `param` × 100 ms, `driver_poll` routes every `param` seconds.

**Budgets** — `__mf_dispatch` runs under a 50 ms interrupt watchdog; the bundle top level + `__mf_init()` get
250 ms. 3 watchdog trips invalidate the running bundle and the previous Valid slot takes over live.

**`__mf.nowMs()`** — milliseconds since boot modulo 2^30 (always a short int); compute deltas as
`(b - a) & 0x3FFFFFFF`.

**`__mf.matterInvoke`** — mapped to attribute writes with the lambda's origin: OnOff Off/On/Toggle, LevelControl
MoveToLevel(+WithOnOff), WindowCovering UpOrOpen/DownOrClose/StopMotion/GoToLiftPercentage, DoorLock
Lock/Unlock, Thermostat SetpointRaiseLower, ColorControl MoveToColorTemperature.

**Bus config blobs** (Section 1, `u8 cfg[cfg_len]`, little-endian, zero-extended so fields are append-only) —
see `components/hal_bridge/include/mf_hal.h` (`mf_cfg_gpio_in_t`, `mf_cfg_gpio_out_t`, `mf_cfg_i2c_t`,
`mf_cfg_pwm_t`, `mf_cfg_adc_t`, `mf_cfg_uart_t`, `mf_cfg_rmt_tx_t`, `mf_cfg_rmt_led_t`, `mf_cfg_ac_dimmer_t`).

**Linked light outputs** — a `pwm` or `ac_dimmer` bus with a non-zero `link_ep` follows the OnOff and CurrentLevel of
that endpoint. The firmware sets it on the CHIP task, without the JS VM, so a lamp reacts while the VM is busy
or stopped. Only turning on waits, for 30 ms: Matter passes through the old level and MinLevel before the final one.
`__mf.pwmSet` still works on such a bus until the next attribute change. When another bundle takes over after a failure, a linked
output keeps running when its kind and config bytes are unchanged, so the lamp does not blink; all other outputs are closed and
opened again. When no bundle runs, the outputs are off.

After a power cut a linked light returns to its previous state (StartUpOnOff and StartUpCurrentLevel default to null; a
value set by a controller wins). A light that was never dimmed starts at level 254. CurrentLevel is written to NVS at most
every 3 s, so a fade does not write flash on every step, and a level set in the last 3 s before a power cut can be lost.

What a lambda writes to OnOff and CurrentLevel goes through the cluster servers, like a Matter command: turning on restores
the level (or OnLevel), and setting a level or turning off ends a running Matter transition, even at the current value
(except from an attribute handler, which would stop the transition that woke it). As with the Matter On command, turning on
a light that is fading to off does not stop the fade; set a level for that.

**AC dimmer** — a leading-edge (TRIAC) phase cut on MCPWM, for up to 3 gates on one zero-cross input. One MCPWM timer runs
one cycle per mains half cycle. A filtered loop steers the length of the next cycle from hardware-timestamped zero-cross
edges; an edge never moves a gate pulse directly, so noise on the input does not reach the lamp. Gate edges are compare
events of the timer: the hardware makes them on time even when interrupts are late (flash writes, radio). Gates stay off
until the loop has locked to the mains, and go off when it loses the lock. The tracker and the phase-cut maths are plain
C (`mf_mains.h`), so the host test covers them. Needs `CONFIG_SOC_MCPWM_SUPPORTED` (ESP32-C6, ESP32-H2). Wiring, tuning
and troubleshooting are in `packages/sdk/README.md`.

**Endpoints** — each config endpoint becomes a bridged node under the aggregator (EP1). Its EndpointId is stable
per slug (NVS `mf_ep`/`s<fnv1a32(slug)>`, monotonic `mf_ep`/`next_ep`). A bundle with a different
`topology_hash` changes the endpoints at the next boot.

**Verify key** — 32-byte Ed25519 public key in the `fctry` NVS partition, namespace `mf`, blob `logic_pubkey`.
Unprovisioned devices fall back (with a loud warning) to the public development key
`4e53d172c34ae763550612d23333b552e0d43bf27a9b6350ce61b0107031aae6`, whose RFC 8032 seed is
`SHA-256("matterforge-dev-logic-signing-key-v1")` (`CONFIG_MF_LOGIC_ALLOW_DEV_PUBKEY`, disable for production).

**Slot state** (NVS `mf_logic`) — `PendingVerify` → `Valid` after 30 s without a crash and with fewer than 3
watchdog trips; a crash while pending or more than 3 boot attempts → `Invalid` and rollback. Uploads must carry a
`bundle_seq` greater than every previously accepted one. Each slot records `bound_ota` (`bo0`/`bo1`: 0 = any
firmware, 1 = ota_0, 2 = ota_1); boot selection skips slots bound to the other image. An upload in progress is
recorded `Invalid` with its incoming seq, so a half-written slot is never adopted at boot.

**Hard cluster check** — every `cluster_id` of Section 1 must be linked into the firmware (`mf_core_has_cluster()`,
`mf_core_linked_cluster_mask()` in `core_dispatch.cpp`; mask bit order = DESIGN.md §2.1 table order). Checked when a
bundle is verified (`logic_verify.c`) and again in `vm_task` before it starts; a missing cluster fails fast with
the cluster id instead of silently creating an incomplete endpoint.

**Unified OTA (`components/logic_loader/mf_ota.h`)** — one mutex-guarded streaming engine for every transport.
Accepted payloads, all Ed25519-signed with the logic verify key (a raw `0xE9` firmware.bin is rejected on byte 0):

| magic | layout | effect |
|---|---|---|
| `MFFW` | 128 B `mf_ota_header_t` + firmware.bin | next `ota_N`; active logic must fit `fw_cluster_mask` + `fw_stdlib_fp` |
| `MFOT` | 128 B header + firmware.bin + MTLG | next `ota_N` + inactive logic slot bound to it (active logic untouched) |
| `MFD1` | 44 B header + patch | one of the above, rebuilt from the running firmware |

`magic`, `header_len`, `abi_version`, `chip_id` (`CONFIG_IDF_FIRMWARE_CHIP_ID`), `product_id`, `ota_seq > max_seq`
and partition bounds are checked before any flash is erased; the signature over `[72 .. 128 + fw_len + logic_len)`
is verified while streaming (`mf_ed25519_verify_init/update/final`). A bad signature arms a 5 s cooldown. Apply
order for MFOT: commit logic (bound), then `esp_ota_set_boot_partition()`, then `sw_ver`, then reboot.

**Deltas** (`mf_delta.c`, format and encoder: `crates/mf-bundle/src/delta.rs`) — the header names the running firmware by the
SHA-256 at its end (`firmware_id` in `GET /api/status`); for any other, the update is refused before anything is written. The
decoder reads the old image from mapped flash, needs about 21 KB of heap during the update, and its output goes through the
same state machine as a whole `MFOT`. The patch is not signed: the decoder checks every length, and the signature covers
what it makes. Unchanged firmware costs some 10 bytes, so one Matter block can rebuild 1.6 MB: `mf_ota_write()` returns after
8 KB, and `MfOtaImageProcessor` comes back with a timer, so that the CHIP task can answer meanwhile. Logic alone (`MTLG`) is
not accepted.

**Firmware health gate** — a new image (`ESP_OTA_IMG_PENDING_VERIFY`) is confirmed at 30 s only when the VM runs
with fewer than 3 watchdog trips (or both logic slots are blank). If its logic fails to start or trips the watchdog
3× while on trial, `esp_ota_mark_app_invalid_rollback_and_reboot()` rolls firmware and bound logic back together.

**Matter OTA** (`main/mf_matter_ota.cpp`, all SKUs) — `MfOtaImageProcessor` (bound to `gDownloader`, registered with
`esp_matter_ota_requestor_set_config()` before `esp_matter::start()`) strips the CSA `0x1BEEF11E` header, checks
`PayloadSize` + SHA-256 `ImageDigest` and the CSA `SoftwareVersion == ota_seq`, and streams the payload into
`mf_ota`. `MfConfigurationManager` reports `SoftwareVersion` = NVS `mf_ota/sw_ver` (last applied `ota_seq`, default
1; the previous one again after a rollback, so controllers see it). A rejected update calls
`CancelImageUpdate()`, or the requestor would ignore further ones until its 6 h watchdog. `ProductID` for the envelope
check = fctry `mf/product_id` (u16), else `CONFIG_DEVICE_PRODUCT_ID`. Basic Information keeps reporting `CONFIG_DEVICE_VENDOR_ID` /
`CONFIG_DEVICE_PRODUCT_ID`, the IDs the example DAC / Certification Declaration cover.

**Basic Information names** — `MfDeviceInstanceInfoProvider` (`CONFIG_CUSTOM_DEVICE_INSTANCE_INFO_PROVIDER`) reports
VendorName `"MatterForge"` and ProductName = fctry `mf/product_name` (the `defineDevice` name, at most 32 bytes; default
`"MatterForge Device"`). NodeLabel stays empty for controllers to set, so Home Assistant names the device after the
ProductName.

**Joining MatterForge's fabric** (`main/own_fabric.h`, `own_fabric.cpp`) — fctry blob `mf/fabric` has a key pair and
certificates for the fabric of `matterforge serve` (format: `crates/mf-matter/src/provision.rs`). The device adds that fabric
itself as soon as another one is on it, at `CommissioningComplete` or at boot: no pairing window, no commissioner. NVS
`mf_fabric/joined` has the node id it was added with. If the fabric is gone although that is set, somebody has removed it, and
the blob is erased from fctry. A fabric that was there under another node id is replaced.

**HTTP** (Wi-Fi SKU only, port 80, CORS `*` + `OPTIONS /api/*` preflight) — `GET /api/status` → JSON (chip, radio,
firmware, `sw_ver`, `max_ota_seq`, `product_id`, running partition + state, stdlib_fingerprint, slots incl.
`bound_ota`, `features` (as in `sdk-manifest.json`), `linked_cluster_mask` + `linked_clusters`, heap, vm status, …). `POST /api/ota`
with an MFFW/MFOT/MFD1 body → `200 {"ok":true,"kind":…,"ota_seq":…,"sw_ver":…,"bytes":…,"slot":…,"delta":…,"reboot":true}`,
`400` on rejection, `409` while another update/reboot is pending, `429` during the
bad-signature cooldown. Thread SKUs build without it and update through Matter BDX only.

**Host test** — `test/host/run.sh` (any C11 compiler with sanitizers): RFC 8032 vectors through the one-shot and streaming
verifier, synthetic signed MFFW/MFOT envelopes in random chunk sizes, header policy and cluster checks, and
whole updates, deltas and rollbacks (`mf_ota.c` + `logic_slots.c` on simulated flash, `stub/idf.c`), and the delta decoder on
damaged input. Also the turn-on
sequence of linked lights, and the AC dimmer timing: `dimmer_sim.h` models the mains, a faulty zero-cross detector, the
MCPWM timer and late interrupts, and measures each gate pulse against the true zero crossings.

## Link-only SDK (`dist/sdks/<sdk>/`)

`link.rsp` holds pure `riscv32-esp-elf-ld` arguments relative to the SDK root; run
`bin/riscv32-esp-elf-ld @link.rsp -o firmware.elf` from that directory. The line `manifest/device_manifest.o`
(before the first archive) is the slot for the generated manifest; the shipped placeholder has no symbols, so the
weak empty manifest applies and the relink reproduces the Core image. `tests/device_manifest_all12.{c,o}` is a
golden manifest selecting all 12 wrappers. `sdk-manifest.json` carries chip, radio, stdlib_fingerprint,
mquickjs_bc_version, abi_version, bin_bytes, ld_rel_path, elf2image arguments, the flash layout, VM capacities, limits and
`features` (`light_link`; `ac_dimmer` on chips with MCPWM), which `matterforge` and the web IDE check before they link;
`verify.json` records the standalone relink check.
