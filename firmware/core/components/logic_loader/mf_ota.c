/* Unified streaming OTA engine: MTLG / MFFW / MFOT state machine shared by Matter BDX and HTTP (see mf_ota.h). */
#include <inttypes.h>
#include <stdio.h>
#include <string.h>

#include "esp_log.h"
#include "esp_ota_ops.h"
#include "esp_partition.h"
#include "esp_system.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/semphr.h"
#include "nvs.h"
#include "nvs_flash.h"
#include "sdkconfig.h"

#include "mf_cluster_wrappers.h"
#include "mf_ed25519.h"
#include "mf_ota.h"

static const char *TAG = "mf_ota";

#define NS          "mf_ota"
#define FCTRY_LABEL "fctry"
#define FCTRY_NS    "mf"
#define REBOOT_DELAY_MS 1000

#ifndef CONFIG_DEVICE_PRODUCT_ID
#define CONFIG_DEVICE_PRODUCT_ID 0x8000
#endif

typedef enum {
    ST_IDLE = 0,
    ST_HEADER,    /* accumulating the outer MTLG (144 B) / MFFW|MFOT (128 B) header */
    ST_FW,        /* streaming firmware.bin into the next ota_N */
    ST_LOGIC_HDR, /* MFOT: accumulating the embedded MTLG header */
    ST_LOGIC,     /* streaming the MTLG bundle into the inactive logic slot */
    ST_DONE,      /* every byte received */
    ST_FINALIZED, /* verified, waiting for mf_ota_apply() */
    ST_APPLYING,  /* vm_task live reload in progress (engine mutex released, session still busy) */
} ota_state_t;

static SemaphoreHandle_t s_mutex;
static mf_ota_hooks_t s_hooks;
static bool s_loaded;
static uint32_t s_sw_ver = 1;
static uint32_t s_max_seq;
static uint16_t s_product_id = CONFIG_DEVICE_PRODUCT_ID;
static int64_t s_cooldown_until_us;
static bool s_reboot_pending;

static struct {
    ota_state_t st;
    mf_ota_src_t src;
    mf_ota_kind_t kind;
    size_t expected, received;
    uint8_t hdr[MF_LOGIC_HEADER_LEN]; /* outer header (also the MFOT inner MTLG header) */
    size_t hdr_fill, hdr_need;
    mf_ota_header_t ota;
    mf_logic_header_t logic;
    mf_ed25519_verify_ctx_t ed;
    const esp_partition_t *fw_part;
    esp_ota_handle_t fw_handle;
    bool fw_open;
    size_t fw_done;
    uint8_t fw_head[16];
    int logic_slot;
    size_t logic_done, logic_len;
    mf_logic_view_t view;
} s;

/* ---------------------------------------------------------------- persistent state */

static void load_product_id(void)
{
    nvs_handle_t h;
    esp_err_t err = nvs_open_from_partition(FCTRY_LABEL, FCTRY_NS, NVS_READONLY, &h);
    if (err == ESP_ERR_NVS_NOT_INITIALIZED || err == ESP_ERR_NVS_PART_NOT_FOUND) {
        nvs_flash_init_partition(FCTRY_LABEL);
        err = nvs_open_from_partition(FCTRY_LABEL, FCTRY_NS, NVS_READONLY, &h);
    }
    if (err != ESP_OK) return;
    uint16_t pid;
    if (nvs_get_u16(h, "product_id", &pid) == ESP_OK && pid != 0) s_product_id = pid;
    nvs_close(h);
}

static void ensure_loaded(void)
{
    if (s_loaded) return;
    if (!s_mutex) s_mutex = xSemaphoreCreateMutex();
    nvs_handle_t h;
    if (nvs_open(NS, NVS_READONLY, &h) == ESP_OK) {
        nvs_get_u32(h, "sw_ver", &s_sw_ver);
        nvs_get_u32(h, "max_seq", &s_max_seq);
        nvs_close(h);
    }
    if (s_sw_ver == 0) s_sw_ver = 1; /* Matter SoftwareVersion 0 would make every provider image "newer" */
    load_product_id();
    s.logic_slot = MF_LOGIC_SLOT_NONE;
    s_loaded = true;
}

uint32_t mf_ota_get_sw_ver(void)
{
    ensure_loaded();
    return s_sw_ver;
}

uint16_t mf_ota_get_product_id(void)
{
    ensure_loaded();
    return s_product_id;
}

