/* logic_a / logic_b slot management: verify key, NVS slot metadata (incl. firmware binding), boot selection with
 * rollback, upload. */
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

#include "mf_logic.h"

static const char *TAG = "mf_logic";

#define LOGIC_SUBTYPE ((esp_partition_subtype_t)0x41)
#define META_NS       "mf_logic"
#define FCTRY_LABEL   "fctry"
#define FCTRY_NS      "mf"
#define FCTRY_KEY     "logic_pubkey"

static const char *const k_labels[MF_LOGIC_SLOT_COUNT] = {"logic_a", "logic_b"};

static const esp_partition_t *s_part[MF_LOGIC_SLOT_COUNT];
static esp_partition_mmap_handle_t s_map_handle[MF_LOGIC_SLOT_COUNT];
static const uint8_t *s_map_ptr[MF_LOGIC_SLOT_COUNT];
static mf_slot_meta_t s_meta[MF_LOGIC_SLOT_COUNT];
static uint64_t s_max_seq;
static int s_active = MF_LOGIC_SLOT_NONE;
static uint8_t s_pubkey[32];
static bool s_dev_key;
static SemaphoreHandle_t s_lock;
static bool s_ready; /* both partitions found */

static void meta_key(char *buf, size_t len, const char *prefix, int slot)
{
    snprintf(buf, len, "%s%d", prefix, slot);
}

static esp_err_t meta_store(int slot)
{
    nvs_handle_t h;
    char key[12];
    esp_err_t err = nvs_open(META_NS, NVS_READWRITE, &h);
    if (err != ESP_OK) return err;
    meta_key(key, sizeof(key), "st", slot);
    nvs_set_u8(h, key, (uint8_t)s_meta[slot].state);
    meta_key(key, sizeof(key), "seq", slot);
    nvs_set_u64(h, key, s_meta[slot].bundle_seq);
    meta_key(key, sizeof(key), "att", slot);
    nvs_set_u8(h, key, s_meta[slot].boot_attempts);
    meta_key(key, sizeof(key), "bo", slot);
    nvs_set_u8(h, key, s_meta[slot].bound_ota);
    nvs_set_i8(h, "active", (int8_t)s_active);
    nvs_set_u64(h, "max_seq", s_max_seq);
    err = nvs_commit(h);
    nvs_close(h);
    return err;
}

static void meta_load(void)
{
    nvs_handle_t h;
    char key[12];
    if (nvs_open(META_NS, NVS_READONLY, &h) != ESP_OK) return;
    for (int i = 0; i < MF_LOGIC_SLOT_COUNT; i++) {
        uint8_t st = MF_SLOT_EMPTY, att = 0, bound = MF_LOGIC_BOUND_ANY;
        uint64_t seq = 0;
        meta_key(key, sizeof(key), "st", i);
        nvs_get_u8(h, key, &st);
        meta_key(key, sizeof(key), "seq", i);
        nvs_get_u64(h, key, &seq);
        meta_key(key, sizeof(key), "att", i);
        nvs_get_u8(h, key, &att);
        meta_key(key, sizeof(key), "bo", i);
        nvs_get_u8(h, key, &bound);
        s_meta[i] = (mf_slot_meta_t){
            .state = (mf_slot_state_t)st, .bundle_seq = seq, .boot_attempts = att, .bound_ota = bound};
    }
    int8_t active = MF_LOGIC_SLOT_NONE;
    nvs_get_i8(h, "active", &active);
    s_active = active;
    nvs_get_u64(h, "max_seq", &s_max_seq);
    nvs_close(h);
}

static int hex_nibble(char c)
{
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}

