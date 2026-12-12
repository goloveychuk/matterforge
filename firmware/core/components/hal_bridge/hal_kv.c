/* kv: small string store cached in RAM; dirty entries are written to NVS after a quiet period (flash wear). */
#include <string.h>

#include "esp_log.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/semphr.h"
#include "nvs.h"

#include "mf_hal.h"

#define KV_NS          "mf_kv"
#define KV_ENTRIES     16
#define KV_DEBOUNCE_US (2000 * 1000LL)

typedef struct {
    char key[MF_KV_MAX_KEY + 1];
    char value[MF_KV_MAX_VALUE + 1];
    bool used;
    bool dirty;
    bool missing; /* cached negative lookup */
    uint32_t lru;
} kv_entry_t;

static kv_entry_t s_kv[KV_ENTRIES];
static SemaphoreHandle_t s_kv_lock;
static int64_t s_last_write_us;
static uint32_t s_lru_clock;

esp_err_t mf_kv_init(void)
{
    if (!s_kv_lock) s_kv_lock = xSemaphoreCreateMutex();
    return s_kv_lock ? ESP_OK : ESP_ERR_NO_MEM;
}

static bool key_ok(const char *key)
{
    size_t n = key ? strlen(key) : 0;
    return n > 0 && n <= MF_KV_MAX_KEY;
}

static kv_entry_t *lookup(const char *key)
{
    for (int i = 0; i < KV_ENTRIES; i++) {
        if (s_kv[i].used && strcmp(s_kv[i].key, key) == 0) return &s_kv[i];
    }
    return NULL;
}

static void flush_locked(void)
{
    nvs_handle_t h;
    if (nvs_open(KV_NS, NVS_READWRITE, &h) != ESP_OK) return;
    for (int i = 0; i < KV_ENTRIES; i++) {
        if (s_kv[i].used && s_kv[i].dirty && nvs_set_str(h, s_kv[i].key, s_kv[i].value) == ESP_OK) {
            s_kv[i].dirty = false;
        }
    }
    nvs_commit(h);
    nvs_close(h);
}

/* Evicts the least recently used clean entry (flushing first if every entry is dirty). */
static kv_entry_t *alloc_entry(void)
{
    kv_entry_t *victim = NULL;
    for (int pass = 0; pass < 2 && !victim; pass++) {
        for (int i = 0; i < KV_ENTRIES; i++) {
            if (!s_kv[i].used) return &s_kv[i];
            if (!s_kv[i].dirty && (!victim || s_kv[i].lru < victim->lru)) victim = &s_kv[i];
        }
        if (!victim) flush_locked();
    }
    return victim;
}

int mf_kv_get(const char *key, char *out, size_t out_len)
{
    if (!key_ok(key) || !out_len) return -1;
    xSemaphoreTake(s_kv_lock, portMAX_DELAY);
    kv_entry_t *e = lookup(key);
    if (!e) {
        e = alloc_entry();
        if (!e) {
            xSemaphoreGive(s_kv_lock);
            return -1;
        }
        memset(e, 0, sizeof(*e));
        strcpy(e->key, key);
        e->used = true;
        nvs_handle_t h;
        size_t len = sizeof(e->value);
        e->missing = nvs_open(KV_NS, NVS_READONLY, &h) != ESP_OK;
        if (!e->missing) {
            e->missing = nvs_get_str(h, key, e->value, &len) != ESP_OK;
            nvs_close(h);
        }
    }
    e->lru = ++s_lru_clock;
    int n = -1;
    if (!e->missing) {
        n = (int)strlen(e->value);
        strlcpy(out, e->value, out_len);
    }
    xSemaphoreGive(s_kv_lock);
    return n;
}

esp_err_t mf_kv_set(const char *key, const char *value)
{
    if (!key_ok(key) || !value || strlen(value) > MF_KV_MAX_VALUE) return ESP_ERR_INVALID_ARG;
    xSemaphoreTake(s_kv_lock, portMAX_DELAY);
    kv_entry_t *e = lookup(key);
    if (!e) {
        e = alloc_entry();
        if (!e) {
            xSemaphoreGive(s_kv_lock);
            return ESP_ERR_NO_MEM;
        }
        memset(e, 0, sizeof(*e));
        strcpy(e->key, key);
        e->used = true;
        e->missing = true;
    }
    e->lru = ++s_lru_clock;
    if (e->missing || strcmp(e->value, value) != 0) {
        strcpy(e->value, value);
        e->missing = false;
        e->dirty = true;
        s_last_write_us = esp_timer_get_time();
    }
    xSemaphoreGive(s_kv_lock);
    return ESP_OK;
}

void mf_kv_flush(bool force)
{
    if (!s_kv_lock) return;
    xSemaphoreTake(s_kv_lock, portMAX_DELAY);
    bool dirty = false;
    for (int i = 0; i < KV_ENTRIES; i++) dirty |= s_kv[i].used && s_kv[i].dirty;
    if (dirty && (force || esp_timer_get_time() - s_last_write_us >= KV_DEBOUNCE_US)) flush_locked();
    xSemaphoreGive(s_kv_lock);
}
