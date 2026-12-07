# ESP32-C6 esp_matter 1.6.1 size benchmark

ESP-IDF v5.5.3 (`espressif/idf:v5.5.3`), `espressif/esp_matter` 1.6.1 from the IDF Component Registry,
app = root EP0 + one On/Off Light endpoint (`main/app_main.cpp`). Sizes are the `.bin` app image
(`idf.py size` / `size-components` reports in `out/<spec>/`). The production 4 MB OTA layout used by
the esp-matter examples has two 1920 KiB (0x1E0000 = 1,966,080 B) app slots.

## Main matrix

| build | .bin bytes | MiB | Δ | headroom in 1920 KiB slot | IRAM .text | static .data+.bss |
|---|---:|---:|---:|---:|---:|---:|
| wifi-default | 1,983,264 | 1.891 | | **−17,184 B (does not fit)** | 138,974 | 96,740 |
| wifi-default + mquickjs | 2,114,256 | 2.016 | +130,992 | −148,176 B | 138,974 | 96,740 |
| **wifi-tuned** | 1,488,912 | 1.420 | | 477,168 B | 124,860 | 82,900 |
| wifi-tuned + mquickjs | 1,603,408 | 1.529 | +114,496 | 362,672 B | 124,860 | 82,900 |
| wifi-tuned + mquickjs + 12 clusters | 1,688,032 | 1.610 | +84,624 | 278,048 B | 124,860 | 87,660 |
| **thread-tuned** | 1,401,888 | 1.337 | | 564,192 B | 84,896 | 89,140 |
| thread-tuned + mquickjs | 1,516,672 | 1.446 | +114,784 | 449,408 B | 84,896 | 89,140 |
| thread-tuned + mquickjs + 12 clusters | 1,601,536 | 1.527 | +84,864 | 364,544 B | 84,900 | 93,900 |

DIRAM used (static): wifi-tuned 207,760 B (45.95 %), thread-tuned 174,036 B (38.49 %),
wifi 12-cluster+mqjs 212,520 B, thread 12-cluster+mqjs 178,800 B (of 452,112 B).

## Why the earlier build was 1.74 MB

`wifi-default` with `-Os` is **1,730,256 B** (1.73 MB) — the earlier ~1.74 MB image. A registry consumer of
esp_matter 1.6.1 gets every one of the 141 `CONFIG_SUPPORT_*_CLUSTER` options enabled, INFO-level CHIP and IDF
logging compiled in, full assert/`ESP_ERROR_CHECK` strings and every NimBLE role/service. (Without the `-Os`
that esp-matter's example CMakeLists appends, IDF's default `-Og` gives 1,983,264 B, which does not fit an
OTA slot.) Espressif's own `examples/light` settings only remove clusters (−51.2 KiB → 1,677,872 B); the
~1.4 MB figure is reached only with the logging/string levers below, or with Thread.

The largest single hidden cost is string literals: the linker merges every `.rodata.str1.*` section into
the first object that has one, so `idf.py size-components` reports them as `libesp_app_format.a`
(146.3 KiB at -Os) and, after the string levers, `libefuse.a` (66.4 KiB). That bucket is log + assert
format strings, not either library.

## Cumulative lever ladder (Wi-Fi, ordered; `scripts/lever-ladder.sh`)