static esp_err_t load_pubkey(void)
{
    esp_err_t err = nvs_flash_init_partition(FCTRY_LABEL);
    if (err == ESP_OK || err == ESP_ERR_NVS_NO_FREE_PAGES || err == ESP_ERR_NVS_NEW_VERSION_FOUND) {
        nvs_handle_t h;
        if (nvs_open_from_partition(FCTRY_LABEL, FCTRY_NS, NVS_READONLY, &h) == ESP_OK) {
            size_t len = sizeof(s_pubkey);
            err = nvs_get_blob(h, FCTRY_KEY, s_pubkey, &len);
            nvs_close(h);
            if (err == ESP_OK && len == sizeof(s_pubkey)) {
                s_dev_key = false;
                ESP_LOGI(TAG, "logic verify key loaded from %s/%s/%s", FCTRY_LABEL, FCTRY_NS, FCTRY_KEY);
                return ESP_OK;
            }
        }
    }
#if CONFIG_MF_LOGIC_ALLOW_DEV_PUBKEY
    const char *hex = CONFIG_MF_LOGIC_DEV_PUBKEY;
    if (strlen(hex) != 64) return ESP_ERR_INVALID_ARG;
    for (int i = 0; i < 32; i++) {
        int hi = hex_nibble(hex[2 * i]), lo = hex_nibble(hex[2 * i + 1]);
        if (hi < 0 || lo < 0) return ESP_ERR_INVALID_ARG;
        s_pubkey[i] = (uint8_t)(hi << 4 | lo);
    }
    s_dev_key = true;
    ESP_LOGW(TAG, "**********************************************************************");
    ESP_LOGW(TAG, "* fctry has no %s/%s: using the PUBLIC DEVELOPMENT logic key.  *", FCTRY_NS, FCTRY_KEY);
    ESP_LOGW(TAG, "* Anyone can sign bundles for this device. Provision fctry for prod. *");
    ESP_LOGW(TAG, "**********************************************************************");
    return ESP_OK;
#else
    (void)hex_nibble;
    ESP_LOGE(TAG, "fctry has no %s/%s and the dev key is disabled: logic bundles cannot be verified", FCTRY_NS,
             FCTRY_KEY);
    return ESP_ERR_NOT_FOUND;
#endif
}

esp_err_t mf_logic_init(void)
{
    if (!s_lock) s_lock = xSemaphoreCreateMutex();
    for (int i = 0; i < MF_LOGIC_SLOT_COUNT; i++) {
        s_part[i] = esp_partition_find_first(ESP_PARTITION_TYPE_DATA, LOGIC_SUBTYPE, k_labels[i]);
        if (!s_part[i]) {
            ESP_LOGE(TAG, "partition %s (data, subtype 0x41) not found", k_labels[i]);
            return ESP_ERR_NOT_FOUND;
        }
    }
    s_ready = true;
    meta_load();
    return load_pubkey();
}

bool mf_logic_using_dev_key(void)
{
    return s_dev_key;
}

const uint8_t *mf_logic_pubkey(void)
{
    return s_pubkey;
}

const char *mf_logic_state_name(mf_slot_state_t state)
{
    switch (state) {
    case MF_SLOT_PENDING_VERIFY: return "PendingVerify";
    case MF_SLOT_VALID: return "Valid";
    case MF_SLOT_INVALID: return "Invalid";
    default: return "Empty";
    }
}

void mf_logic_unmap(int slot)
{
    if (slot < 0 || slot >= MF_LOGIC_SLOT_COUNT || !s_map_ptr[slot]) return;
    esp_partition_munmap(s_map_handle[slot]);
    s_map_ptr[slot] = NULL;
}

esp_err_t mf_logic_map(int slot, mf_logic_view_t *out, const char **err)
{
    if (!s_ready || slot < 0 || slot >= MF_LOGIC_SLOT_COUNT) {
        *err = "invalid slot";
        return ESP_ERR_INVALID_ARG;
    }
    if (!s_map_ptr[slot]) {
        const void *ptr;
        if (esp_partition_mmap(s_part[slot], 0, s_part[slot]->size, ESP_PARTITION_MMAP_DATA, &ptr,
                               &s_map_handle[slot]) != ESP_OK) {
            *err = "esp_partition_mmap failed";
            return ESP_FAIL;
        }
        s_map_ptr[slot] = ptr;
    }
    int64_t t0 = esp_timer_get_time();
    if (mf_logic_check_image(s_map_ptr[slot], s_part[slot]->size, s_pubkey, out, err) != 0) {
        mf_logic_unmap(slot);
        return ESP_ERR_INVALID_STATE;
    }
    ESP_LOGI(TAG, "%s: bundle_seq=%" PRIu64 " %" PRIu32 " B verified in %" PRId64 " ms", k_labels[slot],
             out->bundle_seq, out->hdr->total_len, (esp_timer_get_time() - t0) / 1000);
    return ESP_OK;
}