uint32_t mf_ota_get_max_seq(void)
{
    ensure_loaded();
    return s_max_seq;
}

bool mf_ota_reboot_pending(void)
{
    return s_reboot_pending;
}

uint32_t mf_ota_cooldown_ms(void)
{
    int64_t left = s_cooldown_until_us - esp_timer_get_time();
    return left > 0 ? (uint32_t)(left / 1000) + 1 : 0;
}

const char *mf_ota_kind_name(mf_ota_kind_t kind)
{
    switch (kind) {
    case MF_OTA_KIND_LOGIC: return "MTLG";
    case MF_OTA_KIND_FW: return "MFFW";
    case MF_OTA_KIND_COMBO: return "MFOT";
    default: return "none";
    }
}

esp_err_t mf_ota_init(const mf_ota_hooks_t *hooks)
{
    ensure_loaded();
    if (hooks) s_hooks = *hooks;

    /* A previous MFFW/MFOT apply recorded the image it switched to: if the bootloader rolled back (crash or
     * esp_ota_mark_app_invalid_rollback_and_reboot), report the old SoftwareVersion again. */
    nvs_handle_t h;
    uint8_t pend = MF_LOGIC_BOUND_ANY;
    uint32_t prev = 1;
    if (nvs_open(NS, NVS_READWRITE, &h) != ESP_OK) return ESP_OK;
    nvs_get_u8(h, "pend_ota", &pend);
    nvs_get_u32(h, "prev_sw", &prev);
    if (pend != MF_LOGIC_BOUND_ANY) {
        uint8_t running = mf_logic_running_ota();
        esp_ota_img_states_t st = ESP_OTA_IMG_UNDEFINED;
        esp_ota_get_state_partition(esp_ota_get_running_partition(), &st);
        if (running != pend) {
            ESP_LOGW(TAG, "firmware update to ota_%u was rolled back: SoftwareVersion %" PRIu32 " -> %" PRIu32,
                     pend - 1, s_sw_ver, prev ? prev : 1);
            s_sw_ver = prev ? prev : 1;
            nvs_set_u32(h, "sw_ver", s_sw_ver);
            nvs_erase_key(h, "pend_ota");
        } else if (st != ESP_OTA_IMG_PENDING_VERIFY && st != ESP_OTA_IMG_NEW) {
            nvs_erase_key(h, "pend_ota");
        }
        nvs_commit(h);
    }
    nvs_close(h);
    ESP_LOGI(TAG, "SoftwareVersion %" PRIu32 ", max ota_seq %" PRIu32 ", ProductID 0x%04x", s_sw_ver, s_max_seq,
             s_product_id);
    return ESP_OK;
}

void mf_ota_resolve_logic_rollback(void)
{
    ensure_loaded();
    nvs_handle_t h;
    if (nvs_open(NS, NVS_READWRITE, &h) != ESP_OK) return;
    xSemaphoreTake(s_mutex, portMAX_DELAY);
    uint32_t seq = 0, prev = 1;
    nvs_get_u32(h, "logic_sw", &seq);
    nvs_get_u32(h, "logic_prev", &prev);
    for (int i = 0; seq && seq == s_sw_ver && i < MF_LOGIC_SLOT_COUNT; i++) {
        mf_slot_meta_t m = mf_logic_slot_meta(i);
        if (m.bundle_seq != seq || m.state != MF_SLOT_INVALID) continue;
        ESP_LOGW(TAG, "logic update was rolled back: SoftwareVersion %" PRIu32 " -> %" PRIu32, s_sw_ver, prev);
        s_sw_ver = prev;
        nvs_set_u32(h, "sw_ver", s_sw_ver);
        nvs_erase_key(h, "logic_sw");
        nvs_commit(h);
        break;
    }
    xSemaphoreGive(s_mutex);
    nvs_close(h);
}

void mf_ota_firmware_confirmed(void)
{
    nvs_handle_t h;
    if (nvs_open(NS, NVS_READWRITE, &h) != ESP_OK) return;
    if (nvs_erase_key(h, "pend_ota") == ESP_OK) nvs_commit(h);
    nvs_close(h);
}

/* ---------------------------------------------------------------- session helpers */

