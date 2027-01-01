/*
 * Unified streaming OTA engine. Every transport (Matter BDX via MfOtaImageProcessor, HTTP POST /api/ota) feeds the
 * same mutex-guarded state machine, which accepts ONLY Ed25519-signed payloads:
 *
 *   MTLG  logic.lbc (144 B header)                      -> inactive logic slot (live reload or reboot)
 *   MFFW  mf_ota_header_t + firmware.bin                -> next ota_N app partition
 *   MFOT  mf_ota_header_t + firmware.bin + MTLG         -> next ota_N + inactive logic slot bound to that ota_N
 *
 * A raw 0xE9 firmware.bin is rejected on its first byte. Header fields (magic, header_len, abi, chip, product,
 * ota_seq > max_seq, partition bounds) are validated before any flash is erased; the signature is verified while
 * streaming (no image buffer). A bad signature arms a 5 s cooldown against LAN flash-wear DoS.
 */
#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "esp_err.h"
#include "mf_abi.h"
#include "mf_logic.h"

#ifdef __cplusplus
extern "C" {
#endif

#define MF_OTA_BAD_SIG_COOLDOWN_MS 5000

typedef enum {
    MF_OTA_SRC_HTTP   = 1,
    MF_OTA_SRC_MATTER = 2,
} mf_ota_src_t;

typedef enum {
    MF_OTA_KIND_NONE  = 0,
    MF_OTA_KIND_LOGIC = 1, /* MTLG */
    MF_OTA_KIND_FW    = 2, /* MFFW */
    MF_OTA_KIND_COMBO = 3, /* MFOT */
} mf_ota_kind_t;

/* ---- Portable (no ESP-IDF calls; host unit-tested) ---- */

typedef struct {
    uint16_t chip_id;            /* CONFIG_IDF_FIRMWARE_CHIP_ID */
    uint16_t product_id;         /* mf_ota_get_product_id() */
    bool allow_wildcard_product; /* product_id 0 accepted (development verify key only) */
    uint32_t max_seq;            /* ota_seq must be strictly greater */
    size_t total_len;            /* bytes the transport announced (0 = unknown) */
    size_t fw_slot_size;         /* next ota_N partition size */
    size_t logic_slot_size;      /* logic_a/logic_b size */
} mf_ota_policy_t;

/* Validates a 128-byte MFFW/MFOT header against `p`. Returns 0 (copying it to `out`) or -1 with *err. */
int mf_ota_check_header(const uint8_t hdr[MF_OTA_HEADER_LEN], const mf_ota_policy_t *p, mf_ota_header_t *out,
                        const char **err);
/* First 16 bytes of the embedded firmware.bin: ESP image magic 0xE9 + chip_id. Returns 0 or -1 with *err. */
int mf_ota_check_fw_image(const uint8_t img16[16], uint16_t chip_id, const char **err);
/* Mask predicate for mf_logic_check_clusters(): `ctx` points at a uint32_t canonical cluster mask. */
bool mf_ota_cluster_in_mask(uint32_t cluster_id, void *ctx);

/* ---- Device engine ---- */

typedef struct {
    mf_ota_src_t src;
    mf_ota_kind_t kind;
    uint32_t ota_seq;     /* MTLG: bundle_seq */
    size_t bytes;
    int logic_slot;       /* MF_LOGIC_SLOT_NONE for MFFW */
    mf_logic_view_t view; /* verified + mapped logic (MTLG / MFOT) */
    uint8_t target_ota;   /* MF_LOGIC_BOUND_OTA_x of the new firmware (MFFW / MFOT) */
    bool reboot;          /* set by mf_ota_apply(): a restart is scheduled */
    bool live_reloaded;   /* set by mf_ota_apply(): MTLG hot-reloaded without a reboot */
} mf_ota_result_t;

typedef struct {
    /* Live-reloads a committed + mapped logic slot on vm_task. Returns ESP_OK, or an error with `msg` filled.
     * Sets *reboot when the bundle changes the Matter topology (activated on the next boot). */
    esp_err_t (*apply_slot)(int slot, const mf_logic_view_t *view, bool *reboot, char *msg, size_t msg_len);
} mf_ota_hooks_t;

/* Loads sw_ver / max_seq / product_id and resolves a firmware rollback of a previous apply. After mf_logic_init. */
esp_err_t mf_ota_init(const mf_ota_hooks_t *hooks);

/* Opens the single OTA session. `expected_len` = total payload bytes (Content-Length / Matter PayloadSize). */
esp_err_t mf_ota_begin(mf_ota_src_t src, size_t expected_len, const char **err);
esp_err_t mf_ota_write(const void *data, size_t len, const char **err);
/* All bytes received: finishes the streaming signature, esp_ota_end(), verifies the logic slot. */
esp_err_t mf_ota_finalize(mf_ota_result_t *out, const char **err);
/* Commits a finalized session (MTLG live reload, or boot partition + sw_ver + scheduled reboot). Closes it. */
esp_err_t mf_ota_apply(mf_ota_result_t *res, char *msg, size_t msg_len);
/* Drops the session (no-op when idle). */
void mf_ota_abort(void);
/* Drops the session only if it was opened by `src` (a transport never cancels another transport's session). */
void mf_ota_abort_src(mf_ota_src_t src);
/* ota_seq of the open session once its header was validated (MTLG: bundle_seq), else 0. */
uint32_t mf_ota_session_seq(void);

/* Call when a logic slot may have become Invalid. If it held the last update (MTLG), the SoftwareVersion from before
 * that update is reported again, as after a firmware rollback. */
void mf_ota_resolve_logic_rollback(void);

/* Version of the last applied update that was not rolled back (Matter BasicInformation SoftwareVersion), never 0. */
uint32_t mf_ota_get_sw_ver(void);
/* fctry mf/product_id, else CONFIG_DEVICE_PRODUCT_ID. */
uint16_t mf_ota_get_product_id(void);
uint32_t mf_ota_get_max_seq(void);
bool mf_ota_reboot_pending(void);
/* Remaining bad-signature cooldown (0 = none). */
uint32_t mf_ota_cooldown_ms(void);
const char *mf_ota_kind_name(mf_ota_kind_t kind);
/* Called once the running firmware passed the health gate (clears the sw_ver rollback bookkeeping). */
void mf_ota_firmware_confirmed(void);

#ifdef __cplusplus
}
#endif