/* Header-only peek (no signature check) used to order boot candidates. */
static bool peek_seq(int slot, uint64_t *seq)
{
    mf_logic_header_t h;
    if (esp_partition_read(s_part[slot], 0, &h, sizeof(h)) != ESP_OK) return false;
    if (memcmp(h.magic, "MTLG", 4) != 0 || h.header_len != MF_LOGIC_HEADER_LEN) return false;
    *seq = h.bundle_seq;
    return true;
}

uint8_t mf_logic_running_ota(void)
{
    const esp_partition_t *running = esp_ota_get_running_partition();
    if (!running) return MF_LOGIC_BOUND_ANY;
    switch (running->subtype) {
    case ESP_PARTITION_SUBTYPE_APP_OTA_0: return MF_LOGIC_BOUND_OTA_0;
    case ESP_PARTITION_SUBTYPE_APP_OTA_1: return MF_LOGIC_BOUND_OTA_1;
    default: return MF_LOGIC_BOUND_ANY;
    }
}

static bool bootable_locked(int slot, uint8_t running)
{
    uint8_t b = s_meta[slot].bound_ota;
    return b == MF_LOGIC_BOUND_ANY || b == running;
}

bool mf_logic_slot_bootable(int slot)
{
    if (slot < 0 || slot >= MF_LOGIC_SLOT_COUNT) return false;
    return bootable_locked(slot, mf_logic_running_ota());
}

bool mf_logic_slots_blank(void)
{
    uint64_t seq;
    if (!s_ready) return true;
    for (int i = 0; i < MF_LOGIC_SLOT_COUNT; i++) {
        if (peek_seq(i, &seq)) return false;
    }
    return true;
}

uint64_t mf_logic_max_seq(void)
{
    return s_max_seq;
}

size_t mf_logic_slot_size(void)
{
    return s_ready ? s_part[0]->size : 0;
}

const uint8_t *mf_logic_mapped_image(int slot)
{
    return (slot >= 0 && slot < MF_LOGIC_SLOT_COUNT) ? s_map_ptr[slot] : NULL;
}

static bool reset_was_crash(void)
{
    switch (esp_reset_reason()) {
    case ESP_RST_PANIC:
    case ESP_RST_INT_WDT:
    case ESP_RST_TASK_WDT:
    case ESP_RST_WDT: return true;
    default: return false;
    }
}

esp_err_t mf_logic_select_boot(int *slot, mf_logic_view_t *out, const char **err)
{
    if (!s_ready) {
        *err = "logic partitions missing";
        return ESP_ERR_INVALID_STATE;
    }
    xSemaphoreTake(s_lock, portMAX_DELAY);
    bool crashed = reset_was_crash();
    if (s_active >= 0 && s_active < MF_LOGIC_SLOT_COUNT && s_meta[s_active].state == MF_SLOT_PENDING_VERIFY &&
        crashed) {
        ESP_LOGW(TAG, "rollback: %s crashed before passing the health gate", k_labels[s_active]);
        s_meta[s_active].state = MF_SLOT_INVALID;
        meta_store(s_active);
    }

    uint64_t seq[MF_LOGIC_SLOT_COUNT] = {0};
    bool present[MF_LOGIC_SLOT_COUNT];
    uint8_t running = mf_logic_running_ota();
    for (int i = 0; i < MF_LOGIC_SLOT_COUNT; i++) {
        present[i] = peek_seq(i, &seq[i]);
        if (!present[i]) continue;
        /* A bundle flashed over serial (no NVS meta, or a different seq) starts its life as PendingVerify */
        if (s_meta[i].state == MF_SLOT_EMPTY || s_meta[i].bundle_seq != seq[i]) {
            s_meta[i] = (mf_slot_meta_t){.state = MF_SLOT_PENDING_VERIFY, .bundle_seq = seq[i]};
            meta_store(i);
        }
        /* Bound to the other firmware image (e.g. the logic half of an MFOT whose firmware rolled back) */
        if (!bootable_locked(i, running)) {
            ESP_LOGI(TAG, "%s skipped: bound to ota_%u, running ota_%u", k_labels[i], s_meta[i].bound_ota - 1,
                     running ? running - 1 : 0);
            present[i] = false;
        }
    }

    *err = "no logic bundle in logic_a/logic_b";
    esp_err_t ret = ESP_ERR_NOT_FOUND;
    for (int pass = 0; pass < MF_LOGIC_SLOT_COUNT; pass++) {
        /* Newest usable slot first */
        int best = MF_LOGIC_SLOT_NONE;
        for (int i = 0; i < MF_LOGIC_SLOT_COUNT; i++) {
            mf_slot_state_t st = s_meta[i].state;
            if (!present[i] || (st != MF_SLOT_VALID && st != MF_SLOT_PENDING_VERIFY)) continue;
            if (best < 0 || seq[i] > seq[best]) best = i;
        }
        if (best < 0) break;
        present[best] = false;

        if (s_meta[best].state == MF_SLOT_PENDING_VERIFY) {
            if (s_meta[best].boot_attempts >= CONFIG_MF_LOGIC_MAX_BOOT_ATTEMPTS) {
                ESP_LOGW(TAG, "rollback: %s exceeded %d boot attempts", k_labels[best],
                         CONFIG_MF_LOGIC_MAX_BOOT_ATTEMPTS);
                s_meta[best].state = MF_SLOT_INVALID;
                meta_store(best);
                continue;
            }
            s_meta[best].boot_attempts++;
            meta_store(best);
        }
        ret = mf_logic_map(best, out, err);
        if (ret != ESP_OK) {
            ESP_LOGE(TAG, "%s rejected: %s", k_labels[best], *err);
            s_meta[best].state = MF_SLOT_INVALID;
            meta_store(best);
            continue;
        }
        s_active = best;
        if (seq[best] > s_max_seq) s_max_seq = seq[best];
        meta_store(best);
        *slot = best;
        ESP_LOGI(TAG, "booting %s (%s, attempt %u)", k_labels[best], mf_logic_state_name(s_meta[best].state),
                 s_meta[best].boot_attempts);
        break;
    }
    xSemaphoreGive(s_lock);
    return ret;
}