static void session_reset(void)
{
    if (s.fw_open) esp_ota_abort(s.fw_handle);
    if (s.logic_slot != MF_LOGIC_SLOT_NONE) {
        /* Still recorded as Invalid by mf_logic_upload_begin(): just drop the mapping */
        mf_logic_unmap(s.logic_slot);
    }
    memset(&s, 0, sizeof(s));
    s.logic_slot = MF_LOGIC_SLOT_NONE;
}

static esp_err_t fail(const char **err, const char *msg, bool bad_signature)
{
    *err = msg;
    if (bad_signature) {
        s_cooldown_until_us = esp_timer_get_time() + (int64_t)MF_OTA_BAD_SIG_COOLDOWN_MS * 1000;
        ESP_LOGE(TAG, "%s %s: %s (cooldown %d ms)", s.src == MF_OTA_SRC_MATTER ? "Matter" : "HTTP",
                 mf_ota_kind_name(s.kind), msg, MF_OTA_BAD_SIG_COOLDOWN_MS);
    } else {
        ESP_LOGW(TAG, "%s %s rejected: %s", s.src == MF_OTA_SRC_MATTER ? "Matter" : "HTTP", mf_ota_kind_name(s.kind),
                 msg);
    }
    session_reset();
    return bad_signature ? ESP_ERR_INVALID_CRC : ESP_FAIL;
}

static void restart_cb(void *arg)
{
    esp_restart();
}

static void schedule_reboot(void)
{
    static esp_timer_handle_t t;
    s_reboot_pending = true;
    const esp_timer_create_args_t args = {.callback = restart_cb, .name = "mf_ota_reboot"};
    if (!t && esp_timer_create(&args, &t) == ESP_OK) esp_timer_start_once(t, REBOOT_DELAY_MS * 1000);
}

static uint8_t bound_of(const esp_partition_t *p)
{
    if (p->subtype == ESP_PARTITION_SUBTYPE_APP_OTA_0) return MF_LOGIC_BOUND_OTA_0;
    if (p->subtype == ESP_PARTITION_SUBTYPE_APP_OTA_1) return MF_LOGIC_BOUND_OTA_1;
    return MF_LOGIC_BOUND_ANY;
}

/* MFFW keeps the running logic bundle: it must run unchanged on the new firmware. */
static const char *check_active_logic_compat(const mf_ota_header_t *h)
{
    const uint8_t *img = mf_logic_mapped_image(mf_logic_active_slot());
    if (!img) return NULL;
    mf_logic_header_t lh;
    memcpy(&lh, img, sizeof(lh));
    if (memcmp(lh.stdlib_fingerprint, h->fw_stdlib_fp, sizeof(lh.stdlib_fingerprint)) != 0)
        return "the new firmware has another mquickjs stdlib than the running logic bundle: send an MFOT with a "
               "rebuilt logic.lbc";
    uint32_t mask = h->fw_cluster_mask, missing;
    const char *err;
    if (mf_logic_check_clusters(img + lh.config_offset, lh.config_len, mf_ota_cluster_in_mask, &mask, &missing, &err))
        return "the new firmware drops a Matter cluster the running logic bundle uses: send an MFOT";
    return NULL;
}

static esp_err_t logic_header_ready(const uint8_t *fp, size_t total, const char **err)
{
    const char *why;
    if (mf_logic_check_header(s.hdr, mf_logic_slot_size(), fp, &s.logic, &why) != 0) return fail(err, why, false);
    if (s.logic.total_len != total) return fail(err, "MTLG total_len does not match the payload length", false);
    if (s.logic.bundle_seq <= mf_logic_max_seq())
        return fail(err, "anti-rollback: bundle_seq must be greater than every previously accepted bundle", false);
    if (s.kind == MF_OTA_KIND_LOGIC) {
        if (s.logic.bundle_seq > UINT32_MAX) return fail(err, "bundle_seq exceeds the 32-bit OTA sequence", false);
        if (s.logic.bundle_seq <= s_max_seq)
            return fail(err, "anti-rollback: bundle_seq must be greater than the last applied ota_seq", false);
    }
    if (mf_logic_upload_begin(total, s.logic.bundle_seq, &s.logic_slot, &why) != ESP_OK) {
        s.logic_slot = MF_LOGIC_SLOT_NONE;
        return fail(err, why, false);
    }
    if (mf_logic_upload_write(s.logic_slot, 0, s.hdr, MF_LOGIC_HEADER_LEN) != ESP_OK)
        return fail(err, "logic slot write failed", false);
    s.logic_len = total;
    s.logic_done = MF_LOGIC_HEADER_LEN;
    s.st = ST_LOGIC;
    return ESP_OK;
}

