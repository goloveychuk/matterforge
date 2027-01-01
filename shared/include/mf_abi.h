#pragma once

#include <stdint.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

/* =========================================================================
 * 1. Link-Time Cluster Manifest ABI (device_manifest.o <-> core_dispatch.cpp)
 * ========================================================================= */

typedef void *(*mf_cluster_create_fn)(void *endpoint, void *config);

typedef struct {
    uint32_t cluster_id;            /* Matter Cluster ID (e.g. 0x0006) */
    const char *name;               /* NUL-terminated ASCII slug */
    mf_cluster_create_fn create_fn; /* Pointer to wrap_<cluster> in libcluster_wrappers.a */
} mf_cluster_reg_t;

extern const mf_cluster_reg_t g_device_clusters[];
extern const uint32_t g_device_cluster_count;

/* =========================================================================
 * 2. Logic Bundle Binary Format (logic.lbc in logic_a/logic_b, subtype 0x41)
 * ========================================================================= */

#define MF_LOGIC_MAGIC        0x474C544Du /* "MTLG" little-endian */
#define MF_LOGIC_ABI_VERSION  0x00010000u /* 1.0 */
#define MF_LOGIC_HEADER_LEN   144u
#define MF_LOGIC_SIGNED_OFF   72u         /* Ed25519 signature covers [72 .. total_len) */

#define MF_LOGIC_FLAG_BRIDGE  (1u << 0)

typedef struct __attribute__((packed)) {
    uint8_t  magic[4];              /* 0..4:   'M','T','L','G' */
    uint32_t header_len;            /* 4..8:   144 */
    uint8_t  signature[64];         /* 8..72:  Ed25519 over [72 .. total_len) */
    /* --- Signed region starts at offset 72 --- */
    uint32_t abi_version;           /* 72..76: MF_LOGIC_ABI_VERSION */
    uint64_t bundle_seq;            /* 76..84: Strictly monotonic anti-rollback counter */
    uint32_t total_len;             /* 84..88: Total bytes in bundle */
    uint16_t mquickjs_bc_version;   /* 88..90: Must match JS_BYTECODE_VERSION */
    uint16_t flags;                 /* 90..92: Bit 0 = bridge_enabled */
    uint8_t  stdlib_fingerprint[8]; /* 92..100: SHA-256[0..8] of generated 32-bit stdlib */
    uint8_t  topology_hash[16];     /* 100..116: SHA-256[0..16] of Matter topology */
    uint32_t config_offset;         /* 116..120: Section 1 (XIP) */
    uint32_t config_len;            /* 120..124 */
    uint32_t routes_offset;         /* 124..128: Section 2 (XIP) */
    uint32_t routes_len;            /* 128..132 */
    uint32_t bytecode_offset;       /* 132..136: Section 3 (RAM-relocated mqjs -m32) */
    uint32_t bytecode_len;          /* 136..140 */
    uint32_t reserved;              /* 140..144: 0 */
} mf_logic_header_t;

_Static_assert(sizeof(mf_logic_header_t) == MF_LOGIC_HEADER_LEN, "mf_logic_header_t must be 144 bytes");

/* Bus kinds in Section 1 (config) */
typedef enum {
    MF_BUS_GPIO_IN  = 1,
    MF_BUS_GPIO_OUT = 2,
    MF_BUS_I2C      = 3,
    MF_BUS_PWM      = 4,
    MF_BUS_ADC      = 5,
    MF_BUS_UART     = 6,
    MF_BUS_RMT_TX   = 7,
    MF_BUS_RMT_LED  = 8,
    MF_BUS_AC_DIMMER = 9,
} mf_bus_kind_t;

/* Route source kinds in Section 2 (routes) */
typedef enum {
    MF_SRC_GPIO_CLICK     = 1,
    MF_SRC_MATTER_ATTR    = 2,
    MF_SRC_TIMER_INTERVAL = 3,
    MF_SRC_UART_FRAME     = 4,
    MF_SRC_DRIVER_POLL    = 5,
} mf_route_source_kind_t;

typedef struct __attribute__((packed)) {
    uint16_t source_id;
    uint8_t  source_kind;
    uint8_t  cluster;    /* matter_attr: 1 + index of the watched cluster in the endpoint's cluster_ids, 0 = not named */
    uint16_t handler_id;
    uint16_t param;
} mf_route_entry_t;

_Static_assert(sizeof(mf_route_entry_t) == 8, "mf_route_entry_t must be 8 bytes");

/* EventBus Origins for Echo-Loop Prevention */
typedef enum {
    MF_ORIGIN_BOOT_RESTORE   = 0,
    MF_ORIGIN_MATTER_IM      = 1,
    MF_ORIGIN_HARDWARE       = 2,
    MF_ORIGIN_JS_LAMBDA_BASE = 0x1000, /* + handler_id */
} mf_origin_t;

#define MF_EVENT_MAX_HOPS 4u

/* =========================================================================
 * 3. Unified Signed OTA Envelope (MFFW / MFOT — 128 bytes)
 *    All OTA transports (Matter BDX 0x1BEEF11E payload & HTTP POST /api/ota)
 *    accept ONLY Ed25519-signed MFFW or MFOT payloads, whole or as a delta
 *    (MFD1: crates/mf-bundle/src/delta.rs, components/logic_loader/mf_delta.h).
 * ========================================================================= */

#define MF_OTA_MAGIC_FW       0x5746464Du /* "MFFW" — signed firmware.bin */
#define MF_OTA_MAGIC_COMBO    0x544F464Du /* "MFOT" — signed firmware.bin + embedded MTLG */
#define MF_OTA_HEADER_LEN     128u
#define MF_OTA_SIGNED_OFF     72u         /* Ed25519 covers [72 .. header_len + fw_len + logic_len) */

typedef struct __attribute__((packed)) {
    uint8_t  magic[4];            /* 0..4:   'M','F','F','W' or 'M','F','O','T' */
    uint32_t header_len;          /* 4..8:   128 */
    uint8_t  signature[64];       /* 8..72:  Ed25519 over [72 .. total_len) */
    /* --- Signed region starts at offset 72 --- */
    uint32_t abi_version;         /* 72..76: MF_LOGIC_ABI_VERSION (0x00010000) */
    uint32_t ota_seq;             /* 76..80: Strictly monotonic u32 (also Matter SoftwareVersion) */
    uint16_t chip_id;             /* 80..82: ESP chip ID (0x000D=ESP32-C6, 0x0005=C3, 0x0010=H2, 0x0009=S3) */
    uint16_t product_id;          /* 82..84: Matter ProductID (0 = wildcard only with dev pubkey) */
    uint32_t fw_len;              /* 84..88: Raw 0xE9 ESP-IDF firmware.bin length (0 if none) */
    uint32_t logic_len;           /* 88..92: Embedded MTLG bundle length (0 for MFFW) */
    uint8_t  fw_stdlib_fp[8];     /* 92..100: Target firmware stdlib_fingerprint */
    uint32_t fw_cluster_mask;     /* 100..104: Bitmask of starter clusters linked in fw */
    uint8_t  reserved[24];        /* 104..128: 0 */
} mf_ota_header_t;

_Static_assert(sizeof(mf_ota_header_t) == MF_OTA_HEADER_LEN, "mf_ota_header_t must be 128 bytes");

#ifdef __cplusplus
}
#endif