int mf_logic_active_slot(void)
{
    return s_active;
}

void mf_logic_set_active(int slot)
{
    xSemaphoreTake(s_lock, portMAX_DELAY);
    s_active = slot;
    if (slot >= 0) meta_store(slot);
    xSemaphoreGive(s_lock);
}

mf_slot_meta_t mf_logic_slot_meta(int slot)
{
    mf_slot_meta_t m = {0};
    if (slot >= 0 && slot < MF_LOGIC_SLOT_COUNT) m = s_meta[slot];
    return m;
}

esp_err_t mf_logic_set_state(int slot, mf_slot_state_t state)
{
    if (!s_ready || slot < 0 || slot >= MF_LOGIC_SLOT_COUNT) return ESP_ERR_INVALID_ARG;
    xSemaphoreTake(s_lock, portMAX_DELAY);
    s_meta[slot].state = state;
    esp_err_t err = meta_store(slot);
    xSemaphoreGive(s_lock);
    ESP_LOGI(TAG, "%s -> %s", k_labels[slot], mf_logic_state_name(state));
    return err;
}

esp_err_t mf_logic_mark_healthy(int slot)
{
    if (!s_ready || slot < 0 || slot >= MF_LOGIC_SLOT_COUNT) return ESP_ERR_INVALID_ARG;
    xSemaphoreTake(s_lock, portMAX_DELAY);
    s_meta[slot].state = MF_SLOT_VALID;
    s_meta[slot].boot_attempts = 0;
    esp_err_t err = meta_store(slot);
    xSemaphoreGive(s_lock);
    ESP_LOGI(TAG, "%s passed the health gate -> Valid", k_labels[slot]);
    return err;
}

esp_err_t mf_logic_set_bound(int slot, uint8_t bound_ota)
{
    if (!s_ready || slot < 0 || slot >= MF_LOGIC_SLOT_COUNT) return ESP_ERR_INVALID_ARG;
    xSemaphoreTake(s_lock, portMAX_DELAY);
    s_meta[slot].bound_ota = bound_ota;
    esp_err_t err = meta_store(slot);
    xSemaphoreGive(s_lock);
    return err;
}