static esp_err_t envelope_header_ready(const char **err)
{
    const char *why;
    s.fw_part = esp_ota_get_next_update_partition(NULL);
    if (!s.fw_part) return fail(err, "no ota_N partition to update", false);
    mf_ota_policy_t p = {
        .chip_id = CONFIG_IDF_FIRMWARE_CHIP_ID,
        .product_id = s_product_id,
        .allow_wildcard_product = mf_logic_using_dev_key(),
        .max_seq = s_max_seq,
        .total_len = s.expected,
        .fw_slot_size = s.fw_part->size,
        .logic_slot_size = mf_logic_slot_size(),
    };
    if (mf_ota_check_header(s.hdr, &p, &s.ota, &why) != 0) return fail(err, why, false);
    s.kind = s.ota.logic_len ? MF_OTA_KIND_COMBO : MF_OTA_KIND_FW;

    esp_ota_img_states_t st;
    if (esp_ota_get_state_partition(esp_ota_get_running_partition(), &st) == ESP_OK && st == ESP_OTA_IMG_PENDING_VERIFY)
        return fail(err, "the running firmware has not passed its 30 s health gate yet: retry later", false);
    if (s.kind == MF_OTA_KIND_FW && (why = check_active_logic_compat(&s.ota)) != NULL) return fail(err, why, false);

    if (mf_ed25519_verify_init(&s.ed, s.ota.signature, mf_logic_pubkey()) != 0)
        return fail(err, "Ed25519 signature verification failed (malformed signature)", true);
    mf_ed25519_verify_update(&s.ed, s.hdr + MF_OTA_SIGNED_OFF, MF_OTA_HEADER_LEN - MF_OTA_SIGNED_OFF);

    /* Sequential writes: sectors are erased as data arrives, nothing is erased up front */
    esp_err_t e = esp_ota_begin(s.fw_part, OTA_WITH_SEQUENTIAL_WRITES, &s.fw_handle);
    if (e != ESP_OK) return fail(err, "esp_ota_begin failed", false);
    s.fw_open = true;
    s.st = ST_FW;
    ESP_LOGI(TAG, "%s ota_seq=%" PRIu32 " -> %s (%" PRIu32 " B firmware%s)", mf_ota_kind_name(s.kind), s.ota.ota_seq,
             s.fw_part->label, s.ota.fw_len, s.kind == MF_OTA_KIND_COMBO ? " + logic bundle" : "");
    return ESP_OK;
}

/* ---------------------------------------------------------------- public state machine */

esp_err_t mf_ota_begin(mf_ota_src_t src, size_t expected_len, const char **err)
{
    ensure_loaded();
    xSemaphoreTake(s_mutex, portMAX_DELAY);
    esp_err_t ret = ESP_ERR_INVALID_STATE;
    if (s_reboot_pending) {
        *err = "a reboot is pending to activate the previous update";
    } else if (s.st != ST_IDLE) {
        *err = "another OTA session is in progress";
    } else if (mf_ota_cooldown_ms()) {
        *err = "bad-signature cooldown active: retry in a few seconds";
    } else if (expected_len < MF_OTA_HEADER_LEN) {
        *err = "payload shorter than an OTA header";
        ret = ESP_ERR_INVALID_SIZE;
    } else {
        session_reset();
        s.st = ST_HEADER;
        s.src = src;
        s.expected = expected_len;
        s.hdr_need = 4;
        ret = ESP_OK;
    }
    xSemaphoreGive(s_mutex);
    return ret;
}

