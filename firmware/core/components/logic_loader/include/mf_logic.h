/*
 * Signed logic bundle (logic.lbc) loader: header/section validation, Ed25519 verification, A/B slot state
 * with health gate + rollback, and the HTTP push endpoint (GET /api/status, POST /api/logic).
 */
#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "esp_err.h"
#include "mf_abi.h"

#ifdef __cplusplus
extern "C" {
#endif

/* Must equal mquickjs JS_BYTECODE_VERSION for 32-bit targets (JS_BYTECODE_VERSION_32 | ((JSW & 8) << 12)) */
#define MF_MQJS_BC_VERSION 0x0001u

#define MF_LOGIC_SLOT_COUNT 2
#define MF_LOGIC_SLOT_NONE  (-1)

typedef enum {
    MF_SLOT_EMPTY          = 0,
    MF_SLOT_PENDING_VERIFY = 1,
    MF_SLOT_VALID          = 2,
    MF_SLOT_INVALID        = 3,
} mf_slot_state_t;

/* Zero-copy view of a verified bundle. All pointers reference memory-mapped flash (XIP). */
typedef struct {
    const mf_logic_header_t *hdr;
    const uint8_t *config;
    size_t config_len;
    const uint8_t *routes;
    size_t routes_len;
    const uint8_t *bytecode;
    size_t bytecode_len;
    uint64_t bundle_seq;
} mf_logic_view_t;

/* ---- Portable (no ESP-IDF calls): structural checks + version checks + Ed25519 over [72 .. total_len) ---- */

/* Returns 0 and fills `out` when the image is a well-formed bundle signed by `pubkey`; otherwise returns -1
 * and sets *err to a static human-readable reason. `avail` = readable bytes at `img` (partition size). */
int mf_logic_check_image(const uint8_t *img, size_t avail, const uint8_t pubkey[32], mf_logic_view_t *out,
                         const char **err);

/* ---- Device slot management (logic_a / logic_b data partitions, subtype 0x41) ---- */

typedef struct {
    mf_slot_state_t state;
    uint64_t bundle_seq;
    uint8_t boot_attempts;
} mf_slot_meta_t;

/* Loads the verify key (fctry NVS "mf"/"logic_pubkey", or the Kconfig dev key) and per-slot NVS metadata. */
esp_err_t mf_logic_init(void);
bool mf_logic_using_dev_key(void);

/* Boot-time selection with rollback: picks the newest Valid/PendingVerify slot that verifies, counts a boot
 * attempt for PendingVerify slots and invalidates slots that crashed or exceeded the attempt limit.
 * On success *slot is mapped and `out` stays valid until mf_logic_unmap(*slot). */
esp_err_t mf_logic_select_boot(int *slot, mf_logic_view_t *out, const char **err);

/* Maps + verifies one slot (keeps the mapping until mf_logic_unmap). */
esp_err_t mf_logic_map(int slot, mf_logic_view_t *out, const char **err);
void mf_logic_unmap(int slot);

int mf_logic_active_slot(void);
void mf_logic_set_active(int slot);
mf_slot_meta_t mf_logic_slot_meta(int slot);
esp_err_t mf_logic_set_state(int slot, mf_slot_state_t state);
/* Health gate passed: PendingVerify -> Valid, boot_attempts = 0 */
esp_err_t mf_logic_mark_healthy(int slot);
const char *mf_logic_state_name(mf_slot_state_t state);

/* Streaming upload into the inactive slot */
esp_err_t mf_logic_upload_begin(size_t total_len, int *slot, const char **err);
esp_err_t mf_logic_upload_write(int slot, size_t offset, const void *data, size_t len);
/* Verifies, enforces anti-rollback (bundle_seq > every known seq), marks PendingVerify and maps the slot. */
esp_err_t mf_logic_upload_commit(int slot, mf_logic_view_t *out, const char **err);

/* ---- HTTP push endpoint ---- */

typedef struct {
    /* Live-reloads `slot` (already committed + mapped). Returns ESP_OK, or an error with `msg` filled. When
     * *reboot is set the new bundle changes the Matter topology and the device restarts after replying. */
    esp_err_t (*apply_slot)(int slot, const mf_logic_view_t *view, bool *reboot, char *msg, size_t msg_len);
    /* Appends extra `"key":value,` JSON members to the /api/status object; returns bytes written. */
    size_t (*status_extra)(char *buf, size_t len);
} mf_logic_http_hooks_t;

esp_err_t mf_logic_http_start(const mf_logic_http_hooks_t *hooks);

#ifdef __cplusplus
}
#endif