esp_err_t mf_logic_upload_begin(size_t total_len, uint64_t bundle_seq, int *slot, const char **err)
{
    if (!s_ready) {
        *err = "logic partitions missing";
        return ESP_ERR_INVALID_STATE;
    }
    int target = (s_active == 0) ? 1 : 0;
    if (total_len < MF_LOGIC_HEADER_LEN || total_len > s_part[target]->size) {
        *err = "logic bundle must be between 144 bytes and the 64 KB slot size";
        return ESP_ERR_INVALID_SIZE;
    }
    /* Record the slot as Invalid *with the incoming seq* before erasing: boot never adopts it as a serial-flashed
     * bundle (that needs a seq mismatch) until mf_logic_upload_commit() */
    xSemaphoreTake(s_lock, portMAX_DELAY);
    s_meta[target] = (mf_slot_meta_t){.state = MF_SLOT_INVALID, .bundle_seq = bundle_seq};
    meta_store(target);
    xSemaphoreGive(s_lock);
    mf_logic_unmap(target);
    size_t erase = (total_len + 4095) & ~(size_t)4095;
    if (esp_partition_erase_range(s_part[target], 0, erase) != ESP_OK) {
        *err = "flash erase failed";
        return ESP_FAIL;
    }
    *slot = target;
    return ESP_OK;
}

esp_err_t mf_logic_upload_write(int slot, size_t offset, const void *data, size_t len)
{
    return esp_partition_write(s_part[slot], offset, data, len);
}

esp_err_t mf_logic_upload_verify(int slot, const uint8_t fingerprint[8], mf_cluster_pred_t has, void *ctx,
                                 mf_logic_view_t *out, const char **err)
{
    if (!s_ready || slot < 0 || slot >= MF_LOGIC_SLOT_COUNT) {
        *err = "invalid slot";
        return ESP_ERR_INVALID_ARG;
    }
    if (!s_map_ptr[slot]) {
        const void *ptr;
        if (esp_partition_mmap(s_part[slot], 0, s_part[slot]->size, ESP_PARTITION_MMAP_DATA, &ptr,
                               &s_map_handle[slot]) != ESP_OK) {
            *err = "esp_partition_mmap failed";
            return ESP_FAIL;
        }
        s_map_ptr[slot] = ptr;
    }
    if (mf_logic_check_image_ex(s_map_ptr[slot], s_part[slot]->size, s_pubkey, fingerprint, has, ctx, out, err) != 0) {
        mf_logic_unmap(slot);
        return ESP_ERR_INVALID_STATE;
    }
    /* Never activate a slot the VM refuses at load (mf_vm_load_bytecode): the limit is per SDK, like the stdlib */
    if (out->bytecode_len > CONFIG_MF_VM_BC_MAX_SIZE) {
        mf_logic_unmap(slot);
        *err = "bytecode section larger than this firmware's VM limit (sdk-manifest vm.bytecode_max_bytes)";
        return ESP_ERR_INVALID_SIZE;
    }
    xSemaphoreTake(s_lock, portMAX_DELAY);
    uint64_t newest = s_max_seq;
    for (int i = 0; i < MF_LOGIC_SLOT_COUNT; i++) {
        if (i != slot && s_meta[i].state != MF_SLOT_EMPTY && s_meta[i].bundle_seq > newest)
            newest = s_meta[i].bundle_seq;
    }
    xSemaphoreGive(s_lock);
    if (out->bundle_seq <= newest) {
        mf_logic_unmap(slot);
        *err = "anti-rollback: bundle_seq must be greater than every previously accepted bundle";
        return ESP_ERR_INVALID_VERSION;
    }
    return ESP_OK;
}

esp_err_t mf_logic_upload_commit(int slot, uint64_t bundle_seq, uint8_t bound_ota)
{
    if (!s_ready || slot < 0 || slot >= MF_LOGIC_SLOT_COUNT) return ESP_ERR_INVALID_ARG;
    xSemaphoreTake(s_lock, portMAX_DELAY);
    s_meta[slot] = (mf_slot_meta_t){.state = MF_SLOT_PENDING_VERIFY, .bundle_seq = bundle_seq, .bound_ota = bound_ota};
    if (bundle_seq > s_max_seq) s_max_seq = bundle_seq;
    esp_err_t err = meta_store(slot);
    xSemaphoreGive(s_lock);
    ESP_LOGI(TAG, "%s committed: bundle_seq=%" PRIu64 " PendingVerify, bound to %s", k_labels[slot], bundle_seq,
             bound_ota == MF_LOGIC_BOUND_ANY ? "any firmware" : bound_ota == MF_LOGIC_BOUND_OTA_0 ? "ota_0" : "ota_1");
    return err;
}