static esp_err_t consume(const uint8_t *d, size_t len, const char **err)
{
    while (len) {
        size_t n;
        switch (s.st) {
        case ST_HEADER:
            n = s.hdr_need - s.hdr_fill < len ? s.hdr_need - s.hdr_fill : len;
            memcpy(s.hdr + s.hdr_fill, d, n);
            s.hdr_fill += n;
            if (s.hdr_fill == 4 && s.hdr_need == 4) {
                if (s.hdr[0] == 0xE9)
                    return fail(err, "raw firmware.bin (0xE9) rejected: only Ed25519-signed MTLG/MFFW/MFOT payloads "
                                     "are accepted", false);
                if (!memcmp(s.hdr, "MTLG", 4)) {
                    s.kind = MF_OTA_KIND_LOGIC;
                    s.hdr_need = MF_LOGIC_HEADER_LEN;
                } else if (!memcmp(s.hdr, "MFFW", 4) || !memcmp(s.hdr, "MFOT", 4)) {
                    s.hdr_need = MF_OTA_HEADER_LEN;
                } else {
                    return fail(err, "unknown payload magic (expected MTLG, MFFW or MFOT)", false);
                }
            } else if (s.hdr_fill == s.hdr_need) {
                esp_err_t e = s.kind == MF_OTA_KIND_LOGIC ? logic_header_ready(NULL, s.expected, err)
                                                          : envelope_header_ready(err);
                if (e != ESP_OK) return e;
            }
            break;
        case ST_FW:
            n = s.ota.fw_len - s.fw_done < len ? s.ota.fw_len - s.fw_done : len;
            if (s.fw_done < sizeof(s.fw_head)) {
                size_t h = sizeof(s.fw_head) - s.fw_done < n ? sizeof(s.fw_head) - s.fw_done : n;
                memcpy(s.fw_head + s.fw_done, d, h);
                const char *why;
                if (s.fw_done + h == sizeof(s.fw_head) &&
                    mf_ota_check_fw_image(s.fw_head, CONFIG_IDF_FIRMWARE_CHIP_ID, &why) != 0)
                    return fail(err, why, false);
            }
            mf_ed25519_verify_update(&s.ed, d, n);
            if (esp_ota_write(s.fw_handle, d, n) != ESP_OK) return fail(err, "esp_ota_write failed", false);
            s.fw_done += n;
            if (s.fw_done == s.ota.fw_len) {
                s.st = s.kind == MF_OTA_KIND_COMBO ? ST_LOGIC_HDR : ST_DONE;
                s.hdr_fill = 0;
            }
            break;
        case ST_LOGIC_HDR:
            n = MF_LOGIC_HEADER_LEN - s.hdr_fill < len ? MF_LOGIC_HEADER_LEN - s.hdr_fill : len;
            memcpy(s.hdr + s.hdr_fill, d, n);
            mf_ed25519_verify_update(&s.ed, d, n);
            s.hdr_fill += n;
            if (s.hdr_fill == MF_LOGIC_HEADER_LEN) {
                /* Inner MTLG targets the NEW firmware: its stdlib fingerprint, checked before the slot is erased */
                esp_err_t e = logic_header_ready(s.ota.fw_stdlib_fp, s.ota.logic_len, err);
                if (e != ESP_OK) return e;
            }
            break;
        case ST_LOGIC:
            n = s.logic_len - s.logic_done < len ? s.logic_len - s.logic_done : len;
            if (s.kind == MF_OTA_KIND_COMBO) mf_ed25519_verify_update(&s.ed, d, n);
            if (mf_logic_upload_write(s.logic_slot, s.logic_done, d, n) != ESP_OK)
                return fail(err, "logic slot write failed", false);
            s.logic_done += n;
            if (s.logic_done == s.logic_len) s.st = ST_DONE;
            break;
        default:
            return fail(err, "more bytes than the OTA header announced", false);
        }
        d += n;
        len -= n;
    }
    return ESP_OK;
}

esp_err_t mf_ota_write(const void *data, size_t len, const char **err)
{
    xSemaphoreTake(s_mutex, portMAX_DELAY);
    esp_err_t ret;
    if (s.st == ST_IDLE || s.st >= ST_FINALIZED) {
        *err = "no OTA session in progress";
        ret = ESP_ERR_INVALID_STATE;
    } else if (len > s.expected - s.received) {
        ret = fail(err, "more bytes than announced", false);
    } else {
        s.received += len;
        ret = consume(data, len, err);
    }
    xSemaphoreGive(s_mutex);
    return ret;
}

static bool is_signature_error(const char *why)
{
    return why && strstr(why, "Ed25519") != NULL;
}

