/*
 * Streaming OTA engine. Matter BDX (MfOtaImageProcessor), the only way for updates, feeds a mutex-guarded state machine,
 * which accepts ONLY Ed25519-signed payloads:
 *
 *   MFOT  mf_ota_header_t + firmware.bin + MTLG         -> next ota_N + inactive logic slot bound to that ota_N
 *
 * or an MFOT as the difference to the running firmware (MFD1, mf_delta.h), which is rebuilt while it arrives and then
 * goes the same way. Firmware or logic alone is not accepted.
 *
 * A raw 0xE9 firmware.bin is rejected on its first byte. Header fields (magic, header_len, abi, chip, product,
 * ota_seq > max_seq, partition bounds) are validated before any flash is erased; the signature is verified while
 * streaming (no image buffer). A bad signature arms a 5 s cooldown against flash wear.
 */
#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "esp_err.h"
#include "mf_abi.h"
#include "mf_delta.h"
#include "mf_logic.h"

#ifdef __cplusplus
extern "C" {
#endif

#define MF_OTA_BAD_SIG_COOLDOWN_MS 5000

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

/* Validates a 128-byte MFOT header against `p`. Returns 0 (copying it to `out`) or -1 with *err. */
int mf_ota_check_header(const uint8_t hdr[MF_OTA_HEADER_LEN], const mf_ota_policy_t *p, mf_ota_header_t *out,
                        const char **err);
/* First 16 bytes of the embedded firmware.bin: ESP image magic 0xE9 + chip_id. Returns 0 or -1 with *err. */
int mf_ota_check_fw_image(const uint8_t img16[16], uint16_t chip_id, const char **err);
/* mf_cluster_pred_t: `ctx` points at a uint32_t canonical cluster mask. */
bool mf_ota_cluster_in_mask(uint32_t cluster_id, void *ctx);

/* ---- Device engine ---- */

/* Loads sw_ver / max_seq / product_id and resolves a firmware rollback of a previous apply. After mf_logic_init. */
esp_err_t mf_ota_init(void);
/* With the bundle_seq of the logic that boots, after mf_ota_init() and before Matter starts. Firmware that was flashed
 * over USB has no version of its own, and NVS can still have the one from before: it takes that of its logic. */
void mf_ota_logic_selected(uint64_t bundle_seq);

/* Opens the single OTA session. `expected_len` = total payload bytes (Matter PayloadSize). */
esp_err_t mf_ota_begin(size_t expected_len, const char **err);
/* Takes *used bytes. With *more there is something left to do, even if all were taken: call again with the rest, after
 * giving other work a turn. A delta can rebuild megabytes from a few bytes, and writing those to flash takes seconds. */
esp_err_t mf_ota_write(const void *data, size_t len, size_t *used, bool *more, const char **err);
/* All bytes received: finishes the streaming signature, esp_ota_end(), verifies the logic slot. */
esp_err_t mf_ota_finalize(const char **err);
/* Commits a finalized session (boot partition + sw_ver) and schedules the reboot. Closes it. */
esp_err_t mf_ota_apply(char *msg, size_t msg_len);
/* Drops the session (no-op when idle). */
void mf_ota_abort(void);
/* ota_seq of the open session once its header was validated, else 0. */
uint32_t mf_ota_session_seq(void);

/* Version of the last applied update that was not rolled back, or of what was flashed over USB since (Matter
 * BasicInformation SoftwareVersion), never 0. */
uint32_t mf_ota_get_sw_ver(void);
/* fctry mf/product_id, else CONFIG_DEVICE_PRODUCT_ID. */
uint16_t mf_ota_get_product_id(void);
/* Called once the running firmware passed the health gate (clears the sw_ver rollback bookkeeping). */
void mf_ota_firmware_confirmed(void);

#ifdef __cplusplus
}
#endif