| step | lever (levers/*.defaults) | .bin bytes | Δ bytes | Δ KiB |
|---|---|---:|---:|---:|
| 0 | wifi-default (IDF `-Og`) | 1,983,264 | | |
| 1 | `CONFIG_COMPILER_OPTIMIZATION_SIZE=y` | 1,730,256 | −253,008 | −247.1 |
| 2 | Espressif light list: 118 × `CONFIG_SUPPORT_*_CLUSTER=n` | 1,677,872 | −52,384 | −51.2 |
| 3 | `CONFIG_ENABLE_CHIP_SHELL=n` | 1,677,872 | 0 | 0.0 |
| 4 | + Level, Color, Groupcast clusters off, `CONFIG_CHIP_ENABLE_GROUPCAST=n` | 1,666,960 | −10,912 | −10.7 |
| 5 | `CONFIG_CHIP_LOG_DEFAULT_LEVEL_ERROR=y` | 1,634,080 | −32,880 | −32.1 |
| 6 | `CONFIG_LOG_DEFAULT_LEVEL_WARN=y` + `CONFIG_LOG_MAXIMUM_EQUALS_DEFAULT=y` | 1,608,768 | −25,312 | −24.7 |
| 7 | `CONFIG_COMPILER_OPTIMIZATION_ASSERTIONS_SILENT=y` + `..._CHECKS_SILENT=y` | 1,539,712 | −69,056 | −67.4 |
| 8 | `ESP_ERR_TO_NAME_LOOKUP=n`, `CHIP_CONFIG_IM_PRETTY_PRINT=n`, `MBEDTLS_ERROR_STRINGS=n` | 1,511,248 | −28,464 | −27.8 |
| 9 | NimBLE: no central/observer/5.0/SIG services, 1 connection, log NONE | 1,497,968 | −13,280 | −13.0 |
| 10 | Wi-Fi: no enterprise/OWE/GMAC, no DHCP server | 1,488,928 | −9,040 | −8.8 |
| = | `wifi-tuned` (same levers + `MAX_DYNAMIC_ENDPOINT_COUNT=2`) | 1,488,912 | | |

Unused clusters total (steps 2+4, ~121 of 141 options): −63,296 B (−61.8 KiB). The shell costs 0 here
because nothing calls `esp_matter::console::init()`; the examples do call it.

## One-off experiments (on top of the tuned profile)

| experiment | result | Δ bytes | Δ KiB |
|---|---|---:|---:|
| `CONFIG_CHIP_LOG_DEFAULT_LEVEL_NONE=y` (no ChipLogError either) | 1,445,440 | −43,472 | −42.5 |
| `CONFIG_ENABLE_OTA_REQUESTOR=n` + OTA requestor cluster off | 1,441,008 | −47,904 | −46.8 |
| `CONFIG_LIBC_NEWLIB_NANO_FORMAT=y` | 1,509,248 | **+20,336** | +19.9 |
| LTO for esp_matter + main only (`BENCH_LTO=matter`), Wi-Fi | 1,435,328 | −53,584 | −52.3 |
| LTO for esp_matter + main only, Thread | 1,348,400 | −53,488 | −52.2 |
| `CONFIG_OPENTHREAD_MTD=y` (end device instead of FTD), Thread | 1,327,808 | −74,080 | −72.3 |
| whole-program LTO (`BENCH_LTO=1`) | **fails**: ltrans "section type conflict" in IDF `panic.c` / `lp_timer_hal.c` | | |
| `CONFIG_DISABLE_READ_CLIENT=y` | **fails**: `'ReadClient' has not been declared` in `esp_matter_client.h` | | |
| `CONFIG_SUPPORT_BINDING_CLUSTER=n` / `..._OTA_SOFTWARE_UPDATE_PROVIDER_CLUSTER=n` | **fails**: esp_matter references `Binding::Manager` / OTA-provider callbacks unconditionally | | |

LTO notes: IDF's top-level `CMakeLists.txt` always adds `-fno-lto` to the link, and the gcc driver then
omits the LTO plugin even if `-flto` follows, so `-flto` silently does nothing (1,488,704 B, no `ltrans`
objects in the map) until `-fno-lto` is removed from the elf's `LINK_OPTIONS`. The esp_matter-only LTO
image links cleanly and IRAM placement is unchanged (124,862 B), but it has not been run on hardware.

## Wi-Fi-tuned vs Thread-tuned per archive (KiB; image = flash + IRAM + .data)

| archive | wifi-tuned | thread-tuned | Δ | RAM wifi | RAM thread |
|---|---:|---:|---:|---:|---:|
| libespressif__esp_matter.a (CHIP + esp_matter) | 454.2 | 439.5 | −14.7 | 46.2 | 46.7 |
| libble_app.a (BLE controller blob) | 228.9 | 228.9 | 0.0 | 0.6 | 0.6 |
| libopenthread.a | 0.0 | 197.2 | +197.2 | 0.0 | 21.2 |
| libnet80211.a | 142.1 | 0.0 | −142.1 | 11.7 | 0.0 |
| libpp.a | 104.9 | 0.0 | −104.9 | 5.8 | 0.0 |
| libmbedcrypto.a | 75.3 | 83.3 | +8.0 | 0.3 | 0.3 |
| liblwip.a | 71.0 | 67.9 | −3.0 | 2.5 | 2.6 |
| libefuse.a (= merged string literals) | 66.4 | 64.3 | −2.1 | 0.1 | 0.1 |
| libbt.a (NimBLE host) | 63.9 | 63.9 | 0.0 | 0.5 | 0.5 |
| libwpa_supplicant.a | 41.0 | 0.0 | −41.0 | 1.2 | 0.0 |
| libesp_hw_support.a | 30.6 | 30.8 | +0.2 | 3.0 | 3.0 |
| libphy.a | 30.2 | 29.1 | −1.1 | 1.0 | 1.0 |
| libieee802154.a | 0.0 | 8.4 | +8.4 | 0.0 | 3.6 |
| libesp_wifi.a | 4.0 | 0.0 | −4.0 | 0.5 | 0.0 |
| **total** | 1452.2 | 1368.0 | −84.2 | 80.6 | 86.7 |

Wi-Fi stack (net80211 + pp + wpa_supplicant + esp_wifi) = 292.0 KiB, all of which the linker drops in
the Thread build (`ESP_WIFI_ENABLED` has no prompt on C6; `ENABLE_WIFI_STATION=n` is enough).
OpenThread FTD + 802.15.4 = 205.6 KiB. BLE commissioning (controller + NimBLE + btbb) = 297.6 KiB in both.
mquickjs = 107.3 KiB (`libmquickjs.a`) + 4.0 KiB of strings. The 12 residential clusters add 75.3 KiB of
esp_matter code + 6.9 KiB of strings and 4.6 KiB of RAM.

## Kconfig facts verified against the sources

- There are no `CONFIG_CHIP_PROGRESS_LOGGING` / `_DETAIL_` / `_AUTOMATION_` / `_ERROR_LOGGING` options.
  `CHIP_{ERROR,PROGRESS,DETAIL,AUTOMATION}_LOGGING` are derived in esp_matter's generated
  `core/CHIPBuildConfig.h` from the `CONFIG_CHIP_LOG_DEFAULT_LEVEL` choice
  (`..._EQUALS_LOG_DEFAULT_LEVEL` default, `NONE`, `ERROR`, `PROGRESS`, `DETAIL`, `AUTOMATION`).
- `CONFIG_CHIP_ENABLE_DNSSD_SRP` does not exist. Wi-Fi uses the CHIP minimal mDNS responder
  (`CONFIG_USE_MINIMAL_MDNS=y`, default); Thread advertises through OpenThread SRP (`USE_MINIMAL_MDNS=n`).
- `CONFIG_USE_BLE_ONLY_FOR_COMMISSIONING` already defaults to `y` (runtime BLE de-init; no size effect).
- `CONFIG_LOG_MAXIMUM_EQUALS_DEFAULT` already defaults to `y`.
- `CONFIG_BT_NIMBLE_GATT_CLIENT` disappears once `CONFIG_BT_NIMBLE_ROLE_CENTRAL=n`.

## Build cache performance

| build | compile s | ccache |
|---|---:|---|
| first wifi-default (cold, fresh volumes) | ~177 (CMakeCache → .elf mtimes) | 0 / 1,763 hits |
| wifi-default, fresh build dir, forced recompile (`CCACHE_RECACHE=1`) | 181 | cold |
| wifi-default, fresh build dir, warm cache | 23 | 1,762 / 1,763 (99.94 %, direct mode) |
| +mqjs / +12clusters / cluster-only variants | 37–60 | 97.4–99.8 % |
| first thread-tuned (OpenThread never compiled before) | 98 | 67.6 % |
| global macro changes (log level, silent asserts) | 79–107 | 21–73 % |

A warm build into a brand-new build directory hits 99.94 %, so the cache is shared across all profiles.