esp_err_t mf_ota_finalize(mf_ota_result_t *out, const char **err)
{
    xSemaphoreTake(s_mutex, portMAX_DELAY);
    esp_err_t ret = ESP_OK;
    const char *why;
    int64_t t0 = esp_timer_get_time();
    if (s.st == ST_IDLE || s.st >= ST_FINALIZED) {
        *err = "no OTA session in progress";
        ret = ESP_ERR_INVALID_STATE;
        goto out;
    }
    if (s.st != ST_DONE || s.received != s.expected) {
        ret = fail(err, "payload incomplete", false);
        goto out;
    }
    if (s.kind != MF_OTA_KIND_LOGIC) {
        if (mf_ed25519_verify_final(&s.ed) != 0) {
            ret = fail(err, "Ed25519 signature verification failed (OTA envelope)", true);
            goto out;
        }
        s.fw_open = false;
        if (esp_ota_end(s.fw_handle) != ESP_OK) {
            ret = fail(err, "firmware image validation failed (esp_ota_end)", false);
            goto out;
        }
    }
    if (s.kind == MF_OTA_KIND_LOGIC) {
        /* Hard cluster check against this firmware's device_manifest.o */
        if (mf_logic_upload_verify(s.logic_slot, NULL, NULL, NULL, &s.view, &why) != ESP_OK) {
            ret = fail(err, why, is_signature_error(why));
            goto out;
        }
    } else if (s.kind == MF_OTA_KIND_COMBO) {
        /* Embedded MTLG: own signature + the new firmware's stdlib and cluster set */
        uint32_t mask = s.ota.fw_cluster_mask;
        if (mf_logic_upload_verify(s.logic_slot, s.ota.fw_stdlib_fp, mf_ota_cluster_in_mask, &mask, &s.view, &why) !=
            ESP_OK) {
            ret = fail(err, why, is_signature_error(why));
            goto out;
        }
    }
    s.st = ST_FINALIZED;
    *out = (mf_ota_result_t){
        .src = s.src,
        .kind = s.kind,
        .ota_seq = s.kind == MF_OTA_KIND_LOGIC ? (uint32_t)s.logic.bundle_seq : s.ota.ota_seq,
        .bytes = s.received,
        .logic_slot = s.logic_slot,
        .view = s.view,
        .target_ota = s.kind == MF_OTA_KIND_LOGIC ? MF_LOGIC_BOUND_ANY : bound_of(s.fw_part),
    };
    ESP_LOGI(TAG, "%s ota_seq=%" PRIu32 ": %u B verified (final check %" PRId64 " ms)", mf_ota_kind_name(s.kind),
             out->ota_seq, (unsigned)s.received, (esp_timer_get_time() - t0) / 1000);
out:
    xSemaphoreGive(s_mutex);
    return ret;
}

static void save_versions(uint32_t ota_seq)
{
    uint32_t prev = s_sw_ver;
    s_sw_ver = ota_seq ? ota_seq : 1;
    if (ota_seq > s_max_seq) s_max_seq = ota_seq;
    nvs_handle_t h;
    if (nvs_open(NS, NVS_READWRITE, &h) != ESP_OK) return;
    if (s.kind == MF_OTA_KIND_LOGIC) { /* for mf_ota_resolve_logic_rollback() */
        nvs_set_u32(h, "logic_prev", prev);
        nvs_set_u32(h, "logic_sw", s_sw_ver);
    }
    nvs_set_u32(h, "sw_ver", s_sw_ver);
    nvs_set_u32(h, "max_seq", s_max_seq);
    nvs_commit(h);
    nvs_close(h);
}

