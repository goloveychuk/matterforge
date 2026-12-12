# MatterForge Core firmware (v1)

ESP-IDF v5.5.3 + `espressif/esp_matter` 1.6.1 + bellard/mquickjs. The Core is shipped to users only as a
link-only SDK (`scripts/package-sdk.sh`); `matterforge build` relinks it with a generated `device_manifest.o`.

```sh
scripts/build-core.sh esp32c6-wifi          # esp32c6-wifi | esp32c6-thread | esp32c6-thread-mtd
scripts/package-sdk.sh esp32c6-wifi         # -> dist/sdks/esp32c6-wifi (+ standalone relink verification)
```

The sdkconfig is regenerated on every build from `sdkconfig.defaults` → the proven bench fragments
(`../bench/sdkconfig.defaults.{wifi,tuned,wifi_tuned,thread_tuned}`, `../bench/levers/X_ot_mtd.defaults`) →
`sdkconfig.defaults.core` (12 starter clusters, bridged endpoints). Flash layout: `partitions_4mb.csv`
(DESIGN.md §3).

## Components

| component | role |
|---|---|
| `mf_abi` | header-only: `shared/include/mf_abi.h` + generated stdlib fingerprint |
| `cluster_wrappers` | `libcluster_wrappers.a`: `core_dispatch.cpp` (weak empty `g_device_clusters` / `g_device_cluster_count`) + one object per `wrap_*` |
| `hal_bridge` | 7 HAL primitives (gpio, i2c, pwm, adc, uart, rmt, kv); IRAM GPIO ISR → 16-byte events in a static DRAM queue |
| `mquickjs_rt` | mquickjs built from `../bench/components/mquickjs/upstream` + `shared/mquickjs/generated/mf_stdlib_32.h`; 19 `__mf.*` host functions; static 32 KB arena + 24 KB bytecode buffer; 50 ms interrupt watchdog |
| `logic_loader` | `logic.lbc` validation + Ed25519 (self-contained verifier), A/B slot state, health gate/rollback, HTTP push endpoint |
| `main` | `hw_irq_dispatch_task`, `matter_task` (aggregator EP1, bridged endpoints, Shadow Attribute Cache), `vm_task` (EventBus routing, timers, hot reload), `ota_storage_task` |

## Runtime contracts (beyond DESIGN.md)

**`__mf_dispatch(handlerId, arg)`** — route handler ids are 1-based. `handlerId 0` is reserved for
`__mf.after/every` timers (`arg` = timerId). Route `arg`: gpio_click → 1, matter_attr → new attribute value
(booleans as 0/1), uart_frame → bytes buffered, timer_interval/driver_poll → `nowMs()`. `matter_attr` routes
match `param` = attribute id (`0xFFFF` = any attribute of the endpoint). `timer_interval`/`driver_poll` routes
fire every `param` seconds.

**Budgets** — `__mf_dispatch` runs under a 50 ms interrupt watchdog; the bundle top level + `__mf_init()` get
250 ms. 3 watchdog trips invalidate the running bundle and the previous Valid slot takes over live.

**`__mf.nowMs()`** — milliseconds since boot modulo 2^30 (always a short int); compute deltas as
`(b - a) & 0x3FFFFFFF`.

**`__mf.matterInvoke`** — mapped to attribute writes with the lambda's origin: OnOff Off/On/Toggle, LevelControl
MoveToLevel(+WithOnOff), WindowCovering UpOrOpen/DownOrClose/StopMotion/GoToLiftPercentage, DoorLock
Lock/Unlock, Thermostat SetpointRaiseLower, ColorControl MoveToColorTemperature.

**Bus config blobs** (Section 1, `u8 cfg[cfg_len]`, little-endian, zero-extended so fields are append-only) —
see `components/hal_bridge/include/mf_hal.h` (`mf_cfg_gpio_in_t`, `mf_cfg_gpio_out_t`, `mf_cfg_i2c_t`,
`mf_cfg_pwm_t`, `mf_cfg_adc_t`, `mf_cfg_uart_t`, `mf_cfg_rmt_tx_t`, `mf_cfg_rmt_led_t`).

**Endpoints** — each config endpoint becomes a bridged node under the aggregator (EP1). Its EndpointId is stable
per slug (NVS `mf_ep`/`s<fnv1a32(slug)>`, monotonic `mf_ep`/`next_ep`). A bundle with a different
`topology_hash` is activated by a reboot; same-topology bundles hot-reload live.

**Verify key** — 32-byte Ed25519 public key in the `fctry` NVS partition, namespace `mf`, blob `logic_pubkey`.
Unprovisioned devices fall back (with a loud warning) to the public development key
`4e53d172c34ae763550612d23333b552e0d43bf27a9b6350ce61b0107031aae6`, whose RFC 8032 seed is
`SHA-256("matterforge-dev-logic-signing-key-v1")` (`CONFIG_MF_LOGIC_ALLOW_DEV_PUBKEY`, disable for production).

**Slot state** (NVS `mf_logic`) — `PendingVerify` → `Valid` after 30 s without a crash and with fewer than 3
watchdog trips; a crash while pending or more than 3 boot attempts → `Invalid` and rollback. Uploads must carry a
`bundle_seq` greater than every previously accepted one.

**HTTP** (port 80) — `GET /api/status` → JSON (chip, radio, firmware, stdlib_fingerprint, active_slot,
bundle_seq, slot states, free_heap, vm status, …). `POST /api/logic` with the raw `logic.lbc` body → streamed into
the inactive slot, verified, hot-reloaded: `200 {"ok":true,"slot":…,"bundle_seq":…,"reboot":false}` or
`400 {"ok":false,"error":"…"}`.

## Link-only SDK (`dist/sdks/<sdk>/`)

`link.rsp` holds pure `riscv32-esp-elf-ld` arguments relative to the SDK root; run
`bin/riscv32-esp-elf-ld @link.rsp -o firmware.elf` from that directory. The line `manifest/device_manifest.o`
(before the first archive) is the slot for the generated manifest; the shipped placeholder has no symbols, so the
weak empty manifest applies and the relink reproduces the Core image. `tests/device_manifest_all12.{c,o}` is a
golden manifest selecting all 12 wrappers. `sdk-manifest.json` carries chip, radio, stdlib_fingerprint,
mquickjs_bc_version, abi_version, bin_bytes, ld_rel_path, elf2image arguments and the flash layout;
`verify.json` records the standalone relink check.
