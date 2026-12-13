/* CHIP pool sizes for the RAM-constrained ESP32-H2 Core (CONFIG_CHIP_PROJECT_CONFIG, sdkconfig.defaults.core.esp32h2).
 * Values from esp-matter's "Decrease pools size in Matter stack" guide; subscription/read limits keep the CHIP
 * defaults (CHIP_CONFIG_MAX_FABRICS * 3 / * 1), which certification requires. */
#pragma once

#define CHIP_CONFIG_SECURE_SESSION_POOL_SIZE 16
#define CHIP_CONFIG_UNAUTHENTICATED_CONNECTION_POOL_SIZE 2
#define CHIP_CONFIG_DEVICE_MAX_ACTIVE_DEVICES 1
#define CHIP_CONFIG_DEVICE_MAX_ACTIVE_CASE_CLIENTS 1
#define CHIP_IM_MAX_NUM_COMMAND_HANDLER 2
#define CHIP_IM_MAX_NUM_WRITE_HANDLER 2
#define CHIP_IM_MAX_NUM_TIMED_HANDLER 2
#define CHIP_IM_MAX_REPORTS_IN_FLIGHT 2
#define CHIP_IM_SERVER_MAX_NUM_DIRTY_SET 4