esp_err_t mf_ota_apply(mf_ota_result_t *res, char *msg, size_t msg_len)
{
    xSemaphoreTake(s_mutex, portMAX_DELAY);
    esp_err_t ret = ESP_OK;
    res->reboot = false;
    res->live_reloaded = false;
    if (s.st != ST_FINALIZED) {
        snprintf(msg, msg_len, "no finalized OTA session to apply");
        xSemaphoreGive(s_mutex);
        return ESP_ERR_INVALID_STATE;
    }

    if (s.kind == MF_OTA_KIND_LOGIC) {
        mf_logic_upload_commit(s.logic_slot, s.logic.bundle_seq, MF_LOGIC_BOUND_ANY);
        if (s.src == MF_OTA_SRC_HTTP && s_hooks.apply_slot) {
            /* The live reload runs on vm_task, which may need the CHIP stack lock (endpoint creation, matterGet)
             * while the CHIP task may be waiting on this mutex (Matter mf_ota_begin): release it meanwhile. The
             * session stays busy, so no other transport can start. */
            bool reboot = false;
            int slot = s.logic_slot;
            mf_logic_view_t view = s.view;
            s.st = ST_APPLYING;
            xSemaphoreGive(s_mutex);
            ret = s_hooks.apply_slot(slot, &view, &reboot, msg, msg_len);
            xSemaphoreTake(s_mutex, portMAX_DELAY);
            if (ret != ESP_OK) {
                mf_logic_set_state(s.logic_slot, MF_SLOT_INVALID);
                session_reset();
                xSemaphoreGive(s_mutex);
                return ret;
            }
            res->reboot = reboot;
            res->live_reloaded = !reboot;
        } else {
            /* Matter: DefaultOTARequestor only re-reads SoftwareVersion at boot, so activate with a restart */
            mf_logic_set_active(s.logic_slot);
            res->reboot = true;
        }
        save_versions(res->ota_seq);
        s.logic_slot = MF_LOGIC_SLOT_NONE; /* now owned by vm_task / the next boot: keep its mapping */
    } else {
        uint8_t target = bound_of(s.fw_part);
        /* Anything still bound to the image we are about to overwrite is stale (e.g. an MFOT that rolled back) */
        for (int i = 0; i < MF_LOGIC_SLOT_COUNT; i++) {
            if (i != s.logic_slot && mf_logic_slot_meta(i).bound_ota == target && target != MF_LOGIC_BOUND_ANY)
                mf_logic_set_state(i, MF_SLOT_INVALID);
        }
        if (s.kind == MF_OTA_KIND_COMBO) {
            /* New logic -> inactive slot bound to the new firmware; the running logic_active stays untouched so a
             * firmware rollback finds it again */
            mf_logic_upload_commit(s.logic_slot, s.logic.bundle_seq, target);
            mf_logic_unmap(s.logic_slot);
            s.logic_slot = MF_LOGIC_SLOT_NONE;
        } else {
            /* Checked compatible with both images at header time */
            int active = mf_logic_active_slot();
            if (active >= 0) mf_logic_set_bound(active, MF_LOGIC_BOUND_ANY);
        }
        nvs_handle_t h;
        if (nvs_open(NS, NVS_READWRITE, &h) == ESP_OK) {
            nvs_set_u32(h, "prev_sw", s_sw_ver);
            nvs_set_u8(h, "pend_ota", target);
            nvs_commit(h);
            nvs_close(h);
        }
        /* Last step: switch the boot image */
        ret = esp_ota_set_boot_partition(s.fw_part);
        if (ret != ESP_OK) {
            snprintf(msg, msg_len, "esp_ota_set_boot_partition failed: %s", esp_err_to_name(ret));
            if (s.kind == MF_OTA_KIND_COMBO) {
                for (int i = 0; i < MF_LOGIC_SLOT_COUNT; i++) {
                    if (mf_logic_slot_meta(i).bound_ota == target) mf_logic_set_state(i, MF_SLOT_INVALID);
                }
            }
            mf_ota_firmware_confirmed(); /* drop pend_ota */
            session_reset();
            xSemaphoreGive(s_mutex);
            return ret;
        }
        save_versions(res->ota_seq);
        res->reboot = true;
        ESP_LOGI(TAG, "%s applied: boot -> %s, SoftwareVersion %" PRIu32, mf_ota_kind_name(s.kind), s.fw_part->label,
                 s_sw_ver);
    }
    if (res->reboot) schedule_reboot();
    memset(&s, 0, sizeof(s));
    s.logic_slot = MF_LOGIC_SLOT_NONE;
    xSemaphoreGive(s_mutex);
    return ESP_OK;
}

static void abort_if(bool any, mf_ota_src_t src)
{
    ensure_loaded();
    xSemaphoreTake(s_mutex, portMAX_DELAY);
    if (s.st != ST_IDLE && s.st != ST_APPLYING && (any || s.src == src)) {
        ESP_LOGW(TAG, "%s session aborted after %u B", mf_ota_kind_name(s.kind), (unsigned)s.received);
        session_reset();
    }
    xSemaphoreGive(s_mutex);
}

void mf_ota_abort(void)
{
    abort_if(true, 0);
}

void mf_ota_abort_src(mf_ota_src_t src)
{
    abort_if(false, src);
}

uint32_t mf_ota_session_seq(void)
{
    xSemaphoreTake(s_mutex, portMAX_DELAY);
    uint32_t seq = 0;
    if (s.st > ST_HEADER) seq = s.kind == MF_OTA_KIND_LOGIC ? (uint32_t)s.logic.bundle_seq : s.ota.ota_seq;
    xSemaphoreGive(s_mutex);
    return seq;
}
