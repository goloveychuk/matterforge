/*
 * Signed logic bundle (logic.lbc) loader: header/section validation, Ed25519 verification, A/B slot state
 * with health gate + rollback + firmware-slot binding, and the HTTP endpoint (GET /api/status, POST /api/ota).
 * Every OTA transport goes through mf_ota.h.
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

/* Cluster availability predicate; NULL means "linked into the running firmware" (mf_core_has_cluster). */
typedef bool (*mf_cluster_pred_t)(uint32_t cluster_id, void *ctx);

/* Header-only checks (magic, header_len, total_len <= avail, abi, bytecode version, stdlib fingerprint,
 * section bounds): usable on the first 144 bytes of a stream before any flash is erased. `fingerprint` NULL =
 * the running firmware's stdlib. Returns 0 (copying the header into `out` when non-NULL) or -1 with *err. */
int mf_logic_check_header(const uint8_t *hdr144, size_t avail, const uint8_t fingerprint[8], mf_logic_header_t *out,
                          const char **err);

/* Walks Section 1 (config) and checks that every endpoint cluster_id satisfies `has`. Returns 0, or -1 with
 * *missing = the first unavailable cluster and *err set. */
int mf_logic_check_clusters(const uint8_t *config, size_t len, mf_cluster_pred_t has, void *ctx, uint32_t *missing,
                            const char **err);

/* Returns 0 and fills `out` when the image is a well-formed bundle signed by `pubkey` whose clusters are all
 * linked into the running firmware; otherwise returns -1 and sets *err to a static human-readable reason.
 * `avail` = readable bytes at `img` (partition size). */
int mf_logic_check_image(const uint8_t *img, size_t avail, const uint8_t pubkey[32], mf_logic_view_t *out,
                         const char **err);
/* Same, for a bundle that targets another firmware (MFOT): its stdlib fingerprint and cluster predicate. */
int mf_logic_check_image_ex(const uint8_t *img, size_t avail, const uint8_t pubkey[32], const uint8_t fingerprint[8],
                            mf_cluster_pred_t has, void *ctx, mf_logic_view_t *out, const char **err);

/* ---- Device slot management (logic_a / logic_b data partitions, subtype 0x41) ---- */

/* bound_ota: firmware image a slot belongs to. A slot bound to ota_N is only ever booted by ota_N, so a firmware
 * rollback (bootloader) atomically rolls the logic back too (MFOT installs bind their logic to the new image). */
#define MF_LOGIC_BOUND_ANY   0u
#define MF_LOGIC_BOUND_OTA_0 1u
#define MF_LOGIC_BOUND_OTA_1 2u

typedef struct {
    mf_slot_state_t state;
    uint64_t bundle_seq;
    uint8_t boot_attempts;
    uint8_t bound_ota; /* MF_LOGIC_BOUND_* (NVS bo0/bo1) */
} mf_slot_meta_t;

/* Loads the verify key (fctry NVS "mf"/"logic_pubkey", or the Kconfig dev key) and per-slot NVS metadata. */
esp_err_t mf_logic_init(void);
bool mf_logic_using_dev_key(void);
/* The 32-byte Ed25519 verify key (shared by logic bundles and MFFW/MFOT envelopes). */
const uint8_t *mf_logic_pubkey(void);

/* Boot-time selection with rollback: picks the newest Valid/PendingVerify slot bound to the running firmware
 * (or unbound) that verifies, counts a boot attempt for PendingVerify slots and invalidates slots that crashed or
 * exceeded the attempt limit. On success *slot is mapped and `out` stays valid until mf_logic_unmap(*slot). */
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
esp_err_t mf_logic_set_bound(int slot, uint8_t bound_ota);
const char *mf_logic_state_name(mf_slot_state_t state);

/* MF_LOGIC_BOUND_OTA_0/1 for the running app partition (MF_LOGIC_BOUND_ANY when not an ota_N image). */
uint8_t mf_logic_running_ota(void);
/* Slot may run on the running firmware (bound_ota is ANY or the running image). */
bool mf_logic_slot_bootable(int slot);
/* Neither slot holds a bundle header (blank device: nothing to health-check). */
bool mf_logic_slots_blank(void);
/* Highest bundle_seq ever accepted (anti-rollback floor for uploads). */
uint64_t mf_logic_max_seq(void);
size_t mf_logic_slot_size(void);
/* Verified XIP image of a currently mapped slot, or NULL. */
const uint8_t *mf_logic_mapped_image(int slot);

/* Streaming upload into the inactive slot. The slot is erased and recorded as Invalid with `bundle_seq` until
 * committed, so a half-written or uncommitted upload is never adopted at boot. */
esp_err_t mf_logic_upload_begin(size_t total_len, uint64_t bundle_seq, int *slot, const char **err);
esp_err_t mf_logic_upload_write(int slot, size_t offset, const void *data, size_t len);
/* Maps + fully verifies the uploaded slot (signature, `fingerprint` NULL = running stdlib, clusters via `has`,
 * bytecode_len <= CONFIG_MF_VM_BC_MAX_SIZE) and enforces anti-rollback (bundle_seq > every known seq). No metadata
 * change; unmaps on failure. */
esp_err_t mf_logic_upload_verify(int slot, const uint8_t fingerprint[8], mf_cluster_pred_t has, void *ctx,
                                 mf_logic_view_t *out, const char **err);
/* Marks a verified upload PendingVerify, bound to `bound_ota`, and raises the anti-rollback floor. */
esp_err_t mf_logic_upload_commit(int slot, uint64_t bundle_seq, uint8_t bound_ota);

/* ---- HTTP endpoint (CONFIG_MF_LOGIC_HTTP_ENABLE) ---- */

typedef struct {
    /* Appends extra `"key":value,` JSON members to the /api/status object; returns bytes written. */
    size_t (*status_extra)(char *buf, size_t len);
} mf_logic_http_hooks_t;

esp_err_t mf_logic_http_start(const mf_logic_http_hooks_t *hooks);

#ifdef __cplusplus
}
#endif
